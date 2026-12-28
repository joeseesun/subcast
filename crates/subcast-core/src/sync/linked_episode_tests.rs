//! [INPUT]: 使用内存数据库与同步快照。
//! [OUTPUT]: 验证独立单集恢复和来源校验。
//! [POS]: 同步模块的回归测试。
//! [PROTOCOL]: Update this header on change, then check AGENTS.md
use super::*;
use crate::{Episode, short_hash};

fn single(video: &str) -> Episode {
    Episode {
        id: short_hash(&format!("single:{video}"), 20),
        show_id: "single".into(),
        guid: video.into(),
        title: "Test lecture".into(),
        duration: Some(600.0),
        published: Some(1234),
        video_id: Some(video.into()),
        notes: Some("private notes".into()),
        audio_url: Some("file:///private/recording.wav".into()),
        ..Default::default()
    }
}

fn device(root: &Path, name: &str) -> CoreCtx {
    let ctx = CoreCtx::open(Some(root.join(name))).unwrap();
    ops::set_settings(
        &ctx,
        &serde_json::json!({"sync":{
            "icloudEnabled":true, "icloudDir": root.join("shared"),
            "syncProgress": true, "syncContent": true,
        }}),
    )
    .unwrap();
    ctx
}

async fn run(ctx: &CoreCtx) -> BackendSyncSummary {
    let result = sync_run(ctx, Some("icloud")).await.unwrap().results.remove(0);
    assert!(result.error.is_none(), "{:?}", result.error);
    result
}

#[tokio::test]
async fn standalone_favorites_and_recent_video_roundtrip_without_media() {
    let root = std::env::temp_dir().join(format!("subcast-links-{}", uuid::Uuid::new_v4()));
    let a = device(&root, "android");
    let b = device(&root, "windows");
    let saved = single("CQA7UBWi7Y8");
    assert_eq!(saved.id, "575f95b1bee9b47e06bc");
    let played = single("abc12345678");
    let private = Episode {
        id: "local".into(),
        show_id: "single".into(),
        guid: "local:/private/file.mp3".into(),
        title: "Private recording".into(),
        audio_url: Some("/private/file.mp3".into()),
        ..Default::default()
    };
    {
        let mut conn = a.db.lock();
        db::upsert_episodes(&mut conn, &[saved.clone(), played.clone(), private]).unwrap();
        db::set_progress(&conn, &played.id, 23.0).unwrap();
        let data = serde_json::json!([{"id": saved.id, "at": 1}, {"id": "local", "at": 2}]);
        db::set_blob(&conn, "_app", "favorites", &data.to_string()).unwrap();
    }
    assert!(run(&a).await.uploaded);
    let path = root.join("shared").join(SYNC_FILE_NAME);
    let wire = std::fs::read_to_string(&path).unwrap();
    assert!(!wire.contains("/private/") && !wire.contains("private notes") && !wire.contains("Private recording"));

    // An older device may already have the ledger and favorites but no playable rows.
    let mut legacy: serde_json::Value = serde_json::from_str(&wire).unwrap();
    legacy.as_object_mut().unwrap().remove("linkedEpisodes");
    std::fs::write(&path, legacy.to_string()).unwrap();
    run(&b).await;
    assert!(db::get_episode(&b.db.lock(), &played.id).unwrap().is_none());
    std::fs::write(&path, &wire).unwrap();
    let report = run(&b).await;
    assert_eq!(report.updated_episodes, 2);
    assert!(!report.uploaded);
    {
        let conn = b.db.lock();
        let favorite = db::get_episode(&conn, &saved.id).unwrap().unwrap();
        assert_eq!(favorite.title, saved.title);
        assert_eq!(favorite.video_id, saved.video_id);
        assert_eq!(
            favorite.link.as_deref(),
            Some("https://www.youtube.com/watch?v=CQA7UBWi7Y8")
        );
        assert!(favorite.audio_url.is_none() && favorite.notes.is_none());
        let recent = db::recent_episodes(&conn, 60).unwrap();
        assert_eq!(recent.len(), 2);
        assert!(recent.iter().any(|e| e.id == played.id && e.progress == 23.0));
        assert!(db::get_episode(&conn, "local").unwrap().is_none());
    }
    let repeat = run(&b).await;
    assert_eq!(repeat.updated_episodes, 0);
    assert!(!repeat.uploaded);
    db::set_progress(&b.db.lock(), &played.id, 75.0).unwrap();
    assert!(run(&b).await.uploaded);
    run(&a).await;
    let original = db::get_episode(&a.db.lock(), &played.id).unwrap().unwrap();
    assert_eq!(original.progress, 75.0);
    assert_eq!(original.notes, played.notes);
    assert_eq!(original.audio_url, played.audio_url);
    drop((a, b));
    let _ = std::fs::remove_dir_all(&root);
}
#[tokio::test]
async fn respect_sync_switches_and_prune_unreferenced_links() {
    let root = std::env::temp_dir().join(format!("subcast-switches-{}", uuid::Uuid::new_v4()));
    let a = device(&root, "source");
    let fav = single("video123456");
    let played = single("video654321");
    let other = single("video000000");
    {
        let mut db = a.db.lock();
        db::upsert_episodes(&mut db, &[fav.clone(), played.clone(), other]).unwrap();
        db::set_progress(&db, &played.id, 12.0).unwrap();
        db::set_blob(
            &db,
            "_app",
            "favorites",
            &serde_json::json!([{"id": fav.id,"at": 1}]).to_string(),
        )
        .unwrap();
    }
    let snapshot = |ctx: &CoreCtx, progress, content| {
        build_local_snapshot(ctx, &serde_json::json!({}), progress, content)
            .unwrap()
            .0
    };
    let remote = snapshot(&a, true, true);
    assert_eq!(remote.linked_episodes.len(), 2);
    for (progress, content) in [(true, false), (false, true), (false, false)] {
        let exported = snapshot(&a, progress, content);
        assert_eq!(exported.linked_episodes.contains_key(&fav.id), content);
        assert_eq!(exported.linked_episodes.contains_key(&played.id), progress);
        if !progress && !content {
            assert!(serde_json::to_value(&exported).unwrap().get("linkedEpisodes").is_none());
        }

        let b = device(&root, &format!("target-{progress}-{content}"));
        let local = snapshot(&b, progress, content);
        let merged = merge_snapshots(&local, Some(&remote), progress, content, crate::now_ms());
        assert_eq!(merged.linked_episodes, remote.linked_episodes);
        apply_merged_to_local(&b, &local, &merged, progress, content)
            .await
            .unwrap();
        let db = b.db.lock();
        assert_eq!(db::get_episode(&db, &fav.id).unwrap().is_some(), content);
        assert_eq!(db::get_episode(&db, &played.id).unwrap().is_some(), progress);
    }

    let mut unsaved = remote.clone();
    let favorites = unsaved.favorites.as_mut().unwrap();
    favorites.data = "[]".into();
    favorites.updated_at += 1;
    let merged = merge_snapshots(&unsaved, Some(&remote), true, true, crate::now_ms());
    assert!(!merged.linked_episodes.contains_key(&fav.id));
    assert!(merged.linked_episodes.contains_key(&played.id));
    drop(a);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn rebuild_public_podcast_source_without_accepting_arbitrary_urls_or_overwriting_local_rows() {
    let root = std::env::temp_dir().join(format!("subcast-xyz-{}", uuid::Uuid::new_v4()));
    let a = device(&root, "source");
    let b = device(&root, "target");
    let guid = "6af9e512fe62f8f52c4ba6fb";
    let episode = Episode {
        id: short_hash(&format!("single:{guid}"), 20),
        show_id: "single".into(),
        guid: guid.into(),
        title: "Test audio".into(),
        audio_url: Some(format!(
            "https://dts-api.xiaoyuzhoufm.com/track/626b46ea9cbbf0451cf5a962/{guid}/media.xyzcdn.net/626b46ea9cbbf0451cf5a962/test.m4a"
        )),
        ..Default::default()
    };
    {
        let mut db = a.db.lock();
        db::upsert_episodes(&mut db, std::slice::from_ref(&episode)).unwrap();
        db::set_progress(&db, &episode.id, 24.0).unwrap();
    }
    let snapshot = |ctx: &CoreCtx| build_local_snapshot(ctx, &serde_json::json!({}), true, true).unwrap().0;
    let remote = snapshot(&a);
    // A signed URL may contain credentials. Do not copy it or strip a signature
    // and publish a broken link. Local playback and progress remain untouched.
    let mut signed = episode.clone();
    signed.audio_url = Some("https://media.xyzcdn.net/public/sample.m4a?token=private".into());
    db::upsert_episodes(&mut a.db.lock(), &[signed]).unwrap();
    let filtered = snapshot(&a);
    assert!(filtered.linked_episodes.is_empty());
    assert!(filtered.episodes.contains_key(&episode.id));
    assert!(!serde_json::to_string(&filtered).unwrap().contains("token=private"));

    let empty = snapshot(&b);
    let raw = serde_json::to_value(&remote).unwrap();
    for (field, invalid) in [
        ("audioPath", "file:///private/memo"),
        ("audioPath", "../other"),
        ("audioPath", "track.mp3?token=private"),
        ("guid", "0123456789abcdef01234567"),
    ] {
        let mut bad = raw.clone();
        bad["linkedEpisodes"][&episode.id][field] = invalid.into();
        let incoming = parse_snapshot(&bad.to_string()).unwrap();
        let merged = merge_snapshots(&empty, Some(&incoming), true, true, crate::now_ms());
        assert!(merged.linked_episodes.is_empty());
    }
    let merged = merge_snapshots(&empty, Some(&remote), true, true, crate::now_ms());
    apply_merged_to_local(&b, &empty, &merged, true, true).await.unwrap();
    let mut saved = db::get_episode(&b.db.lock(), &episode.id).unwrap().unwrap();
    assert_eq!(
        saved.audio_url.as_deref(),
        Some("https://media.xyzcdn.net/626b46ea9cbbf0451cf5a962/test.m4a")
    );
    assert_eq!(saved.link, Some(format!("https://www.xiaoyuzhoufm.com/episode/{guid}")));
    assert_eq!(saved.progress, 24.0);
    // Simulate a richer local row arriving between snapshot collection and the insert.
    saved.title = "Local title".into();
    saved.notes = Some("Local notes".into());
    db::upsert_episodes(&mut b.db.lock(), std::slice::from_ref(&saved)).unwrap();
    apply_merged_to_local(&b, &empty, &merged, true, true).await.unwrap();
    let after = db::get_episode(&b.db.lock(), &episode.id).unwrap().unwrap();
    assert_eq!(after.title, saved.title);
    assert_eq!(after.notes, saved.notes);
    assert_eq!(after.audio_url, saved.audio_url);
    drop((a, b));
    let _ = std::fs::remove_dir_all(&root);
}
