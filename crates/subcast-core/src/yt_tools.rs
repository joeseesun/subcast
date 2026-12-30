/**
 * [INPUT]: depends on crate::asr::download for resilient file fetching and crate::agents::child_path for runtime lookup
 * [OUTPUT]: provides QuickJS-ng (`ensure_js_runtime`, `find_js_runtime`, `find_qjs`) and Rust BgUtil PO Token provider (`ensure_pot_provider`, `pot_provider_ready`, `plugin_dir_if_ready`)
 * [POS]: YouTube extraction toolchain manager in subcast-core. Consumed by asr.rs so yt-dlp always has a working JS runtime and PO-token generator across macOS, Windows, and Linux.
 * [PROTOCOL]: Update this header on change, then check AGENTS.md
 */
use anyhow::{anyhow, Context, Result};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

pub const QJS_VERSION: &str = "v0.18.0";
pub const QJS_MIRROR: &str = "https://subcast.qiaomu.ai/tools/qjs";
pub const QJS_GITHUB: &str = "https://github.com/quickjs-ng/quickjs/releases/download/v0.18.0";

pub const BGUTIL_VERSION: &str = "v0.8.1";
pub const BGUTIL_MIRROR: &str = "https://subcast.qiaomu.ai/tools/bgutil-pot";
pub const BGUTIL_GITHUB: &str =
    "https://github.com/jim60105/bgutil-ytdlp-pot-provider-rs/releases/download/v0.8.1";
pub const BGUTIL_PLUGIN_ZIP: &str = "bgutil-ytdlp-pot-provider-rs.zip";

static QJS_LOCK: once_cell::sync::Lazy<tokio::sync::Mutex<()>> =
    once_cell::sync::Lazy::new(|| tokio::sync::Mutex::new(()));
static POT_LOCK: once_cell::sync::Lazy<tokio::sync::Mutex<()>> =
    once_cell::sync::Lazy::new(|| tokio::sync::Mutex::new(()));
static VERIFIED_JS_RUNTIME: once_cell::sync::Lazy<parking_lot::Mutex<Option<PathBuf>>> =
    once_cell::sync::Lazy::new(|| parking_lot::Mutex::new(None));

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

/// Ensures at least one usable JS runtime is available for yt-dlp's YouTube EJS challenge solver.
/// Returns `Ok(Some(qjs_path))` when QuickJS-ng was downloaded into `<data>/bin`, or `Ok(None)`
/// when a supported runtime (`deno >= 2`, `node >= 20`, `bun >= 1`, or `qjs`) was already present.
pub async fn ensure_js_runtime(data: &Path) -> Result<Option<PathBuf>> {
    crate::asr::remember_data_dir(data);
    if has_usable_js_runtime(data).await {
        return Ok(None);
    }
    let _guard = QJS_LOCK.lock().await;
    if has_usable_js_runtime(data).await {
        return Ok(None);
    }
    let asset = qjs_asset().ok_or_else(|| anyhow!("当前系统架构暂不支持自动安装 QuickJS"))?;
    let bin_dir = data.join("bin");
    tokio::fs::create_dir_all(&bin_dir).await?;
    let dest = bin_dir.join(exe("qjs"));
    let tmp = bin_dir.join(format!("qjs.{}.download", uuid::Uuid::new_v4().simple()));
    let cancel = AtomicBool::new(false);
    download_from_mirrors(&[QJS_MIRROR, QJS_GITHUB], asset, &tmp, &cancel, |_, _| {}).await?;
    set_executable(&tmp).await;
    if !smoke_test_binary(&tmp, &["-e", "1+1"]).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(anyhow!("QuickJS 运行校验失败"));
    }
    if let Err(e) = crate::asr::replace_executable(&tmp, &dest).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(e);
    }
    *VERIFIED_JS_RUNTIME.lock() = Some(dest.clone());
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

/// Installs the Rust BgUtil PO Token provider (`bgutil-pot`) and yt-dlp CLI plugin into `<data>/bin`.
pub async fn ensure_pot_provider(
    data: &Path,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf> {
    crate::asr::remember_data_dir(data);
    if pot_provider_ready(data) {
        let _ = tokio::fs::create_dir_all(bgutil_cache_dir(data)).await;
        return Ok(bgutil_plugin_dir(data));
    }
    let _guard = POT_LOCK.lock().await;
    if pot_provider_ready(data) {
        let _ = tokio::fs::create_dir_all(bgutil_cache_dir(data)).await;
        return Ok(bgutil_plugin_dir(data));
    }

    let asset = bgutil_asset().ok_or_else(|| anyhow!("当前系统架构暂不支持自动安装 YouTube 验证组件"))?;
    let bin_dir = data.join("bin");
    tokio::fs::create_dir_all(&bin_dir).await?;

    let plugin_root = bgutil_plugin_dir(data);
    if !bgutil_cli_plugin_file(data).is_file() {
        let zip_tmp = bin_dir.join(format!("bgutil-plugin.{}.zip.download", uuid::Uuid::new_v4().simple()));
        download_from_mirrors(
            &[BGUTIL_MIRROR, BGUTIL_GITHUB],
            BGUTIL_PLUGIN_ZIP,
            &zip_tmp,
            cancel,
            |_, _| {},
        )
        .await?;
        let zip_c = zip_tmp.clone();
        let root_c = plugin_root.clone();
        let res = tokio::task::spawn_blocking(move || extract_bgutil_cli_plugin(&zip_c, &root_c))
            .await?;
        let _ = tokio::fs::remove_file(&zip_tmp).await;
        res?;
    }

    let bin_dest = bgutil_bin_path(data);
    if !bin_dest.is_file() {
        let bin_tmp = bin_dir.join(format!("bgutil-pot.{}.download", uuid::Uuid::new_v4().simple()));
        download_from_mirrors(
            &[BGUTIL_MIRROR, BGUTIL_GITHUB],
            asset,
            &bin_tmp,
            cancel,
            |got, total| on_progress(got, total),
        )
        .await?;
        set_executable(&bin_tmp).await;
        if !smoke_test_binary(&bin_tmp, &["--version"]).await {
            let _ = tokio::fs::remove_file(&bin_tmp).await;
            return Err(anyhow!("YouTube 验证组件运行校验失败"));
        }
        if let Err(e) = crate::asr::replace_executable(&bin_tmp, &bin_dest).await {
            let _ = tokio::fs::remove_file(&bin_tmp).await;
            return Err(e);
        }
    }

    tokio::fs::create_dir_all(bgutil_cache_dir(data)).await?;
    Ok(plugin_root)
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
}
