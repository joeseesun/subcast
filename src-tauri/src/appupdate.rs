//! [INPUT]: 读取 Tauri 更新源、公钥和 SubCast 代理。
//! [OUTPUT]: 检查版本、下载验签、按用户指令安装。
//! [POS]: 向 lib.rs 的三个更新命令提供桌面升级流程。
//! [PROTOCOL]: Update this header on change, then check AGENTS.md
//! App updates, downloaded the fast way. The manifest comes from the updater plugin as before (signed packages,
//! same public key), but the package itself is fetched with our own client (it follows the proxy setting) from
//! whichever source answers faster right now: our server or the GitHub release, which carries the same files.
//! A quick 256 KB probe of each picks the order; if one fails mid-way the other is tried. The bytes are
//! verified against the update's signature before they are kept, and installed only when the listener asks.
use crate::net;
use anyhow::{anyhow, Result};
use futures_util::{stream::FuturesUnordered, StreamExt};
use serde::Serialize;
use parking_lot::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Runtime};
use tauri_plugin_updater::{Update, UpdaterBuilder, UpdaterExt};

const GITHUB: &str = "https://github.com/joeseesun/subcast/releases/download";
const PROBE: usize = 256 * 1024;

/// The update found by the last check, and its verified package once downloaded.
static PENDING: Mutex<Option<(Update, Option<Vec<u8>>)>> = Mutex::new(None);

#[derive(Serialize)]
pub struct Found { pub version: String, pub notes: Option<String>, pub ready: bool }

const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// 同时检查配置中的各个源。一个源没有新版本时，仍等其余源返回。
async fn first_update<T>(mut checks: FuturesUnordered<impl std::future::Future<Output = Result<Option<T>>>>) -> Result<Option<T>> {
    let mut current = false;
    let mut errors = Vec::new();
    while let Some(result) = checks.next().await {
        match result {
            Ok(Some(update)) => return Ok(Some(update)),
            Ok(None) => current = true,
            Err(e) => errors.push(e.to_string()),
        }
    }
    if current { Ok(None) } else { Err(anyhow!("无法检查应用更新：{}", errors.join(" / "))) }
}

async fn check_sources<R: Runtime>(app: &AppHandle<R>, builder: impl Fn() -> UpdaterBuilder) -> Result<Option<Update>> {
    let config = app.config().plugins.0.get("updater").ok_or_else(|| anyhow!("缺少更新源配置"))?;
    let endpoints: Vec<tauri::Url> = serde_json::from_value(config["endpoints"].clone())?;
    let proxy = net::explicit_proxy_url();
    let checks = endpoints.into_iter().map(|url| {
        let mut updater = builder().timeout(CHECK_TIMEOUT);
        let proxy = proxy.as_deref();
        async move {
            if let Some(p) = proxy {
                updater = updater.proxy(p.parse().map_err(|_| anyhow!("代理地址无效"))?);
            }
            let client = updater.endpoints(vec![url])?.build()?;
            Ok(client.check().await?)
        }
    }).collect();
    first_update(checks).await
}

pub async fn check(app: &AppHandle) -> Result<Option<Found>> {
    let Some(u) = check_sources(app, || app.updater_builder()).await? else { *PENDING.lock() = None; return Ok(None) };
    let mut p = PENDING.lock();
    // Already downloaded this version: keep the bytes.
    let ready = matches!(&*p, Some((old, Some(_))) if old.version == u.version && old.signature == u.signature);
    if !ready { *p = Some((u.clone(), None)); }
    Ok(Some(Found { version: u.version.clone(), notes: u.body.clone(), ready }))
}

/// Our server first in the list; the GitHub release has the same file under the version's tag.
fn sources(u: &Update) -> Vec<(&'static str, String)> {
    let site = u.download_url.to_string();
    let file = u.download_url.path_segments().and_then(|mut s| s.next_back()).unwrap_or("").to_string();
    let mut out = vec![("site", site)];
    if !file.is_empty() { out.push(("github", format!("{GITHUB}/v{}/{}", u.version, file))); }
    out
}

/// 仅在收齐探测段后优先选用该源。
async fn probe(url: &str) -> Option<()> {
    let res = net::client().get(url).header("Range", format!("bytes=0-{}", PROBE - 1)).timeout(Duration::from_secs(8)).send().await.ok()?;
    if !res.status().is_success() { return None; }
    let mut got = 0usize;
    let mut stream = res.bytes_stream();
    while let Some(chunk) = stream.next().await {
        got += chunk.ok()?.len();
        if got >= PROBE { return Some(()); }
    }
    None
}

async fn fetch<R: Runtime>(app: &AppHandle<R>, url: &str, source: &str) -> Result<Vec<u8>> {
    let res = tokio::time::timeout(READ_TIMEOUT, net::client().get(url).timeout(Duration::from_secs(1200)).send()).await??;
    if res.status().as_u16() != 200 { return Err(anyhow!("HTTP {}", res.status())); }
    let total = res.content_length();
    let mut bytes = Vec::with_capacity(total.unwrap_or(0).min(32 * 1024 * 1024) as usize);
    let mut stream = res.bytes_stream();
    let mut last = Instant::now();
    while let Some(chunk) = tokio::time::timeout(READ_TIMEOUT, stream.next()).await? {
        bytes.extend_from_slice(&chunk?);
        if last.elapsed() > Duration::from_millis(150) {
            last = Instant::now();
            let _ = app.emit("app-update", serde_json::json!({ "got": bytes.len(), "total": total, "source": source }));
        }
    }
    if total.is_some_and(|t| t as usize != bytes.len()) { return Err(anyhow!("下载不完整")); }
    Ok(bytes)
}

/// Downloads and verifies the pending update from the faster source (the other one if that fails).
pub async fn download(app: &AppHandle) -> Result<()> {
    let u = match &*PENDING.lock() {
        Some((_, Some(_))) => return Ok(()),
        Some((u, None)) => u.clone(),
        None => return Err(anyhow!("没有可下载的新版本")),
    };
    let bytes = verified_package(app, &u).await?;
    let mut p = PENDING.lock();
    if let Some((cur, slot)) = p.as_mut() {
        if cur.version == u.version && cur.signature == u.signature {
            *slot = Some(bytes);
            return Ok(());
        }
    }
    Err(anyhow!("更新版本已变化，请重新检查"))
}

async fn verified_package<R: Runtime>(app: &AppHandle<R>, u: &Update) -> Result<Vec<u8>> {
    let mut list = sources(u);
    // 第一个完成探测的源优先。另一个即使超时，也保留为备用。
    let mut probes: FuturesUnordered<_> = list.iter().enumerate()
        .map(|(i, (_, url))| async move { (i, probe(url).await) }).collect();
    let mut first = 0;
    while let Some((i, completed)) = probes.next().await {
        if completed.is_some() { first = i; break; }
    }
    drop(probes);
    list.swap(0, first);
    let mut errors = Vec::new();
    for (source, url) in list {
        match fetch(app, &url, source).await {
            Ok(bytes) => match u.verify(&bytes) {
                Ok(()) => return Ok(bytes),
                Err(e) => errors.push(format!("{source} 签名校验失败：{e}")),
            },
            Err(e) => errors.push(format!("{source} 下载失败：{e}")),
        }
    }
    Err(anyhow!("{}", errors.join(" / ")))
}

/// Installs the downloaded update and restarts the app.
pub fn install(app: &AppHandle) -> Result<()> {
    let taken = PENDING.lock().take();
    let (u, bytes) = match taken {
        Some((u, Some(b))) => (u, b),
        other => { *PENDING.lock() = other; return Err(anyhow!("新版本还没有下载好")) }
    };
    u.install(&bytes)?;
    app.restart();
}

#[cfg(test)]
mod live {
    use super::*;

    #[tokio::test]
    async fn a_silent_origin_cannot_block_a_mirror() {
        let checks = FuturesUnordered::new();
        for i in 0..3 {
            checks.push(async move {
                match i {
                    0 => std::future::pending().await,
                    1 => Ok(None),
                    _ => Ok(Some(28)),
                }
            });
        }
        assert_eq!(tokio::time::timeout(Duration::from_secs(1), first_update(checks)).await.unwrap().unwrap(), Some(28));
    }

    #[tokio::test]
    async fn distinguish_unavailable_and_current() {
        for current in [false, true] {
            let checks = [false, current].into_iter().map(|ok| async move {
                if ok { Ok(None::<u8>) } else { Err(anyhow!("offline")) }
            }).collect();
            assert_eq!(first_update(checks).await.is_ok(), current);
        }
    }

    /// 只替换临时副本，用真实清单和签名验证旧版升级。
    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore]
    async fn update_a_copy_of_previous_release() -> Result<()> {
        use std::process::Command;
        use tauri::test::{mock_builder, mock_context, noop_assets};
        let old = std::env::var("SUBCAST_PREVIOUS_APP")?;
        let root = std::env::temp_dir().join(format!("subcast-update-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root)?;
        let bundle = root.join("SubCast.app");
        assert!(Command::new("ditto").arg(old).arg(&bundle).status()?.success());
        let version = || -> Result<String> {
            let output = Command::new("plutil").args(["-extract", "CFBundleShortVersionString", "raw"])
                .arg(bundle.join("Contents/Info.plist")).output()?;
            Ok(String::from_utf8(output.stdout)?.trim().to_owned())
        };
        let mut ctx = mock_context(noop_assets());
        ctx.package_info_mut().version = version()?.parse()?;
        let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json"))?;
        ctx.config_mut().plugins = serde_json::from_value(conf["plugins"].clone())?;
        let app = mock_builder().plugin(tauri_plugin_updater::Builder::new().build()).build(ctx)?;
        let u = check_sources(app.handle(), || app.updater_builder()
            .executable_path(bundle.join("Contents/MacOS/subcast"))).await?
            .ok_or_else(|| anyhow!("需要低于线上版本的旧包"))?;
        let mut bytes = verified_package(app.handle(), &u).await?;
        assert!(!bytes.is_empty());
        bytes[0] ^= 1;
        assert!(u.verify(&bytes).is_err());
        bytes[0] ^= 1;
        u.install(&bytes)?;
        assert_eq!(version()?, u.version);
        assert!(Command::new("codesign").args(["--verify", "--deep", "--strict"]).arg(&bundle).status()?.success());
        println!("{} -> {} ({} bytes)", u.current_version, u.version, bytes.len());
        std::fs::remove_dir_all(root)?;
        Ok(())
    }

}
