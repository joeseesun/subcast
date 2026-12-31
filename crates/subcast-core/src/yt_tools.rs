/**
 * [INPUT]: depends on crate::asr::download, crate::net, and crate::agents::child_path for runtime lookup and remote release checks
 * [OUTPUT]: provides version-tracked QuickJS-ng (`ensure_js_runtime`, `find_js_runtime`, `find_qjs`), Rust BgUtil PO Token provider (`ensure_pot_provider`, `pot_provider_ready`, `plugin_dir_if_ready`), rollback-safe `swap_binary_safely`, `newer_semver`, `upgrade_companion_tools`, and zero-network `companion_tools_status`
 * [POS]: YouTube extraction toolchain manager in subcast-core. Consumed by asr.rs so yt-dlp always has up-to-date JS runtime and PO-token generator across macOS, Windows, and Linux.
 * [PROTOCOL]: Update this header on change, then check AGENTS.md
 */
use anyhow::{anyhow, Context, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;
#[cfg(windows)]
use std::time::{SystemTime, UNIX_EPOCH};

pub const QJS_VERSION: &str = "v0.18.0";
pub const QJS_VERSION_FILE: &str = "qjs.version";
pub const QJS_MIRROR: &str = "https://subcast.qiaomu.ai/tools/qjs";
pub const QJS_GITHUB: &str = "https://github.com/quickjs-ng/quickjs/releases/download/v0.18.0";

pub const BGUTIL_VERSION: &str = "v0.8.1";
pub const BGUTIL_VERSION_FILE: &str = "bgutil-pot.version";
pub const BGUTIL_MIRROR: &str = "https://subcast.qiaomu.ai/tools/bgutil-pot";
pub const BGUTIL_GITHUB_BASE: &str =
    "https://github.com/jim60105/bgutil-ytdlp-pot-provider-rs/releases/download";
pub const BGUTIL_GITHUB: &str =
    "https://github.com/jim60105/bgutil-ytdlp-pot-provider-rs/releases/download/v0.8.1";
const BGUTIL_LATEST_API: &str =
    "https://api.github.com/repos/jim60105/bgutil-ytdlp-pot-provider-rs/releases/latest";
pub const BGUTIL_PLUGIN_ZIP: &str = "bgutil-ytdlp-pot-provider-rs.zip";

static QJS_LOCK: once_cell::sync::Lazy<tokio::sync::Mutex<()>> =
    once_cell::sync::Lazy::new(|| tokio::sync::Mutex::new(()));
static POT_LOCK: once_cell::sync::Lazy<tokio::sync::Mutex<()>> =
    once_cell::sync::Lazy::new(|| tokio::sync::Mutex::new(()));
static VERIFIED_JS_RUNTIME: once_cell::sync::Lazy<parking_lot::Mutex<Option<PathBuf>>> =
    once_cell::sync::Lazy::new(|| parking_lot::Mutex::new(None));

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct JsRuntimeStatus {
    pub ready: bool,
    pub kind: Option<String>,
    pub managed: bool,
    pub path: Option<String>,
    pub version: Option<String>,
    pub pinned_version: String,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PotProviderStatus {
    pub ready: bool,
    pub path: Option<String>,
    pub version: Option<String>,
    pub pinned_version: String,
}

#[derive(Serialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CompanionUpgradeSummary {
    pub qjs_updated: bool,
    pub pot_updated: bool,
    pub qjs_version: Option<String>,
    pub pot_version: Option<String>,
}

/// Parses semver-like tags (`v0.18.0`, `0.8.1-rc1`, `1.2`) and returns true iff `a > b`.
pub fn newer_semver(a: &str, b: &str) -> bool {
    let parse = |s: &str| -> Option<Vec<u64>> {
        let core = s
            .trim()
            .trim_start_matches(['v', 'V'])
            .split(['-', '+'])
            .next()?
            .trim();
        if core.is_empty() {
            return None;
        }
        core.split('.')
            .map(|part| part.parse::<u64>().ok())
            .collect::<Option<Vec<_>>>()
    };
    let (Some(mut x), Some(mut y)) = (parse(a), parse(b)) else {
        return false;
    };
    let len = x.len().max(y.len());
    x.resize(len, 0);
    y.resize(len, 0);
    x > y
}

pub fn read_version_marker(data: &Path, file: &str) -> Option<String> {
    let p = data.join("bin").join(file);
    std::fs::read_to_string(p)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn write_version_marker(data: &Path, file: &str, ver: &str) -> Result<()> {
    let bin_dir = data.join("bin");
    std::fs::create_dir_all(&bin_dir)?;
    let dest = bin_dir.join(file);
    let tmp = bin_dir.join(format!("{file}.tmp"));
    std::fs::write(&tmp, ver.trim())?;
    std::fs::rename(&tmp, &dest)?;
    Ok(())
}

#[cfg(windows)]
fn cleanup_stale_old_files(dest: &Path) {
    let Some(dir) = dest.parent() else { return };
    let Some(base) = dest.file_name().and_then(|n| n.to_str()) else { return };
    let prefix = format!("{base}.old.");
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with(&prefix) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Replaces `dest` with `staged` safely across Unix and Windows (with rollback if a running Windows `.exe` cannot be replaced).
pub async fn swap_binary_safely(staged: &Path, dest: &Path) -> Result<()> {
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    #[cfg(unix)]
    {
        set_executable(staged).await;
        tokio::fs::rename(staged, dest).await?;
        Ok(())
    }
    #[cfg(windows)]
    {
        cleanup_stale_old_files(dest);
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let file_name = dest
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("bin.exe");
        let backup = dest.with_file_name(format!("{file_name}.old.{ts}"));
        let moved_old = if dest.exists() {
            tokio::fs::rename(dest, &backup).await?;
            true
        } else {
            false
        };
        if let Err(err) = tokio::fs::rename(staged, dest).await {
            if moved_old {
                let _ = tokio::fs::rename(&backup, dest).await;
            }
            return Err(err.into());
        }
        if moved_old {
            let _ = tokio::fs::remove_file(&backup).await;
        }
        Ok(())
    }
}

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

pub fn qjs_asset() -> Option<&'static str> {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("qjs-darwin-arm64")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("qjs-darwin-x86_64")
    } else if cfg!(all(target_os = "windows", not(target_arch = "x86"))) {
        Some("qjs-windows-x86_64.exe")
    } else if cfg!(all(target_os = "windows", target_arch = "x86")) {
        Some("qjs-windows-x86.exe")
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some("qjs-linux-aarch64")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("qjs-linux-x86_64")
    } else {
        None
    }
}

pub fn bgutil_asset() -> Option<&'static str> {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("bgutil-pot-macos-aarch64")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("bgutil-pot-macos-x86_64")
    } else if cfg!(all(target_os = "windows", not(target_arch = "x86"))) {
        Some("bgutil-pot-windows-x86_64.exe")
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some("bgutil-pot-linux-aarch64")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("bgutil-pot-linux-x86_64")
    } else {
        None
    }
}

fn runtime_search_dirs(data: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![data.join("bin")];
    let raw = crate::agents::child_path();
    dirs.extend(std::env::split_paths(&raw));
    if let Some(home) = dirs::home_dir() {
        for rel in [".deno/bin", ".bun/bin", ".local/bin"] {
            dirs.push(home.join(rel));
        }
    }
    #[cfg(windows)]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let root = PathBuf::from(local);
            dirs.push(root.join("Programs").join("Deno").join("bin"));
            dirs.push(root.join("Microsoft").join("WinGet").join("Links"));
        }
    }
    dirs
}

fn find_js_runtime_candidates(data: &Path) -> Vec<(&'static str, PathBuf)> {
    let dirs = runtime_search_dirs(data);
    let mut found = Vec::new();
    for (kind, bin) in [
        ("deno", "deno"),
        ("quickjs", "qjs"),
        ("node", "node"),
        ("bun", "bun"),
    ] {
        let fname = exe(bin);
        if let Some(path) = dirs.iter().map(|d| d.join(&fname)).find(|p| p.is_file()) {
            found.push((kind, path));
        }
    }
    found
}

/// Finds an already-installed JS runtime (`deno`, `qjs`, `node`, `bun`) usable by yt-dlp EJS.
pub fn find_js_runtime(data: &Path) -> Option<(&'static str, PathBuf)> {
    find_js_runtime_candidates(data).into_iter().next()
}

/// Parses the major version number from outputs like `v20.11.0`, `deno 2.9.7 (...)`, or `1.2.4`.
pub(crate) fn parse_semver_major(output: &str) -> Option<u64> {
    let first_line = output.lines().next().unwrap_or(output);
    first_line.split_whitespace().find_map(|tok| {
        let trimmed = tok.trim_start_matches(['v', 'V']);
        let (major, rest) = trimmed.split_once('.')?;
        if rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            major.parse::<u64>().ok()
        } else {
            None
        }
    })
}

async fn read_version_stdout(bin: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        cmd.creation_flags(0x08000000);
    }
    let out = tokio::time::timeout(std::time::Duration::from_secs(10), cmd.output())
        .await
        .ok()?
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

async fn is_runtime_usable(kind: &str, bin: &Path) -> bool {
    match kind {
        "quickjs" => smoke_test_binary(bin, &["-e", "1+1"]).await,
        "deno" => read_version_stdout(bin, &["--version"])
            .await
            .and_then(|s| parse_semver_major(&s))
            .is_some_and(|m| m >= 2),
        "bun" => read_version_stdout(bin, &["--version"])
            .await
            .and_then(|s| parse_semver_major(&s))
            .is_some_and(|m| m >= 1),
        "node" => read_version_stdout(bin, &["--version"])
            .await
            .and_then(|s| parse_semver_major(&s))
            .is_some_and(|m| m >= 20),
        _ => false,
    }
}

/// Checks whether a yt-dlp-compatible JS runtime is already available (fast path for bundled `qjs`,
/// version-checked & cached for external `deno`/`node`/`bun`/`qjs`).
async fn has_usable_js_runtime(data: &Path) -> bool {
    if data.join("bin").join(exe("qjs")).is_file() {
        return true;
    }
    if let Some(cached) = VERIFIED_JS_RUNTIME.lock().clone() {
        if cached.is_file() {
            return true;
        }
    }
    for (kind, path) in find_js_runtime_candidates(data) {
        if is_runtime_usable(kind, &path).await {
            *VERIFIED_JS_RUNTIME.lock() = Some(path);
            return true;
        }
    }
    false
}

/// Finds `qjs` in `<data>/bin` first, then system search directories.
pub fn find_qjs(data: &Path) -> Option<PathBuf> {
    let fname = exe("qjs");
    let own = data.join("bin").join(&fname);
    if own.is_file() {
        return Some(own);
    }
    runtime_search_dirs(data)
        .into_iter()
        .map(|d| d.join(&fname))
        .find(|p| p.is_file())
}

async fn smoke_test_binary(bin: &Path, args: &[&str]) -> bool {
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        cmd.creation_flags(0x08000000);
    }
    matches!(
        tokio::time::timeout(std::time::Duration::from_secs(10), cmd.status()).await,
        Ok(Ok(s)) if s.success()
    )
}

async fn set_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).await;
    }
    #[cfg(not(unix))]
    let _ = path;
}

async fn download_from_mirrors(
    sources: &[&str],
    asset: &str,
    dest: &Path,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<()> {
    let mut last_err = anyhow!("下载 {} 失败", asset);
    for &base in sources {
        let url = format!("{base}/{asset}");
        match crate::asr::download(&url, dest, cancel, |got, total| on_progress(got, total)).await {
            Ok(()) => return Ok(()),
            Err(e) if e.to_string().contains("已取消") => return Err(e),
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

async fn install_qjs_version(data: &Path, version_tag: &str, sources: &[&str]) -> Result<PathBuf> {
    let asset = qjs_asset().ok_or_else(|| anyhow!("当前系统架构暂不支持自动安装 QuickJS"))?;
    let bin_dir = data.join("bin");
    tokio::fs::create_dir_all(&bin_dir).await?;
    let dest = bin_dir.join(exe("qjs"));
    let tmp = bin_dir.join(format!("qjs.{}.download", uuid::Uuid::new_v4().simple()));
    let cancel = AtomicBool::new(false);
    download_from_mirrors(sources, asset, &tmp, &cancel, |_, _| {}).await?;
    set_executable(&tmp).await;
    if !smoke_test_binary(&tmp, &["-e", "1+1"]).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(anyhow!("QuickJS 运行校验失败"));
    }
    if let Err(e) = swap_binary_safely(&tmp, &dest).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(e);
    }
    let _ = write_version_marker(data, QJS_VERSION_FILE, version_tag);
    *VERIFIED_JS_RUNTIME.lock() = Some(dest.clone());
    Ok(dest)
}

/// Ensures at least one usable JS runtime is available for yt-dlp's YouTube EJS challenge solver.
/// Returns `Ok(Some(qjs_path))` when QuickJS-ng was downloaded into `<data>/bin`, or `Ok(None)`
/// when a supported runtime (`deno >= 2`, `node >= 20`, `bun >= 1`, or `qjs`) was already present.
pub async fn ensure_js_runtime(data: &Path) -> Result<Option<PathBuf>> {
    crate::asr::remember_data_dir(data);
    let managed_qjs = data.join("bin").join(exe("qjs"));
    let qjs_current = |d: &Path| {
        managed_qjs.is_file()
            && read_version_marker(d, QJS_VERSION_FILE)
                .as_deref()
                .is_some_and(|v| v == QJS_VERSION || newer_semver(v, QJS_VERSION))
    };
    if qjs_current(data) || (!managed_qjs.is_file() && has_usable_js_runtime(data).await) {
        return Ok(None);
    }
    let _guard = QJS_LOCK.lock().await;
    if qjs_current(data) || (!managed_qjs.is_file() && has_usable_js_runtime(data).await) {
        return Ok(None);
    }
    let dest = install_qjs_version(data, QJS_VERSION, &[QJS_MIRROR, QJS_GITHUB]).await?;
    Ok(Some(dest))
}

pub fn bgutil_bin_path(data: &Path) -> PathBuf {
    data.join("bin").join(exe("bgutil-pot"))
}

pub fn bgutil_plugin_dir(data: &Path) -> PathBuf {
    data.join("bin").join("yt-dlp-plugins")
}

pub fn bgutil_cli_plugin_file(data: &Path) -> PathBuf {
    bgutil_plugin_dir(data)
        .join("bgutil-ytdlp-pot-provider")
        .join("yt_dlp_plugins")
        .join("extractor")
        .join("getpot_bgutil_cli.py")
}

pub fn bgutil_cache_dir(data: &Path) -> PathBuf {
    data.join("cache").join("bgutil-pot")
}

/// True iff both `bgutil-pot` executable and the CLI yt-dlp plugin files are installed.
pub fn pot_provider_ready(data: &Path) -> bool {
    bgutil_bin_path(data).is_file() && bgutil_cli_plugin_file(data).is_file()
}

/// Returns the yt-dlp `--plugin-dirs` directory when the PO Token provider is ready.
pub fn plugin_dir_if_ready(data: &Path) -> Option<PathBuf> {
    pot_provider_ready(data).then(|| bgutil_plugin_dir(data))
}

/// Extracts only the CLI PO Token plugin files (`getpot_bgutil.py` + `getpot_bgutil_cli.py`),
/// intentionally skipping `getpot_bgutil_http.py` so yt-dlp never probes `127.0.0.1:4416`.
fn extract_bgutil_cli_plugin(zip_path: &Path, plugin_root: &Path) -> Result<()> {
    let staging = plugin_root.with_extension("tmp");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;

    let f = std::fs::File::open(zip_path).context("打开 bgutil 插件压缩包失败")?;
    let mut zip = zip::ZipArchive::new(f).context("解析 bgutil 插件压缩包失败")?;
    let mut extracted = 0usize;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        if entry.is_dir() {
            continue;
        }
        let Some(rel) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
            continue;
        };
        let norm = rel.to_string_lossy().replace('\\', "/");
        if norm != "yt_dlp_plugins/extractor/getpot_bgutil.py"
            && norm != "yt_dlp_plugins/extractor/getpot_bgutil_cli.py"
        {
            continue;
        }
        let target = staging.join("bgutil-ytdlp-pot-provider").join(&rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = std::fs::File::create(&target)?;
        std::io::copy(&mut entry, &mut out)?;
        extracted += 1;
    }
    if extracted < 2 {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(anyhow!("bgutil 插件包缺少必需的 CLI 文件"));
    }
    let _ = std::fs::remove_dir_all(plugin_root);
    std::fs::rename(&staging, plugin_root)?;
    Ok(())
}

async fn install_pot_provider_version(
    data: &Path,
    version_tag: &str,
    sources: &[&str],
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf> {
    let asset =
        bgutil_asset().ok_or_else(|| anyhow!("当前系统架构暂不支持自动安装 YouTube 验证组件"))?;
    let bin_dir = data.join("bin");
    tokio::fs::create_dir_all(&bin_dir).await?;

    let plugin_root = bgutil_plugin_dir(data);
    let zip_tmp = bin_dir.join(format!("bgutil-plugin.{}.zip.download", uuid::Uuid::new_v4().simple()));
    download_from_mirrors(sources, BGUTIL_PLUGIN_ZIP, &zip_tmp, cancel, |_, _| {}).await?;
    let zip_c = zip_tmp.clone();
    let root_c = plugin_root.clone();
    let res =
        tokio::task::spawn_blocking(move || extract_bgutil_cli_plugin(&zip_c, &root_c)).await?;
    let _ = tokio::fs::remove_file(&zip_tmp).await;
    res?;

    let bin_dest = bgutil_bin_path(data);
    let bin_tmp = bin_dir.join(format!("bgutil-pot.{}.download", uuid::Uuid::new_v4().simple()));
    download_from_mirrors(sources, asset, &bin_tmp, cancel, |got, total| {
        on_progress(got, total)
    })
    .await?;
    set_executable(&bin_tmp).await;
    if !smoke_test_binary(&bin_tmp, &["--version"]).await {
        let _ = tokio::fs::remove_file(&bin_tmp).await;
        return Err(anyhow!("YouTube 验证组件运行校验失败"));
    }
    if let Err(e) = swap_binary_safely(&bin_tmp, &bin_dest).await {
        let _ = tokio::fs::remove_file(&bin_tmp).await;
        return Err(e);
    }
    let _ = write_version_marker(data, BGUTIL_VERSION_FILE, version_tag);
    tokio::fs::create_dir_all(bgutil_cache_dir(data)).await?;
    Ok(plugin_root)
}

/// Installs or upgrades the Rust BgUtil PO Token provider (`bgutil-pot`) and yt-dlp CLI plugin
/// into `<data>/bin` when missing or older than `BGUTIL_VERSION`.
pub async fn ensure_pot_provider(
    data: &Path,
    cancel: &AtomicBool,
    on_progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf> {
    crate::asr::remember_data_dir(data);
    let is_current = |d: &Path| {
        pot_provider_ready(d)
            && read_version_marker(d, BGUTIL_VERSION_FILE)
                .as_deref()
                .is_some_and(|v| v == BGUTIL_VERSION || newer_semver(v, BGUTIL_VERSION))
    };
    if is_current(data) {
        let _ = tokio::fs::create_dir_all(bgutil_cache_dir(data)).await;
        return Ok(bgutil_plugin_dir(data));
    }
    let _guard = POT_LOCK.lock().await;
    if is_current(data) {
        let _ = tokio::fs::create_dir_all(bgutil_cache_dir(data)).await;
        return Ok(bgutil_plugin_dir(data));
    }
    install_pot_provider_version(
        data,
        BGUTIL_VERSION,
        &[BGUTIL_MIRROR, BGUTIL_GITHUB],
        cancel,
        on_progress,
    )
    .await
}

async fn latest_bgutil_release() -> Option<(String, Vec<String>)> {
    let mirror_fut = async {
        tokio::time::timeout(
            Duration::from_secs(5),
            crate::net::get_text(&format!("{BGUTIL_MIRROR}/VERSION")),
        )
        .await
        .ok()?
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    };
    let github_fut = async {
        let req = crate::net::client()
            .get(BGUTIL_LATEST_API)
            .header("User-Agent", "SubCast")
            .header("Accept", "application/vnd.github+json")
            .send();
        let res = tokio::time::timeout(Duration::from_secs(8), req)
            .await
            .ok()?
            .ok()?;
        if !res.status().is_success() {
            return None;
        }
        let body = res.json::<serde_json::Value>().await.ok()?;
        body["tag_name"]
            .as_str()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let (mirror, github) = tokio::join!(mirror_fut, github_fut);
    match (mirror, github) {
        (Some(m), Some(g)) if newer_semver(&g, &m) => {
            Some((g.clone(), vec![format!("{BGUTIL_GITHUB_BASE}/{g}")]))
        }
        (Some(m), _) => Some((
            m.clone(),
            vec![BGUTIL_MIRROR.to_string(), format!("{BGUTIL_GITHUB_BASE}/{m}")],
        )),
        (None, Some(g)) => Some((g.clone(), vec![format!("{BGUTIL_GITHUB_BASE}/{g}")])),
        (None, None) => None,
    }
}

/// Upgrades already-installed managed companion tools (`qjs` and `bgutil-pot`).
/// Never installs `bgutil-pot` for users who have not triggered YouTube PO-token fallback yet.
pub async fn upgrade_companion_tools(
    data: &Path,
    check_remote: bool,
    repair: bool,
) -> CompanionUpgradeSummary {
    let mut summary = CompanionUpgradeSummary::default();

    let managed_qjs = data.join("bin").join(exe("qjs"));
    if managed_qjs.is_file() {
        let cur = read_version_marker(data, QJS_VERSION_FILE);
        let stale = cur
            .as_deref()
            .is_none_or(|v| newer_semver(QJS_VERSION, v));
        if repair || stale {
            let _guard = QJS_LOCK.lock().await;
            let still_stale = read_version_marker(data, QJS_VERSION_FILE)
                .as_deref()
                .is_none_or(|v| newer_semver(QJS_VERSION, v));
            if (repair || still_stale)
                && install_qjs_version(data, QJS_VERSION, &[QJS_MIRROR, QJS_GITHUB])
                    .await
                    .is_ok()
            {
                summary.qjs_updated = true;
            }
        }
        summary.qjs_version = read_version_marker(data, QJS_VERSION_FILE);
    }

    if pot_provider_ready(data) {
        let cur = read_version_marker(data, BGUTIL_VERSION_FILE);
        let mut target_ver = BGUTIL_VERSION.to_string();
        let mut target_sources = vec![BGUTIL_MIRROR.to_string(), BGUTIL_GITHUB.to_string()];
        if check_remote {
            if let Some((remote_ver, remote_sources)) = latest_bgutil_release().await {
                if newer_semver(&remote_ver, &target_ver) {
                    target_ver = remote_ver;
                    target_sources = remote_sources;
                }
            }
        }
        let stale = cur
            .as_deref()
            .is_none_or(|v| newer_semver(&target_ver, v));
        if repair || stale {
            let _guard = POT_LOCK.lock().await;
            let src_refs: Vec<&str> = target_sources.iter().map(String::as_str).collect();
            let cancel = AtomicBool::new(false);
            if install_pot_provider_version(data, &target_ver, &src_refs, &cancel, |_, _| {})
                .await
                .is_ok()
            {
                summary.pot_updated = true;
            }
        }
        summary.pot_version = read_version_marker(data, BGUTIL_VERSION_FILE);
    }

    summary
}

/// Pure local, zero-network status snapshot of companion YouTube extraction tools.
pub fn companion_tools_status(data: &Path) -> (JsRuntimeStatus, PotProviderStatus) {
    let managed_qjs = data.join("bin").join(exe("qjs"));
    let js = if managed_qjs.is_file() {
        JsRuntimeStatus {
            ready: true,
            kind: Some("quickjs".into()),
            managed: true,
            path: Some(managed_qjs.to_string_lossy().into_owned()),
            version: read_version_marker(data, QJS_VERSION_FILE),
            pinned_version: QJS_VERSION.into(),
        }
    } else if let Some((kind, path)) = find_js_runtime(data) {
        JsRuntimeStatus {
            ready: true,
            kind: Some(kind.into()),
            managed: false,
            path: Some(path.to_string_lossy().into_owned()),
            version: None,
            pinned_version: QJS_VERSION.into(),
        }
    } else {
        JsRuntimeStatus {
            ready: false,
            kind: None,
            managed: false,
            path: None,
            version: None,
            pinned_version: QJS_VERSION.into(),
        }
    };

    let pot_ready = pot_provider_ready(data);
    let pot = PotProviderStatus {
        ready: pot_ready,
        path: pot_ready.then(|| bgutil_bin_path(data).to_string_lossy().into_owned()),
        version: pot_ready
            .then(|| read_version_marker(data, BGUTIL_VERSION_FILE))
            .flatten(),
        pinned_version: BGUTIL_VERSION.into(),
    };
    (js, pot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn platform_assets_exist_on_supported_targets() {
        if cfg!(any(
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "macos", target_arch = "x86_64"),
            all(target_os = "windows", target_arch = "x86_64"),
            all(target_os = "linux", target_arch = "aarch64"),
            all(target_os = "linux", target_arch = "x86_64")
        )) {
            assert!(qjs_asset().is_some());
            assert!(bgutil_asset().is_some());
        }
    }

    #[test]
    fn extracts_only_cli_plugin_and_skips_http_plugin() {
        let tmp = std::env::temp_dir().join(format!("subcast-yttools-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&tmp).unwrap();
        let zip_path = tmp.join("plugin.zip");
        {
            let file = std::fs::File::create(&zip_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            for (name, body) in [
                ("yt_dlp_plugins/extractor/getpot_bgutil.py", b"# base" as &[u8]),
                ("yt_dlp_plugins/extractor/getpot_bgutil_cli.py", b"# cli"),
                ("yt_dlp_plugins/extractor/getpot_bgutil_http.py", b"# http"),
            ] {
                zip.start_file(name, opts).unwrap();
                zip.write_all(body).unwrap();
            }
            zip.finish().unwrap();
        }

        let plugin_root = bgutil_plugin_dir(&tmp);
        extract_bgutil_cli_plugin(&zip_path, &plugin_root).unwrap();

        assert!(plugin_root.join("bgutil-ytdlp-pot-provider/yt_dlp_plugins/extractor/getpot_bgutil.py").is_file());
        assert!(bgutil_cli_plugin_file(&tmp).is_file());
        assert!(!plugin_root.join("bgutil-ytdlp-pot-provider/yt_dlp_plugins/extractor/getpot_bgutil_http.py").exists());

        // Not ready until the binary also exists.
        assert!(!pot_provider_ready(&tmp));
        assert!(plugin_dir_if_ready(&tmp).is_none());

        std::fs::create_dir_all(tmp.join("bin")).unwrap();
        std::fs::write(bgutil_bin_path(&tmp), b"stub").unwrap();
        assert!(pot_provider_ready(&tmp));
        assert_eq!(plugin_dir_if_ready(&tmp), Some(plugin_root));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn parses_js_runtime_major_versions() {
        assert_eq!(parse_semver_major("v18.19.0\n"), Some(18));
        assert_eq!(parse_semver_major("v20.11.1\n"), Some(20));
        assert_eq!(parse_semver_major("v24.21.0"), Some(24));
        assert_eq!(parse_semver_major("deno 2.9.7 (release, aarch64-apple-darwin)"), Some(2));
        assert_eq!(parse_semver_major("deno 1.46.0"), Some(1));
        assert_eq!(parse_semver_major("1.2.4\n"), Some(1));
        assert_eq!(parse_semver_major("unknown"), None);
    }

    #[test]
    fn semver_comparison_and_companion_status_markers() {
        assert!(newer_semver("v0.19.0", "v0.18.0"));
        assert!(newer_semver("0.8.2", "v0.8.1"));
        assert!(newer_semver("1.0", "0.9.9"));
        assert!(!newer_semver("v0.8.1", "0.8.1"));
        assert!(!newer_semver("v0.8.0", "v0.8.1"));
        assert!(!newer_semver("nightly", "v0.8.1"));
        assert!(!newer_semver("", "v0.8.1"));

        let tmp = std::env::temp_dir().join(format!("subcast-ytmarkers-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(tmp.join("bin")).unwrap();
        std::fs::write(tmp.join("bin").join(exe("qjs")), b"qjs-stub").unwrap();
        write_version_marker(&tmp, QJS_VERSION_FILE, QJS_VERSION).unwrap();
        std::fs::write(bgutil_bin_path(&tmp), b"pot-stub").unwrap();
        let cli_file = bgutil_cli_plugin_file(&tmp);
        std::fs::create_dir_all(cli_file.parent().unwrap()).unwrap();
        std::fs::write(&cli_file, b"# cli").unwrap();
        write_version_marker(&tmp, BGUTIL_VERSION_FILE, "v0.8.2").unwrap();

        let (js, pot) = companion_tools_status(&tmp);
        assert!(js.ready && js.managed);
        assert_eq!(js.kind.as_deref(), Some("quickjs"));
        assert_eq!(js.version.as_deref(), Some(QJS_VERSION));
        assert!(pot.ready);
        assert_eq!(pot.version.as_deref(), Some("v0.8.2"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn swap_binary_safely_replaces_and_cleans_old() {
        let tmp = std::env::temp_dir().join(format!("subcast-swap-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&tmp).unwrap();
        let dest = tmp.join(exe("tool"));
        let staged = tmp.join("tool.download");
        let stale_old = tmp.join(format!("{}.old.1", exe("tool")));
        std::fs::write(&dest, b"old-binary").unwrap();
        std::fs::write(&stale_old, b"stale").unwrap();
        std::fs::write(&staged, b"new-binary").unwrap();

        swap_binary_safely(&staged, &dest).await.unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"new-binary");
        assert!(!staged.exists());

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
