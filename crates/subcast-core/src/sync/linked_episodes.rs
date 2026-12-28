//! [INPUT]: 读取收藏、进度和公开单集标识。
//! [OUTPUT]: 校验来源并重建缺失单集。
//! [POS]: 同步快照的可选字段，排除本地路径。
//! [PROTOCOL]: Update this header on change, then check AGENTS.md
//! An ID alone cannot open a standalone episode on a device with no subscription.
//! Only carry the public source identity and list metadata. Rebuild URLs locally.
use super::{SyncBlobEntry, SyncEpisodeState, SyncSnapshot};
use crate::{Episode, db, feeds, short_hash};
use anyhow::Result;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LinkedEpisode {
    guid: String,
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    published: Option<i64>,
    // Xiaoyuzhou's public CDN path. Never sync arbitrary playback URLs or file paths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    audio_path: Option<String>,
}

const XYZ_MEDIA: &str = "https://media.xyzcdn.net/";

impl LinkedEpisode {
    fn matches(&self, id: &str) -> bool {
        let valid_source = match self.audio_path.as_deref() {
            None => feeds::is_youtube_video_id(&self.guid),
            Some(path) => {
                self.guid.len() == 24
                    && self.guid.bytes().all(|c| c.is_ascii_hexdigit())
                    && path.len() <= 1024
                    && path.split('/').all(|part| {
                        !matches!(part, "" | "." | "..")
                            && part
                                .bytes()
                                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
                    })
            }
        };
        valid_source && short_hash(&format!("single:{}", self.guid), 20) == id
    }

    fn episode(&self, id: &str) -> Episode {
        let mut ep = Episode {
            id: id.into(),
            show_id: "single".into(),
            guid: self.guid.clone(),
            title: self.title.clone(),
            duration: self.duration,
            published: self.published,
            ..Default::default()
        };
        if let Some(path) = &self.audio_path {
            ep.link = Some(format!("https://www.xiaoyuzhoufm.com/episode/{}", self.guid));
            ep.audio_url = Some(format!("{XYZ_MEDIA}{path}"));
        } else {
            ep.video_id = Some(self.guid.clone());
            ep.link = Some(format!("https://www.youtube.com/watch?v={}", self.guid));
            ep.cover = Some(format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", self.guid));
        }
        ep
    }
}

// Use the winning favorites blob and the retained progress ledger, including
// their timestamps so a fresh device inserts the most recent records last.
fn references(
    progress: Option<&BTreeMap<String, SyncEpisodeState>>,
    favorites: Option<&SyncBlobEntry>,
) -> BTreeMap<String, i64> {
    #[derive(Deserialize)]
    struct Favorite {
        id: String,
        #[serde(default)]
        at: i64,
    }
    let mut ids = BTreeMap::new();
    if let Some(saved) = favorites.and_then(|f| serde_json::from_str::<Vec<Favorite>>(&f.data).ok()) {
        for item in saved {
            ids.insert(item.id, item.at);
        }
    }
    if let Some(states) = progress {
        for (id, state) in states {
            ids.entry(id.clone())
                .and_modify(|at| *at = (*at).max(state.updated_at))
                .or_insert(state.updated_at);
        }
    }
    ids
}

pub(super) fn collect(conn: &Connection, snapshot: &SyncSnapshot) -> Result<BTreeMap<String, LinkedEpisode>> {
    let ids = references(Some(&snapshot.episodes), snapshot.favorites.as_ref());
    let mut links = BTreeMap::new();
    if ids.is_empty() {
        return Ok(links);
    }
    for ep in db::list_linked_episodes(conn)? {
        if !ids.contains_key(&ep.id) {
            continue;
        }
        let audio_path = if ep.video_id.as_ref() == Some(&ep.guid) {
            None
        } else {
            let Some(url) = ep.audio_url.as_deref() else { continue };
            let audio = feeds::unwrap_xyz_audio(url);
            let Some(path) = audio.strip_prefix(XYZ_MEDIA) else {
                continue;
            };
            Some(path.to_string())
        };
        let info = LinkedEpisode {
            guid: ep.guid,
            title: ep.title,
            published: ep.published,
            duration: ep.duration,
            audio_path,
        };
        if info.matches(&ep.id) {
            links.insert(ep.id, info);
        }
    }
    Ok(links)
}

pub(super) fn merge(
    local: &SyncSnapshot,
    remote: Option<&SyncSnapshot>,
    merged: &SyncSnapshot,
) -> BTreeMap<String, LinkedEpisode> {
    let ids = references(Some(&merged.episodes), merged.favorites.as_ref());
    let mut links = BTreeMap::new();
    // Prefer a valid copy already on the wire to avoid alternating between
    // different local titles. Removing the last reference drops its metadata.
    for source in remote.into_iter().chain([local]) {
        for (id, info) in &source.linked_episodes {
            if ids.contains_key(id) && info.matches(id) {
                links.entry(id.clone()).or_insert_with(|| info.clone());
            }
        }
    }
    links
}

pub(super) fn restore(
    conn: &mut Connection,
    local: &SyncSnapshot,
    merged: &SyncSnapshot,
    sync_progress: bool,
    sync_content: bool,
) -> Result<BTreeSet<String>> {
    let ids = references(
        sync_progress.then_some(&merged.episodes),
        merged.favorites.as_ref().filter(|_| sync_content),
    );
    let mut missing = Vec::new();
    for (id, info) in &merged.linked_episodes {
        let Some(at) = ids.get(id) else { continue };
        if !local.linked_episodes.contains_key(id) {
            missing.push((*at, info.episode(id)));
        }
    }
    missing.sort_by_key(|(at, _)| *at);
    let episodes: Vec<_> = missing.into_iter().map(|(_, ep)| ep).collect();
    db::insert_missing_links(conn, &episodes)
}
