//! Local transcription with whisper.cpp. The recogniser runs in a child process (this same executable started
//! with `--asr-worker`) so a crash in native code never takes the app down. Audio stays on this computer and is
//! deleted when the job ends; only the text is kept.
use crate::model::{Segment, WordTiming};
use crate::net;
use anyhow::{anyhow, Context, Result};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub struct ModelSpec {
    pub id: &'static str,
    pub name: &'static str,
    /// whisper: whisper.cpp in our own worker process; qwen3: Qwen3-ASR through the CrispASR program.
    pub engine: &'static str,
    /// Hugging Face repository the file comes from.
    pub repo: &'static str,
    pub file: &'static str,
    pub size_mb: u32,
    pub note: &'static str,
}

pub const MODELS: &[ModelSpec] = &[
    ModelSpec { id: "qwen3-asr", name: "Qwen3-ASR 0.6B（推荐）", engine: "qwen3", repo: "cstr/qwen3-asr-0.6b-GGUF", file: "qwen3-asr-0.6b-q8_0.gguf", size_mb: 960, note: "中英文都准，自带标点，专有名词识别好；首次使用另需下载约 20 MB 识别程序" },
    ModelSpec { id: "large-v3-turbo", name: "Whisper large-v3-turbo", engine: "whisper", repo: "ggerganov/whisper.cpp", file: "ggml-large-v3-turbo-q5_0.bin", size_mb: 547, note: "支持语言最多，Apple 芯片上 1 小时音频约 3–5 分钟" },
    ModelSpec { id: "small", name: "Whisper small", engine: "whisper", repo: "ggerganov/whisper.cpp", file: "ggml-small-q5_1.bin", size_mb: 181, note: "体积小、速度快，准确率稍低" },
    ModelSpec { id: "base", name: "Whisper base", engine: "whisper", repo: "ggerganov/whisper.cpp", file: "ggml-base-q5_1.bin", size_mb: 57, note: "最快，适合试用或老电脑" },
];

pub fn spec(id: &str) -> Option<&'static ModelSpec> { MODELS.iter().find(|m| m.id == id) }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub size_mb: u32,
    pub note: String,
    pub installed: bool,
    /** The app whose copy is used (found on this computer, linked, not downloaded). */
    pub from: Option<String>,
}

pub fn models_dir(data: &Path) -> PathBuf { data.join("models") }

pub fn list_models(data: &Path) -> Vec<ModelInfo> {
    adopt_found(data);
    let dir = models_dir(data);
    let mut out: Vec<ModelInfo> = MODELS.iter().map(|m| {
        let path = dir.join(m.file);
        let from = linked_from(&path);
        ModelInfo {
            id: m.id.into(), name: m.name.into(), size_mb: m.size_mb,
            note: m.note.into(),
            installed: path.is_file(),
            from,
        }
    }).collect();
    // Other whisper.cpp / Qwen3-ASR files found on this computer can be used as they are.
    for (name, engine) in extra_files(data) {
        let path = dir.join(&name);
        let size_mb = std::fs::metadata(&path).map(|m| (m.len() / 1_048_576) as u32).unwrap_or(0);
        let label = name.trim_start_matches("ggml-").trim_end_matches(".bin").trim_end_matches(".gguf");
        out.push(ModelInfo {
            id: format!("file:{name}"),
            name: if engine == "qwen3" { format!("Qwen3-ASR（{label}）") } else { format!("Whisper {label}") },
            size_mb,
            note: String::new(),
            installed: path.is_file(),
            from: Some(linked_from(&path).unwrap_or_else(|| "本机".into())),
        });
    }
    out
}

/// A model to run: its engine, file and the id it is recorded under.
#[derive(Clone)]
pub struct Resolved { pub id: String, pub engine: &'static str, pub path: PathBuf }

/// Our own models by id, and files found on this computer as "file:<name>".
pub fn resolve(data: &Path, id: &str) -> Option<Resolved> {
    if let Some(m) = spec(id) { return Some(Resolved { id: m.id.into(), engine: m.engine, path: models_dir(data).join(m.file) }); }
    let name = id.strip_prefix("file:")?;
    if name.contains('/') || name.contains('\\') || name.contains("..") { return None; }
    let engine = engine_of(name)?;
    Some(Resolved { id: id.into(), engine, path: models_dir(data).join(name) })
}

/// whisper.cpp ggml files and Qwen3-ASR GGUF files, by name.
fn engine_of(name: &str) -> Option<&'static str> {
    let n = name.to_lowercase();
    if n.starts_with("ggml-") && n.ends_with(".bin") && !n.contains("silero") && !n.contains("vad") { Some("whisper") }
    else if n.starts_with("qwen3-asr") && n.ends_with(".gguf") { Some("qwen3") }
    else { None }
}

/// The app a linked model file belongs to, from where it lives ("Screen Studio", "Hugging Face 缓存"…).
fn linked_from(path: &Path) -> Option<String> {
    let target = std::fs::read_link(path).ok()?;
    let s = target.to_string_lossy();
    if s.contains("huggingface") { return Some("Hugging Face 缓存".into()); }
    if let Some(i) = s.find("Application Support/") { return s[i + 20..].split('/').next().map(str::to_string); }
    target.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string())
}

/// Model files in our folder that aren't ours: links to files found elsewhere.
fn extra_files(data: &Path) -> Vec<(String, &'static str)> {
    let mut v: Vec<(String, &'static str)> = std::fs::read_dir(models_dir(data)).into_iter().flatten().flatten()
        .filter_map(|e| { let n = e.file_name().to_string_lossy().to_string(); let eng = engine_of(&n)?; (!MODELS.iter().any(|m| m.file == n) && e.path().is_file()).then_some((n, eng)) })
        .collect();
    v.sort();
    v
}

/// Whether a file really is a model of that kind: whisper.cpp files start with "lmgg", GGUF with "GGUF".
fn looks_like_model(path: &Path, engine: &str) -> bool {
    use std::io::Read;
    let Ok(meta) = std::fs::metadata(path) else { return false };
    let min = if engine == "qwen3" { 300 } else { 30 } * 1_048_576;
    if meta.len() < min { return false; }
    let mut magic = [0u8; 4];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut magic)).is_ok()
        && if engine == "qwen3" { &magic == b"GGUF" } else { &magic == b"lmgg" || &magic == b"ggjt" || &magic == b"GGUF" }
}

/// Where other apps keep speech models (whisper.cpp front ends, screen recorders, Hugging Face's cache…).
fn model_roots() -> Vec<(PathBuf, usize)> {
    let h = dirs::home_dir().unwrap_or_default();
    let mut v = vec![
        (h.join(".cache/huggingface/hub"), 5), (h.join(".cache"), 3), (h.join("whisper.cpp/models"), 1),
        (h.join("Downloads"), 1), (h.join(".local/share"), 3),
    ];
    if let Some(d) = dirs::data_dir() { v.push((d, 3)); }       // ~/Library/Application Support, %APPDATA%, ~/.local/share
    // Mac App Store apps keep theirs inside their sandbox containers.
    if cfg!(target_os = "macos") {
        for base in [h.join("Library/Containers"), h.join("Library/Group Containers")] {
            for e in std::fs::read_dir(&base).into_iter().flatten().flatten() {
                let p = e.path();
                v.push((p.join("Data/Library/Application Support"), 3));
                v.push((p.join("Data/Documents"), 2));
                v.push((p.join("Library/Application Support"), 3));
            }
        }
    }
    if let Some(d) = dirs::data_local_dir() { v.push((d, 3)); } // %LOCALAPPDATA%
    v
}

/// Links usable model files found elsewhere on this computer into our models folder (nothing is copied or
/// downloaded; deleting the link here never touches the original). Runs at most once a minute.
static OTHER_FORMATS: parking_lot::Mutex<Vec<PathBuf>> = parking_lot::Mutex::new(Vec::new());
static SEEN_ELSEWHERE: parking_lot::Mutex<Vec<Elsewhere>> = parking_lot::Mutex::new(Vec::new());

/// A Qwen3-ASR copy another app has, in a format SubCast can't run.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Elsewhere { pub app: String, pub format: String }

/// Which app a folder belongs to, from its path.
fn app_of(p: &Path) -> String {
    let s = p.to_string_lossy();
    if s.contains("huggingface") { return "Hugging Face 缓存".into(); }
    for marker in ["Application Support/", "Containers/", "Group Containers/"] {
        if let Some(i) = s.find(marker) { if let Some(n) = s[i + marker.len()..].split('/').next() { return n.to_string(); } }
    }
    p.parent().and_then(|x| x.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

fn describe_other(dirs: Vec<PathBuf>) -> Vec<Elsewhere> {
    let mut out: Vec<Elsewhere> = Vec::new();
    for d in dirs {
        let files: Vec<String> = walkdir_names(&d, 3);
        if !files.iter().any(|f| f.ends_with(".safetensors")) { continue; }
        let mlx = d.to_string_lossy().to_lowercase().contains("mlx") || files.iter().any(|f| f.contains("mlx"));
        let e = Elsewhere { app: app_of(&d), format: if mlx { "MLX".into() } else { "safetensors".into() } };
        if !out.contains(&e) { out.push(e); }
    }
    out
}

fn walkdir_names(d: &Path, depth: usize) -> Vec<String> {
    let mut v = Vec::new();
    for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() && depth > 0 { v.extend(walkdir_names(&p, depth - 1)); } else { v.push(e.file_name().to_string_lossy().to_lowercase()); }
    }
    v
}

/// Qwen3-ASR copies found in other apps that SubCast can't use (format), from the last scan.
pub fn elsewhere() -> Vec<Elsewhere> { SEEN_ELSEWHERE.lock().clone() }

/// Looks again on the next list (Settings › 重新查找).
pub fn rescan() { *SCANNED.lock() = None; }
static SCANNED: parking_lot::Mutex<Option<std::time::Instant>> = parking_lot::Mutex::new(None);

fn adopt_found(data: &Path) {
    let last_scan = &SCANNED;

    {
        let mut last = last_scan.lock();
        if last.is_some_and(|t| t.elapsed().as_secs() < 60) { return; }
        *last = Some(std::time::Instant::now());
    }
    let dir = models_dir(data);
    let _ = std::fs::create_dir_all(&dir);
    let own = dir.canonicalize().unwrap_or(dir.clone());
    let mut found: Vec<PathBuf> = Vec::new();
    fn walk(p: &Path, depth: usize, own: &Path, out: &mut Vec<PathBuf>, budget: &mut usize) {
        if *budget == 0 { return; }
        let Ok(rd) = std::fs::read_dir(p) else { return };
        for e in rd.flatten() {
            *budget = budget.saturating_sub(1);
            if *budget == 0 { return; }
            let Ok(ft) = e.file_type() else { continue };
            let path = e.path();
            if ft.is_symlink() && !path.to_string_lossy().contains("huggingface") { continue; }
            if path.starts_with(own) { continue; }
            let name = e.file_name().to_string_lossy().to_string();
            if (ft.is_file() || ft.is_symlink()) && engine_of(&name).is_some() { out.push(path.clone()); }
            // Qwen3-ASR in formats CrispASR can't read (Hugging Face / MLX safetensors folders), noted for the
            // settings page so the listener knows why it isn't used.
            if ft.is_dir() && name.to_lowercase().replace(['_', '-'], "").contains("qwen3asr") { OTHER_FORMATS.lock().push(path.clone()); }
            else if ft.is_dir() && depth > 0 && !name.starts_with('.') || (ft.is_dir() && depth > 0 && (name == ".cache" || name.starts_with("models--"))) {
                if matches!(name.as_str(), "node_modules" | "Caches" | "Logs" | "CrashReporter" | "Photos" | "MobileSync") { continue; }
                walk(&path, depth - 1, own, out, budget);
            }
        }
    }
    let mut budget = 60_000;
    for (root, depth) in model_roots() { walk(&root, depth, &own, &mut found, &mut budget); }
    *SEEN_ELSEWHERE.lock() = describe_other(std::mem::take(&mut *OTHER_FORMATS.lock()));
    for src in found {
        let Some(name) = src.file_name().map(|n| n.to_string_lossy().to_string()) else { continue };
        let Some(engine) = engine_of(&name) else { continue };
        let real = src.canonicalize().unwrap_or(src.clone());
        let dest = dir.join(&name);
        if dest.exists() || !looks_like_model(&real, engine) { continue; }
        // llama.cpp-style Qwen3-ASR comes as two files (the audio encoder in an mmproj file); CrispASR needs the
        // single-file GGUF, so those (Cap's, for one) can't be used.
        if engine == "qwen3" && real.parent().and_then(|d| std::fs::read_dir(d).ok()).is_some_and(|rd| rd.flatten().any(|e| e.file_name().to_string_lossy().to_lowercase().starts_with("mmproj"))) {
            if let Some(d) = real.parent() { SEEN_ELSEWHERE.lock().push(Elsewhere { app: app_of(d), format: "GGUF（llama.cpp 分体）".into() }); }
            continue;
        }
        #[cfg(unix)]
        let _ = std::os::unix::fs::symlink(&real, &dest);
        #[cfg(windows)]
        let _ = std::fs::hard_link(&real, &dest).or_else(|_| std::os::windows::fs::symlink_file(&real, &dest));
    }
}

/// Streams `url` into `dest` (via a .part file), reporting (received, total). Stops when `cancel` is set.
/// Supports HTTP Range resume on mid-stream drops and falls back to direct connection when proxy fails.
pub async fn download(url: &str, dest: &Path, cancel: &AtomicBool, mut progress: impl FnMut(u64, Option<u64>)) -> Result<()> {
    use tokio::io::AsyncSeekExt;
    let part = dest.with_extension("part");
    if let Some(dir) = dest.parent() { tokio::fs::create_dir_all(dir).await?; }
    let _ = tokio::fs::remove_file(&part).await;

    let mut received = 0u64;
    let mut total: Option<u64> = None;
    let mut use_direct = false;
    let mut last_err = anyhow!("下载失败");

    for attempt in 0..4u64 {
        if cancel.load(Ordering::Relaxed) {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(anyhow!("已取消"));
        }
        if attempt > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(400 * attempt)).await;
        }
        let client = if use_direct { net::direct() } else { net::client() };
        let mut req = client.get(url);
        if received > 0 {
            req = req.header("Range", format!("bytes={received}-"));
        }
        let res = match req.send().await {
            Ok(r) => r,
            Err(e) => {
                last_err = e.into();
                if !use_direct { use_direct = true; }
                continue;
            }
        };
        if !res.status().is_success() {
            let code = res.status().as_u16();
            if received > 0 && code == 416 {
                received = 0;
                let _ = tokio::fs::remove_file(&part).await;
                continue;
            }
            if (code == 403 || code == 429 || code >= 500) && !use_direct {
                use_direct = true;
            }
            last_err = anyhow!("下载失败（{}）", code);
            if code == 404 { break; }
            if code < 500 && code != 429 && attempt >= 1 { break; }
            continue;
        }
        let is_partial = res.status().as_u16() == 206;
        if !is_partial {
            received = 0;
            total = res.content_length();
        } else if total.is_none() {
            total = res.content_length().map(|len| received + len);
        }
        let mut file = if is_partial && received > 0 {
            let mut f = tokio::fs::OpenOptions::new().create(true).write(true).open(&part).await?;
            f.seek(std::io::SeekFrom::Start(received)).await?;
            f
        } else {
            tokio::fs::File::create(&part).await?
        };
        let mut stream = res.bytes_stream();
        let mut last = std::time::Instant::now();
        let mut failed_mid = false;
        while let Some(chunk) = stream.next().await {
            if cancel.load(Ordering::Relaxed) {
                drop(file);
                let _ = tokio::fs::remove_file(&part).await;
                return Err(anyhow!("已取消"));
            }
            match chunk {
                Ok(bytes) => {
                    file.write_all(&bytes).await?;
                    received += bytes.len() as u64;
                    if last.elapsed().as_millis() > 200 {
                        progress(received, total);
                        last = std::time::Instant::now();
                    }
                }
                Err(e) => {
                    last_err = e.into();
                    failed_mid = true;
                    break;
                }
            }
        }
        file.flush().await?;
        drop(file);
        if failed_mid { continue; }
        if let Some(t) = total {
            if received < t {
                last_err = anyhow!("下载不完整");
                continue;
            }
        }
        tokio::fs::rename(&part, dest).await?;
        progress(received, total);
        return Ok(());
    }
    let _ = tokio::fs::remove_file(&part).await;
    Err(last_err)
}

pub async fn download_model(data: &Path, id: &str, cancel: &AtomicBool, mirror_first: bool, mut progress: impl FnMut(u64, Option<u64>)) -> Result<()> {
    let m = spec(id).ok_or_else(|| anyhow!("未知模型"))?;
    let dest = models_dir(data).join(m.file);
    // Hugging Face is often unreachable from mainland China; hf-mirror.com serves the same files.
    let hosts = if mirror_first { ["hf-mirror.com", "huggingface.co"] } else { ["huggingface.co", "hf-mirror.com"] };
    let mut err = anyhow!("下载失败");
    for host in hosts {
        let url = format!("https://{host}/{}/resolve/main/{}", m.repo, m.file);
        match download(&url, &dest, cancel, &mut progress).await {
            Ok(()) => return Ok(()),
            Err(e) if cancel.load(Ordering::Relaxed) => return Err(e),
            Err(e) => err = e,
        }
    }
    Err(err)
}

// ---- yt-dlp (only for YouTube audio) -------------------------------------------------------------

fn exe(name: &str) -> String { if cfg!(windows) { format!("{name}.exe") } else { name.to_string() } }

pub fn find_ytdlp(data: &Path) -> Option<PathBuf> {
    let own = data.join("bin").join(exe("yt-dlp"));
    if own.is_file() { return Some(own); }
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    for d in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] { dirs.push(d.into()); }
    if let Some(h) = dirs::home_dir() { dirs.push(h.join(".local/bin")); }
    dirs.into_iter().map(|d| d.join(exe("yt-dlp"))).find(|p| p.is_file())
}

/// Our mirror of the latest release (server/deploy/sync-ytdlp.sh), reachable where GitHub is slow or blocked.
pub const YTDLP_MIRROR: &str = "https://subcast.qiaomu.ai/tools/yt-dlp";
const YTDLP_GITHUB: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download";

fn ytdlp_asset() -> &'static str {
    if cfg!(target_os = "macos") { "yt-dlp_macos" } else if cfg!(windows) { "yt-dlp.exe" } else if cfg!(target_arch = "aarch64") { "yt-dlp_linux_aarch64" } else { "yt-dlp_linux" }
}

/// Downloads yt-dlp from the mirror, else GitHub, and keeps it only if it matches that release's SHA2-256SUMS.
pub async fn install_ytdlp(data: &Path, cancel: &AtomicBool, progress: impl FnMut(u64, Option<u64>)) -> Result<PathBuf> {
    install_ytdlp_from(data, &[YTDLP_MIRROR, YTDLP_GITHUB], cancel, progress).await
}

async fn install_ytdlp_from(data: &Path, sources: &[&str], cancel: &AtomicBool, mut progress: impl FnMut(u64, Option<u64>)) -> Result<PathBuf> {
    let name = ytdlp_asset();
    let dest = data.join("bin").join(exe("yt-dlp"));
    let mut failure = None;
    for &base in sources {
        #[cfg(target_os = "macos")]
        {
            match fetch_checked_macos_zip(base, &dest, cancel, &mut progress).await {
                Ok(()) => { failure = None; break; }
                Err(e) if e.to_string().contains("已取消") => return Err(e),
                Err(_) => {}
            }
        }
        match fetch_checked(base, name, &dest, cancel, &mut progress).await {
            Ok(()) => { failure = None; break; }
            Err(e) if e.to_string().contains("已取消") => return Err(e),
            Err(e) => failure = Some(e),
        }
    }
    if let Some(e) = failure { return Err(e); }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(real) = std::fs::canonicalize(&dest) {
            let _ = std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o755));
        }
    }
    clear_ytdlp_cap_cache(&dest);
    YTDLP_GENERATION.fetch_add(1, Ordering::AcqRel);
    if let Some(bin_dir) = dest.parent() {
        cleanup_old_binaries(bin_dir);
    }
    // Warm Gatekeeper / security scan once in background on macOS so the first real video run is fast.
    #[cfg(target_os = "macos")]
    {
        let warm = dest.clone();
        tokio::spawn(async move { let _ = ytdlp_version(&warm).await; });
    }
    Ok(dest)
}

#[cfg(target_os = "macos")]
fn cleanup_old_ytdlp_dirs(bin_dir: &Path, keep: &Path) {
    let Ok(entries) = std::fs::read_dir(bin_dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path == keep || !path.is_dir() {
            continue;
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name == "yt-dlp-dir" || name.starts_with("yt-dlp-dir-") || name == "yt-dlp-dir.tmp" {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

#[cfg(target_os = "macos")]
async fn fetch_checked_macos_zip(base: &str, dest: &Path, cancel: &AtomicBool, progress: &mut impl FnMut(u64, Option<u64>)) -> Result<()> {
    use sha2::{Digest, Sha256};
    let name = "yt-dlp_macos.zip";
    let sums = net::get_text(&format!("{base}/SHA2-256SUMS")).await?;
    let want = sums.lines().find_map(|l| {
        let mut it = l.split_whitespace();
        let (hash, file) = (it.next()?, it.next()?);
        (file.trim_start_matches('*') == name).then(|| hash.to_lowercase())
    }).ok_or_else(|| anyhow!("校验清单里没有 {name}"))?;
    let archive = dest.with_extension("zip.download");
    download(&format!("{base}/{name}"), &archive, cancel, |a, b| progress(a, b)).await?;
    let got = hex::encode(Sha256::digest(tokio::fs::read(&archive).await?));
    if got != want {
        let _ = tokio::fs::remove_file(&archive).await;
        return Err(anyhow!("yt-dlp 校验失败（{base}）"));
    }
    let bin_dir = dest.parent().ok_or_else(|| anyhow!("无效安装路径"))?;
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let folder = bin_dir.join(format!("yt-dlp-dir-{ts}"));
    let staging = bin_dir.join("yt-dlp-dir.tmp");
    let archive_c = archive.clone();
    let staging_c = staging.clone();
    let exec_rel = tokio::task::spawn_blocking(move || -> Result<PathBuf> {
        let _ = std::fs::remove_dir_all(&staging_c);
        std::fs::create_dir_all(&staging_c)?;
        let f = std::fs::File::open(&archive_c)?;
        let mut zip = zip::ZipArchive::new(f)?;
        let mut found_exec: Option<PathBuf> = None;
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i)?;
            let Some(rel) = entry.enclosed_name().map(|p| p.to_path_buf()) else { continue };
            let target = staging_c.join(&rel);
            if entry.is_dir() {
                std::fs::create_dir_all(&target)?;
            } else {
                if let Some(p) = target.parent() { std::fs::create_dir_all(p)?; }
                let mut out = std::fs::File::create(&target)?;
                std::io::copy(&mut entry, &mut out)?;
                #[cfg(unix)]
                if let Some(mode) = entry.unix_mode() {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode | 0o644));
                }
                if rel.file_name().is_some_and(|n| n == "yt-dlp_macos")
                    && !rel.components().any(|c| c.as_os_str() == "_internal")
                {
                    found_exec = Some(rel);
                }
            }
        }
        found_exec.ok_or_else(|| anyhow!("yt-dlp_macos.zip 缺少可执行文件"))
    }).await??;
    let _ = tokio::fs::remove_file(&archive).await;
    let _ = tokio::fs::remove_dir_all(&folder).await;
    tokio::fs::rename(&staging, &folder).await?;
    let target_exec = folder.join(&exec_rel);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&target_exec, std::fs::Permissions::from_mode(0o755))?;
        if ytdlp_version_with_timeout(&target_exec, std::time::Duration::from_secs(15)).await.is_none() {
            let _ = tokio::fs::remove_dir_all(&folder).await;
            return Err(anyhow!("yt-dlp 运行校验失败"));
        }
        let tmp_link = bin_dir.join(format!("yt-dlp.link.{ts}"));
        let _ = tokio::fs::remove_file(&tmp_link).await;
        std::os::unix::fs::symlink(Path::new(folder.file_name().unwrap()).join(&exec_rel), &tmp_link)?;
        tokio::fs::rename(&tmp_link, dest).await?;
        cleanup_old_ytdlp_dirs(bin_dir, &folder);
    }
    Ok(())
}

/// Replaces an executable safely across platforms. Delegates to `yt_tools::swap_binary_safely`
/// so locked Windows `.exe` files are rotated out with rollback protection.
pub(crate) async fn replace_executable(tmp: &Path, dest: &Path) -> Result<()> {
    crate::yt_tools::swap_binary_safely(tmp, dest).await
}

/// Best-effort cleanup for rotated Windows `.old.*.exe` backups and abandoned `.download` temp files.
fn cleanup_old_binaries(bin_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(bin_dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if (name.contains(".old.") && name.ends_with(".exe")) || name.ends_with(".download") {
            let stale_download = name.ends_with(".download")
                && entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age.as_secs() < 600);
            if !stale_download {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

async fn fetch_checked(base: &str, name: &str, dest: &Path, cancel: &AtomicBool, progress: &mut impl FnMut(u64, Option<u64>)) -> Result<()> {
    use sha2::{Digest, Sha256};
    let sums = net::get_text(&format!("{base}/SHA2-256SUMS")).await?;
    let want = sums.lines().find_map(|l| {
        let mut it = l.split_whitespace();
        let (hash, file) = (it.next()?, it.next()?);
        (file.trim_start_matches('*') == name).then(|| hash.to_lowercase())
    }).ok_or_else(|| anyhow!("校验清单里没有 {name}"))?;
    let stem = dest.file_stem().and_then(|s| s.to_str()).unwrap_or("yt-dlp");
    let tmp = dest.with_file_name(format!("{stem}.{}.download", uuid::Uuid::new_v4().simple()));
    download(&format!("{base}/{name}"), &tmp, cancel, |a, b| progress(a, b)).await?;
    let got = hex::encode(Sha256::digest(tokio::fs::read(&tmp).await?));
    if got != want {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(anyhow!("yt-dlp 校验失败（{base}）"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755));
    }
    if ytdlp_version_with_timeout(&tmp, std::time::Duration::from_secs(15)).await.is_none() {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(anyhow!("yt-dlp 运行校验失败"));
    }
    if let Err(e) = replace_executable(&tmp, dest).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(e);
    }
    Ok(())
}

/// YouTube changes often and old yt-dlp builds stop working, so the app keeps its own copy (in `bin/`) and
/// refreshes it at most once a day; a failed YouTube job also forces a check and retries once.
pub async fn ytdlp(data: &Path) -> Result<PathBuf> { ytdlp_with(data, |_, _| {}).await }

/// Only one first-time install at a time: the video page prepares yt-dlp while the player may also need it.
static INSTALLING: once_cell::sync::Lazy<tokio::sync::Mutex<()>> = once_cell::sync::Lazy::new(|| tokio::sync::Mutex::new(()));
/// Serializes yt-dlp update checks and upgrades so background and forced retries never race on state.
static UPDATING: once_cell::sync::Lazy<tokio::sync::Mutex<()>> = once_cell::sync::Lazy::new(|| tokio::sync::Mutex::new(()));
static YTDLP_UPDATING: AtomicBool = AtomicBool::new(false);
/// Incremented whenever `install_ytdlp_from` finishes installing or upgrading the managed yt-dlp binary.
static YTDLP_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Remembers the app data directory so `resolve_data_dir` still locates `<data>/bin` tools when using a system yt-dlp.
static DATA_DIR: once_cell::sync::Lazy<parking_lot::RwLock<Option<PathBuf>>> =
    once_cell::sync::Lazy::new(|| parking_lot::RwLock::new(None));
/// Cached `--js-runtimes` support keyed by `(path, file_len, mtime_ns)` so in-place upgrades invalidate automatically.
static JS_RUNTIMES_CACHE: once_cell::sync::Lazy<
    parking_lot::Mutex<std::collections::HashMap<(PathBuf, u64, u128), bool>>,
> = once_cell::sync::Lazy::new(Default::default);

const SYSTEM_YTDLP_VERSION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const TOOLCHAIN_STATE_FILE: &str = "toolchain-state.json";

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct YtdlpUpdateState {
    pub last_checked_at_ms: Option<i64>,
    pub last_success_at_ms: Option<i64>,
    pub last_updated_at_ms: Option<i64>,
    pub installed_version: Option<String>,
    pub installed_mtime_ns: Option<u128>,
    pub latest_known_version: Option<String>,
    pub latest_source: Option<String>,
    pub last_result: String,
    pub last_error: Option<String>,
    pub consecutive_failures: u32,
    pub next_retry_after_ms: Option<i64>,
}

impl Default for YtdlpUpdateState {
    fn default() -> Self {
        Self {
            last_checked_at_ms: None,
            last_success_at_ms: None,
            last_updated_at_ms: None,
            installed_version: None,
            installed_mtime_ns: None,
            latest_known_version: None,
            latest_source: None,
            last_result: "never".into(),
            last_error: None,
            consecutive_failures: 0,
            next_retry_after_ms: None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct UpdateCheckOptions {
    pub force: bool,
    pub manual: bool,
    pub install_if_missing: bool,
    pub repair: bool,
    pub include_companions: bool,
}

impl UpdateCheckOptions {
    pub fn background() -> Self {
        Self {
            force: false,
            manual: false,
            install_if_missing: false,
            repair: false,
            include_companions: true,
        }
    }

    pub fn forced_retry() -> Self {
        Self {
            force: true,
            manual: false,
            install_if_missing: true,
            repair: false,
            include_companions: true,
        }
    }

    pub fn manual(repair: bool) -> Self {
        Self {
            force: true,
            manual: true,
            install_if_missing: true,
            repair,
            include_companions: true,
        }
    }
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct YtdlpToolStatus {
    pub installed: bool,
    pub managed: bool,
    pub path: Option<String>,
    pub version: Option<String>,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub stale_days: Option<i64>,
    pub mirror_url: String,
    pub last_checked_at_ms: Option<i64>,
    pub last_updated_at_ms: Option<i64>,
    pub last_result: String,
    pub last_error: Option<String>,
    pub consecutive_failures: u32,
    pub source: Option<String>,
    pub updating: bool,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct MediaToolchainStatus {
    pub ytdlp: YtdlpToolStatus,
    pub js_runtime: crate::yt_tools::JsRuntimeStatus,
    pub pot_provider: crate::yt_tools::PotProviderStatus,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct MediaToolchainUpdateReport {
    pub action: String,
    pub changed: bool,
    pub previous_version: Option<String>,
    pub current_version: Option<String>,
    pub source: Option<String>,
    pub companion_updated: bool,
    pub message: String,
    pub status: MediaToolchainStatus,
}

struct ResetAtomicBool(&'static AtomicBool);
impl Drop for ResetAtomicBool {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub fn is_managed_ytdlp_installed(data: &Path) -> bool {
    data.join("bin").join(exe("yt-dlp")).is_file()
}

fn toolchain_state_path(data: &Path) -> PathBuf {
    data.join("bin").join(TOOLCHAIN_STATE_FILE)
}

pub fn load_toolchain_state(data: &Path) -> YtdlpUpdateState {
    let path = toolchain_state_path(data);
    let Ok(raw) = std::fs::read_to_string(path) else {
        return YtdlpUpdateState::default();
    };
    serde_json::from_str::<YtdlpUpdateState>(&raw).unwrap_or_default()
}

pub fn save_toolchain_state(data: &Path, state: &YtdlpUpdateState) -> Result<()> {
    let path = toolchain_state_path(data);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    let body = serde_json::to_vec_pretty(state)?;
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// Exponential backoff after consecutive update check failures: 15m -> 1h -> 4h.
pub fn retry_backoff_secs(consecutive_failures: u32) -> i64 {
    match consecutive_failures {
        0 => 0,
        1 => 900,
        2 => 3600,
        _ => 14_400,
    }
}

pub fn should_skip_update_check(
    state: &YtdlpUpdateState,
    now_ms: i64,
    opts: UpdateCheckOptions,
    needs_folder: bool,
) -> bool {
    if opts.manual || opts.repair || needs_folder {
        return false;
    }
    if opts.force {
        let cooldown_ms = if state.last_result == "error" {
            120_000
        } else {
            600_000
        };
        return state
            .last_checked_at_ms
            .is_some_and(|t| now_ms.saturating_sub(t) < cooldown_ms);
    }
    if state
        .last_success_at_ms
        .is_some_and(|t| now_ms.saturating_sub(t) < 86_400_000)
    {
        return true;
    }
    state.next_retry_after_ms.is_some_and(|t| t > now_ms)
}

fn file_fingerprint(path: &Path) -> Option<(u64, u128)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some((meta.len(), mtime_ns))
}

fn parse_ytdlp_release_date(ver: &str) -> Option<chrono::NaiveDate> {
    let mut parts = ver.trim().split('.');
    let y: i32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let d_part = parts.next()?;
    let d_digits: String = d_part.chars().take_while(|c| c.is_ascii_digit()).collect();
    if d_digits.is_empty() {
        return None;
    }
    let d: u32 = d_digits.parse().ok()?;
    chrono::NaiveDate::from_ymd_opt(y, m, d)
}

fn stale_days_for_version(ver: Option<&str>) -> Option<i64> {
    let date = parse_ytdlp_release_date(ver?)?;
    let today = chrono::Utc::now().date_naive();
    Some((today - date).num_days().max(0))
}

fn build_toolchain_status(
    data: &Path,
    state: &YtdlpUpdateState,
    live_version: Option<String>,
) -> MediaToolchainStatus {
    let own = data.join("bin").join(exe("yt-dlp"));
    let managed = own.is_file();
    let path = if managed {
        Some(own)
    } else {
        find_ytdlp(data)
    };
    let installed = path.is_some();
    let version = live_version.or_else(|| {
        if managed {
            state.installed_version.clone()
        } else {
            None
        }
    });
    let update_available = match (version.as_deref(), state.latest_known_version.as_deref()) {
        (Some(cur), Some(latest)) => newer_version(latest, cur),
        _ => false,
    };
    let stale_days = stale_days_for_version(version.as_deref());
    let (js_runtime, pot_provider) = crate::yt_tools::companion_tools_status(data);
    MediaToolchainStatus {
        ytdlp: YtdlpToolStatus {
            installed,
            managed,
            path: path.map(|p| p.to_string_lossy().into_owned()),
            version,
            latest_version: state.latest_known_version.clone(),
            update_available,
            stale_days,
            mirror_url: YTDLP_MIRROR.into(),
            last_checked_at_ms: state.last_checked_at_ms,
            last_updated_at_ms: state.last_updated_at_ms,
            last_result: state.last_result.clone(),
            last_error: state.last_error.clone(),
            consecutive_failures: state.consecutive_failures,
            source: state.latest_source.clone(),
            updating: YTDLP_UPDATING.load(Ordering::Acquire),
        },
        js_runtime,
        pot_provider,
    }
}

/// Pure local, zero-network, zero-subprocess snapshot for fast diagnostics.
pub fn toolchain_status_sync(data: &Path) -> MediaToolchainStatus {
    let state = load_toolchain_state(data);
    build_toolchain_status(data, &state, None)
}

/// Reads toolchain status, probing `--version` (5s timeout) if cached version is missing or stale.
pub async fn toolchain_status(data: &Path) -> MediaToolchainStatus {
    remember_data_dir(data);
    let mut state = load_toolchain_state(data);
    let own = data.join("bin").join(exe("yt-dlp"));
    let live_ver = if own.is_file() {
        let mtime = file_fingerprint(&own).map(|(_, m)| m);
        if state.installed_version.is_none() || state.installed_mtime_ns != mtime {
            let v = ytdlp_version_with_timeout(&own, SYSTEM_YTDLP_VERSION_TIMEOUT).await;
            if let Some(ref ver) = v {
                state.installed_version = Some(ver.clone());
                state.installed_mtime_ns = mtime;
                let _ = save_toolchain_state(data, &state);
            }
            v
        } else {
            state.installed_version.clone()
        }
    } else if let Some(sys) = find_ytdlp(data) {
        ytdlp_version_with_timeout(&sys, SYSTEM_YTDLP_VERSION_TIMEOUT).await
    } else {
        None
    };
    build_toolchain_status(data, &state, live_ver)
}

pub(crate) fn remember_data_dir(data: &Path) {
    let mut guard = DATA_DIR.write();
    if guard.as_deref() != Some(data) {
        *guard = Some(data.to_path_buf());
    }
}

fn clear_ytdlp_cap_cache(path: &Path) {
    JS_RUNTIMES_CACHE.lock().retain(|(p, _, _), _| p != path);
}

async fn ytdlp_version_with_timeout(bin: &Path, timeout: std::time::Duration) -> Option<String> {
    let mut cmd = tokio::process::Command::new(bin);
    cmd.arg("--version").kill_on_drop(true);
    #[cfg(windows)]
    { cmd.creation_flags(0x08000000); }
    let out = tokio::time::timeout(timeout, cmd.output()).await.ok()?.ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub async fn ytdlp_version(bin: &Path) -> Option<String> {
    ytdlp_version_with_timeout(bin, std::time::Duration::from_secs(45)).await
}

fn needs_macos_folder_migration(own: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        std::fs::symlink_metadata(own).is_ok_and(|m| !m.file_type().is_symlink())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = own;
        false
    }
}

/// Like `ytdlp`, reporting the first-time download (about 35 MB) so the UI can show it.
pub async fn ytdlp_with(data: &Path, progress: impl FnMut(u64, Option<u64>)) -> Result<PathBuf> {
    remember_data_dir(data);
    let bin_dir = data.join("bin");
    cleanup_old_binaries(&bin_dir);
    let own_ff = bin_dir.join(exe("ffmpeg"));
    if own_ff.is_file() {
        let ff = own_ff.clone();
        if !tokio::task::spawn_blocking(move || crate::videoclip::is_ffmpeg_usable(&ff)).await.unwrap_or(true) {
            let _ = tokio::fs::remove_file(&own_ff).await;
        }
    }
    let own = bin_dir.join(exe("yt-dlp"));
    if !own.is_file() {
        let _one = INSTALLING.lock().await;
        if !own.is_file() {
            match install_ytdlp(data, &AtomicBool::new(false), progress).await {
                Ok(p) => {
                    let _ = crate::yt_tools::ensure_js_runtime(data).await;
                    return Ok(p);
                }
                // GitHub unreachable: a system-wide copy (Homebrew, pip) is better than nothing.
                Err(e) => {
                    let found = find_ytdlp(data).ok_or(e)?;
                    let _ = crate::yt_tools::ensure_js_runtime(data).await;
                    return Ok(found);
                }
            }
        }
    }
    let _ = crate::yt_tools::ensure_js_runtime(data).await;
    let d = data.to_path_buf();
    tokio::spawn(async move {
        let _ = check_and_update_toolchain(&d, UpdateCheckOptions::background()).await;
    });
    Ok(own)
}

/// Unified, serialized update entry for `yt-dlp` and already-installed companion tools (`qjs`, `bgutil-pot`).
pub async fn check_and_update_toolchain(
    data: &Path,
    opts: UpdateCheckOptions,
) -> Result<MediaToolchainUpdateReport> {
    remember_data_dir(data);
    let own = data.join("bin").join(exe("yt-dlp"));
    let needs_folder = needs_macos_folder_migration(&own);
    let now_ms = chrono::Utc::now().timestamp_millis();

    let pre_state = load_toolchain_state(data);
    if should_skip_update_check(&pre_state, now_ms, opts, needs_folder) {
        let status = build_toolchain_status(data, &pre_state, None);
        return Ok(MediaToolchainUpdateReport {
            action: "skipped".into(),
            changed: false,
            previous_version: pre_state.installed_version.clone(),
            current_version: pre_state.installed_version.clone(),
            source: pre_state.latest_source.clone(),
            companion_updated: false,
            message: "cooled down".into(),
            status,
        });
    }

    let _guard = UPDATING.lock().await;
    YTDLP_UPDATING.store(true, Ordering::Release);
    let _updating_guard = ResetAtomicBool(&YTDLP_UPDATING);

    let mut state = load_toolchain_state(data);
    let now_ms = chrono::Utc::now().timestamp_millis();
    let needs_folder = needs_macos_folder_migration(&own);
    if should_skip_update_check(&state, now_ms, opts, needs_folder) {
        drop(_updating_guard);
        let status = build_toolchain_status(data, &state, None);
        return Ok(MediaToolchainUpdateReport {
            action: "skipped".into(),
            changed: false,
            previous_version: state.installed_version.clone(),
            current_version: state.installed_version.clone(),
            source: state.latest_source.clone(),
            companion_updated: false,
            message: "cooled down".into(),
            status,
        });
    }

    if !own.is_file() && !opts.install_if_missing && !opts.repair {
        drop(_updating_guard);
        let status = build_toolchain_status(data, &state, None);
        return Ok(MediaToolchainUpdateReport {
            action: "skipped".into(),
            changed: false,
            previous_version: None,
            current_version: None,
            source: None,
            companion_updated: false,
            message: "managed yt-dlp not installed".into(),
            status,
        });
    }

    state.last_checked_at_ms = Some(now_ms);
    let prev_version = if own.is_file() {
        ytdlp_version_with_timeout(&own, SYSTEM_YTDLP_VERSION_TIMEOUT).await
    } else {
        None
    };

    // Probe both mirror and GitHub so a lagging mirror never traps users on a broken build.
    let (mirror, github) = tokio::join!(mirror_ytdlp_version(), github_ytdlp_version());
    let (latest, source_tag, sources): (String, &'static str, &[&str]) = match (mirror, github) {
        (Ok(m), Ok(g)) if newer_version(&g, &m) => (g, "github", &[YTDLP_GITHUB]),
        (Ok(m), _) => (m, "mirror", &[YTDLP_MIRROR, YTDLP_GITHUB]),
        (Err(_), Ok(g)) => (g, "github", &[YTDLP_MIRROR, YTDLP_GITHUB]),
        (Err(_), Err(e)) => {
            if !opts.repair {
                state.consecutive_failures = state.consecutive_failures.saturating_add(1);
                state.last_result = "error".into();
                state.last_error = Some(e.to_string());
                state.next_retry_after_ms =
                    Some(now_ms + retry_backoff_secs(state.consecutive_failures) * 1000);
                let _ = save_toolchain_state(data, &state);
                return Err(e);
            }
            (String::new(), "mirror", &[YTDLP_MIRROR, YTDLP_GITHUB])
        }
    };

    if !latest.is_empty() {
        state.latest_known_version = Some(latest.clone());
        state.latest_source = Some(source_tag.into());
    }

    let need_install = opts.repair
        || needs_folder
        || !own.is_file()
        || (!latest.is_empty()
            && !prev_version
                .as_deref()
                .is_some_and(|cur| cur == latest || newer_version(cur, &latest)));

    let mut action = "up_to_date".to_string();
    let mut changed = false;
    let mut current_version = prev_version.clone();

    if need_install {
        match install_ytdlp_from(data, sources, &AtomicBool::new(false), |_, _| {}).await {
            Ok(installed_path) => {
                changed = true;
                action = if prev_version.is_none() {
                    "installed".into()
                } else {
                    "updated".into()
                };
                current_version =
                    ytdlp_version_with_timeout(&installed_path, SYSTEM_YTDLP_VERSION_TIMEOUT)
                        .await
                        .or_else(|| (!latest.is_empty()).then(|| latest.clone()));
                state.installed_version = current_version.clone();
                state.installed_mtime_ns = file_fingerprint(&installed_path).map(|(_, m)| m);
                state.last_updated_at_ms = Some(now_ms);
            }
            Err(e) => {
                state.consecutive_failures = state.consecutive_failures.saturating_add(1);
                state.last_result = "error".into();
                state.last_error = Some(e.to_string());
                state.next_retry_after_ms =
                    Some(now_ms + retry_backoff_secs(state.consecutive_failures) * 1000);
                let _ = save_toolchain_state(data, &state);
                return Err(e);
            }
        }
    } else {
        state.installed_version = current_version.clone();
        state.installed_mtime_ns = file_fingerprint(&own).map(|(_, m)| m);
    }

    let mut companion_updated = false;
    if opts.include_companions {
        let summary = crate::yt_tools::upgrade_companion_tools(
            data,
            opts.manual || opts.force,
            opts.repair,
        )
        .await;
        companion_updated = summary.qjs_updated || summary.pot_updated;
    }

    state.last_success_at_ms = Some(now_ms);
    state.last_result = action.clone();
    state.last_error = None;
    state.consecutive_failures = 0;
    state.next_retry_after_ms = None;
    let _ = save_toolchain_state(data, &state);

    let message = match action.as_str() {
        "installed" => format!("installed {}", current_version.as_deref().unwrap_or("")),
        "updated" => format!("updated to {}", current_version.as_deref().unwrap_or("")),
        _ => format!("up to date {}", current_version.as_deref().unwrap_or("")),
    };

    drop(_updating_guard);
    let status = build_toolchain_status(data, &state, current_version.clone());
    Ok(MediaToolchainUpdateReport {
        action,
        changed,
        previous_version: prev_version,
        current_version,
        source: state.latest_source.clone(),
        companion_updated,
        message: message.trim().to_string(),
        status,
    })
}

/// Installs the newest release when ours is older. Returns whether it changed anything.
pub async fn update_ytdlp(data: &Path, force: bool) -> Result<bool> {
    let opts = if force {
        UpdateCheckOptions::forced_retry()
    } else {
        UpdateCheckOptions::background()
    };
    let report = check_and_update_toolchain(data, opts).await?;
    Ok(report.changed || report.companion_updated)
}

async fn mirror_ytdlp_version() -> Result<String> {
    let v = net::get_text(&format!("{YTDLP_MIRROR}/VERSION")).await?.trim().to_string();
    // Only GitHub's error is ever shown (when both fail), so this one needs no translation.
    if v.is_empty() { return Err(anyhow!("mirror VERSION is empty")); }
    Ok(v)
}

async fn github_ytdlp_version() -> Result<String> {
    let res = net::client().get("https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest")
        .header("User-Agent", "SubCast").header("Accept", "application/vnd.github+json").send().await?;
    if !res.status().is_success() { return Err(anyhow!("GitHub {}", res.status().as_u16())); }
    Ok(res.json::<serde_json::Value>().await?["tag_name"].as_str().unwrap_or_default().to_string())
}

/// yt-dlp versions are dates with an optional build number (`2026.11.23`, `2026.11.22.232654`); anything else
/// counts as not newer.
fn newer_version(a: &str, b: &str) -> bool {
    let parse = |v: &str| v.split('.').map(|p| p.parse::<u64>()).collect::<Result<Vec<_>, _>>();
    matches!((parse(a), parse(b)), (Ok(x), Ok(y)) if x > y)
}

/// Runs a yt-dlp job; when it fails, updates yt-dlp (if a newer one exists) and tries once more.
pub async fn with_ytdlp<T, F, Fut>(data: &Path, job: F) -> Result<T>
where F: Fn(PathBuf) -> Fut, Fut: std::future::Future<Output = Result<T>> {
    let bin = ytdlp(data).await?;
    let gen_before = YTDLP_GENERATION.load(Ordering::Acquire);
    match job(bin.clone()).await {
        Ok(v) => Ok(v),
        // Cancelled, timed out, non-retryable video status, expired sign-in, or locked browser cookies:
        // updating yt-dlp wouldn't help and wastes time. Generic bot-check errors still allow one update check
        // because outdated yt-dlp builds can trigger false bot challenges.
        Err(e) if {
            let msg = e.to_string();
            msg.contains("已取消") // i18n-ignore
                || msg.contains("超时") // i18n-ignore
                || crate::youtube::is_non_retryable_video_error(&msg)
                || msg.contains(YT_SIGN_IN_AGAIN)
                || browser_locked(&msg)
        } => Err(e), // i18n-ignore
        Err(e) => {
            let updated = update_ytdlp(data, true).await.unwrap_or(false);
            if updated || YTDLP_GENERATION.load(Ordering::Acquire) != gen_before {
                let fresh_bin = data.join("bin").join(exe("yt-dlp"));
                let target = if fresh_bin.is_file() { fresh_bin } else { bin };
                job(target).await
            } else {
                Err(e)
            }
        }
    }
}
/// The browser whose YouTube sign-in yt-dlp may use when YouTube asks to "confirm you're not a bot" (Settings ›
/// 通用; empty = never). Read from the browser each time, never stored by SubCast.
pub static YT_BROWSER: parking_lot::RwLock<String> = parking_lot::RwLock::new(String::new());

/// Remembers if YouTube flagged the current IP in this session so subsequent yt-dlp runs skip wasted no-cookie tries.
static YT_NEEDS_COOKIES: AtomicBool = AtomicBool::new(false);

pub fn reset_cookie_hint() {
    YT_NEEDS_COOKIES.store(false, Ordering::Relaxed);
}

/// Explicit Netscape cookie file path supplied by CLI or settings (never deleted by SubCast).
pub static YT_COOKIES_FILE: once_cell::sync::Lazy<parking_lot::RwLock<Option<PathBuf>>> =
    once_cell::sync::Lazy::new(|| parking_lot::RwLock::new(None));

/// Optional desktop cookie provider callback (creates a temporary Netscape jar that SubCast deletes after one run).
pub type CookieProvider = Box<
    dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<PathBuf>> + Send>>
        + Send
        + Sync,
>;

static COOKIE_PROVIDER: std::sync::OnceLock<CookieProvider> = std::sync::OnceLock::new();

pub fn set_cookie_provider(provider: CookieProvider) {
    let _ = COOKIE_PROVIDER.set(provider);
}

fn safe_ytdlp_path(ytdlp: &Path) -> std::ffi::OsString {
    let raw = crate::agents::child_path();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&raw).collect();
    let ff_name = exe("ffmpeg");
    let healthy_dir = ytdlp.parent()
        .map(|d| d.join(&ff_name))
        .filter(|p| p.is_file() && crate::videoclip::is_ffmpeg_usable(p))
        .or_else(|| resolve_data_dir(ytdlp).and_then(|d| crate::videoclip::find_ffmpeg(&d)))
        .and_then(|p| p.parent().map(Path::to_path_buf));

    #[cfg(windows)]
    {
        let sys_root = std::env::var("SystemRoot")
            .unwrap_or_else(|_| r"C:\Windows".to_string())
            .replace('/', "\\")
            .to_ascii_lowercase();
        let is_win_sys = |d: &Path| {
            let norm = d.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
            norm == sys_root || norm == format!(r"{sys_root}\system32") || norm == format!(r"{sys_root}\syswow64")
        };
        dirs.retain(|d| {
            if is_win_sys(d) {
                return true;
            }
            let cand = d.join(&ff_name);
            !cand.is_file() || crate::videoclip::is_ffmpeg_usable(&cand)
        });
    }

    if let Some(dir) = healthy_dir {
        dirs.retain(|d| d != &dir);
        dirs.insert(0, dir);
    }
    if let Some(app_bin) = resolve_data_dir(ytdlp).map(|d| d.join("bin")) {
        if app_bin.is_dir() && !dirs.iter().any(|d| d == &app_bin) {
            let insert_at = usize::from(!dirs.is_empty() && healthy_dir_matches(&dirs[0], ytdlp));
            dirs.insert(insert_at, app_bin);
        }
    }
    if let Some(ytdlp_dir) = ytdlp.parent().map(Path::to_path_buf) {
        if !dirs.iter().any(|d| d == &ytdlp_dir) {
            let insert_at = usize::from(!dirs.is_empty() && healthy_dir_matches(&dirs[0], ytdlp));
            dirs.insert(insert_at, ytdlp_dir);
        }
    }
    std::env::join_paths(dirs).unwrap_or(raw)
}

fn healthy_dir_matches(dir: &Path, ytdlp: &Path) -> bool {
    ytdlp.parent().is_some_and(|p| p != dir)
}

fn infer_data_dir(ytdlp: &Path) -> Option<PathBuf> {
    let bin_dir = ytdlp.parent()?;
    bin_dir
        .file_name()
        .is_some_and(|n| n == "bin")
        .then(|| bin_dir.parent().map(Path::to_path_buf))
        .flatten()
}

fn resolve_data_dir(ytdlp: &Path) -> Option<PathBuf> {
    infer_data_dir(ytdlp).or_else(|| DATA_DIR.read().clone())
}

/// A yt-dlp command with what YouTube needs today: a JavaScript runtime for its signature challenges (deno, node,
/// bun, or bundled QuickJS-ng; an app opened from the Dock doesn't see the terminal's PATH, so the usual
/// install folders are added), the app's proxy, and the local PO-token plugin when installed.
pub fn ytdlp_command(ytdlp: &Path) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(ytdlp);
    cmd.env("PATH", safe_ytdlp_path(ytdlp));
    let data_dir = resolve_data_dir(ytdlp);
    // Older copies (a system-wide yt-dlp used as a fallback) don't know the option and would refuse to run.
    if knows_js_runtimes(ytdlp) {
        cmd.args([
            "--js-runtimes", "deno",
            "--js-runtimes", "node",
            "--js-runtimes", "bun",
        ]);
        if let Some(qjs_path) = data_dir.as_deref().and_then(crate::yt_tools::find_qjs) {
            let p = qjs_path.display().to_string();
            if p.contains([',', ';']) {
                cmd.args(["--js-runtimes", "quickjs"]);
            } else {
                cmd.args(["--js-runtimes", &format!("quickjs:{p}")]);
            }
        } else {
            cmd.args(["--js-runtimes", "quickjs"]);
        }
    }
    let proxy = net::effective_proxy();
    if !proxy.is_empty() { cmd.args(["--proxy", &proxy]); }
    if let Some(data_dir) = data_dir {
        if let Some(plugin_dir) = crate::yt_tools::plugin_dir_if_ready(&data_dir) {
            cmd.arg("--plugin-dirs").arg(&plugin_dir);
            let pot_bin = crate::yt_tools::bgutil_bin_path(&data_dir);
            let pot_str = pot_bin.display().to_string();
            if !pot_str.contains([',', ';']) {
                cmd.args([
                    "--extractor-args",
                    &format!("youtubepot-bgutilcli:cli_path={pot_str}"),
                ]);
            }
            let cache_dir = crate::yt_tools::bgutil_cache_dir(&data_dir);
            let _ = std::fs::create_dir_all(&cache_dir);
            cmd.env("CACHE_DIR", cache_dir);
            if !proxy.is_empty() {
                cmd.env("HTTPS_PROXY", &proxy).env("HTTP_PROXY", &proxy);
            }
        }
    }
    // A dead connection fails in seconds instead of hanging the player on "正在获取视频地址".
    cmd.args(["--socket-timeout", "15"]);
    #[cfg(windows)]
    {
        cmd.creation_flags(0x08000000);
        cmd.args(["--encoding", "utf-8"]);
        cmd.env("PYTHONUTF8", "1").env("PYTHONIOENCODING", "utf-8");
    }
    cmd.kill_on_drop(true);
    cmd
}

const YT_EMBEDDED_CLIENT: &str = "youtube:player_client=web_embedded";
const YT_FALLBACK_CLIENTS: &str = "youtube:player_client=tv_simply,web_safari,mweb,tv";
const YT_COOKIE_CLIENTS: &str = "youtube:player_client=tv_simply,web_safari,mweb,web_embedded";

fn embed_disabled_error(msg: &str) -> bool {
    let m = msg.to_lowercase();
    m.contains("playback on other websites")
        || m.contains("disabled by the video owner")
        || m.contains("watch on youtube")
}

pub(crate) fn retryable_yt_error(msg: &str) -> bool {
    if crate::youtube::is_non_retryable_video_error(msg)
        || msg.contains("已取消")
        || msg.contains("超时")
    {
        return false;
    }
    if bot_check(msg) || msg.contains("不是机器人") || msg.contains("验证登录") {
        return true;
    }
    let m = msg.to_lowercase();
    m.contains("requested format is not available")
        || m.contains("no video formats found")
        || m.contains("http error 403")
        || m.contains("403: forbidden")
        || m.contains("only images are available")
        || m.contains("sabr")
        || m.contains("po token")
        || m.contains("gvs po token")
        || m.contains("failed to extract any player response")
        || m.contains("unable to extract player response")
        || m.contains("nsig extraction failed")
        || msg.contains("这个视频没有可直接播放的格式")
}

async fn try_cookies_with<T, F, Fut>(job: &F, extra_client: Option<&str>) -> Option<(bool, Result<T>)>
where
    F: Fn(Vec<String>) -> Fut,
    Fut: std::future::Future<Output = Result<T>>,
{
    let mut extra_tail: Vec<String> = Vec::new();
    if let Some(ec) = extra_client {
        extra_tail.push("--extractor-args".into());
        extra_tail.push(ec.to_string());
    }
    let file_cookie = YT_COOKIES_FILE.read().clone().filter(|p| p.is_file());
    if let Some(jar) = file_cookie {
        let mut args = vec!["--cookies".into(), jar.to_string_lossy().into_owned()];
        args.extend(extra_tail);
        return Some((false, job(args).await));
    }
    if let Some(provider) = COOKIE_PROVIDER.get() {
        if let Some(jar) = provider().await {
            let mut args = vec!["--cookies".into(), jar.to_string_lossy().into_owned()];
            args.extend(extra_tail);
            let r = job(args).await;
            let _ = std::fs::remove_file(&jar);
            return Some((true, r));
        }
    }
    None
}

/// Runs a yt-dlp job and, when YouTube answers with bot-check, SABR/403, or missing formats, tries alternate
/// YouTube clients, then a configured cookies file, desktop WebView sign-in, or the listener's browser sign-in.
pub async fn with_bot_fallback<T, F, Fut>(job: F) -> Result<T>
where F: Fn(Vec<String>) -> Fut, Fut: std::future::Future<Output = Result<T>> {
    let mut tried_cookies = false;
    let mut cookie_expired = false;

    if YT_NEEDS_COOKIES.load(Ordering::Relaxed) {
        if let Some((from_provider, res)) = try_cookies_with(&job, None).await {
            tried_cookies = true;
            match res {
                Ok(v) => return Ok(v),
                Err(e) => {
                    let msg = e.to_string();
                    if !retryable_yt_error(&msg) {
                        return Err(e);
                    }
                    if from_provider && bot_check(&msg) {
                        cookie_expired = true;
                    }
                }
            }
        }
    }

    match job(vec![]).await {
        Ok(v) => return Ok(v),
        Err(e) => {
            let msg = e.to_string();
            if !retryable_yt_error(&msg) {
                return Err(e);
            }
            let lower = msg.to_lowercase();
            let hit_bot_or_403 = bot_check(&msg)
                || lower.contains("http error 403")
                || lower.contains("403: forbidden")
                || lower.contains("403");
            if bot_check(&msg) {
                YT_NEEDS_COOKIES.store(true, Ordering::Relaxed);
            }
            if hit_bot_or_403 && !tried_cookies {
                if let Some((from_provider, res)) = try_cookies_with(&job, None).await {
                    tried_cookies = true;
                    match res {
                        Ok(v) => {
                            YT_NEEDS_COOKIES.store(true, Ordering::Relaxed);
                            return Ok(v);
                        }
                        Err(e2) => {
                            let msg2 = e2.to_string();
                            if !retryable_yt_error(&msg2) {
                                return Err(e2);
                            }
                            if from_provider && bot_check(&msg2) {
                                cookie_expired = true;
                            }
                        }
                    }
                }
            }
        }
    }

    let mut last_err: anyhow::Error;

    // Run web_embedded isolated first so SABR/403 formats from mweb/tv_simply cannot poison format selection.
    let embedded = vec!["--extractor-args".to_string(), YT_EMBEDDED_CLIENT.to_string()];
    match job(embedded).await {
        Ok(v) => return Ok(v),
        Err(e) => {
            let msg = e.to_string();
            if !retryable_yt_error(&msg) && !embed_disabled_error(&msg) {
                return Err(e);
            }
            if bot_check(&msg) {
                YT_NEEDS_COOKIES.store(true, Ordering::Relaxed);
            }
        }
    }

    let alt = vec!["--extractor-args".to_string(), YT_FALLBACK_CLIENTS.to_string()];
    match job(alt).await {
        Ok(v) => return Ok(v),
        Err(e) => {
            let msg = e.to_string();
            if !retryable_yt_error(&msg) {
                return Err(e);
            }
            if bot_check(&msg) {
                YT_NEEDS_COOKIES.store(true, Ordering::Relaxed);
            }
            last_err = e;
        }
    }

    if !tried_cookies {
        if let Some((from_provider, res)) = try_cookies_with(&job, None).await {
            match res {
                Ok(v) => return Ok(v),
                Err(e) => {
                    let msg = e.to_string();
                    if !retryable_yt_error(&msg) {
                        return Err(e);
                    }
                    if from_provider && bot_check(&msg) {
                        cookie_expired = true;
                    } else {
                        last_err = e;
                        if let Some((_, res2)) = try_cookies_with(&job, Some(YT_COOKIE_CLIENTS)).await {
                            match res2 {
                                Ok(v) => return Ok(v),
                                Err(e2) => {
                                    if !retryable_yt_error(&e2.to_string()) {
                                        return Err(e2);
                                    }
                                    last_err = e2;
                                }
                            }
                        }
                    }
                }
            }
        }
    } else if !cookie_expired {
        if let Some((_, res2)) = try_cookies_with(&job, Some(YT_COOKIE_CLIENTS)).await {
            match res2 {
                Ok(v) => return Ok(v),
                Err(e2) => {
                    if !retryable_yt_error(&e2.to_string()) {
                        return Err(e2);
                    }
                    last_err = e2;
                }
            }
        }
    }

    let browser = YT_BROWSER.read().clone();
    if !browser.is_empty() {
        let b = browser.clone();
        tokio::task::spawn_blocking(move || crate::import::ensure_browser_access(&b)).await??;
        return job(vec!["--cookies-from-browser".into(), browser.clone()])
            .await
            .map_err(|e3| {
                let m = e3.to_string();
                if bot_check(&m) { anyhow!("YouTube 仍然要求验证。请在 {browser} 里打开 youtube.com 确认已登录后再试") }
                else if browser_locked(&m) { anyhow!("YouTube 要求验证「不是机器人」。{browser} 把登录信息加密了，SubCast 读不到，请在 SubCast 里登录 YouTube") }
                else { e3 }
            });
    }

    if cookie_expired {
        return Err(anyhow!(YT_SIGN_IN_AGAIN));
    }
    if bot_check(&last_err.to_string()) {
        return Err(anyhow!("YouTube 要求验证「不是机器人」。请在 SubCast 里登录 YouTube，或在设置中选一个已登录 YouTube 的浏览器再试"));
    }
    Err(last_err)
}

/// Runs `with_bot_fallback`, upgrades `yt-dlp` if a newer build is available, and finally installs
/// the Rust BgUtil PO-Token provider once before retrying the fallback chain.
pub async fn with_bot_and_pot_fallback<T, F, Fut>(
    data: &Path,
    ytdlp: &Path,
    cancel: &AtomicBool,
    on_pot_prepare: impl Fn(),
    job: F,
) -> Result<T>
where
    F: Fn(PathBuf, Vec<String>) -> Fut,
    Fut: std::future::Future<Output = Result<T>>,
{
    remember_data_dir(data);
    let mut cur_bin = ytdlp.to_path_buf();
    let gen_before = YTDLP_GENERATION.load(Ordering::Acquire);
    let first_err = match with_bot_fallback(|extra| job(cur_bin.clone(), extra)).await {
        Ok(v) => return Ok(v),
        Err(e) => e,
    };
    if !retryable_yt_error(&first_err.to_string()) {
        return Err(first_err);
    }

    // Try upgrading yt-dlp first (cheaper and fixes most format/EJS breakage) before installing bgutil-pot.
    let mut last_err = first_err;
    let updated = update_ytdlp(data, true).await.unwrap_or(false);
    if updated || YTDLP_GENERATION.load(Ordering::Acquire) != gen_before {
        let managed = data.join("bin").join(exe("yt-dlp"));
        if managed.is_file() {
            cur_bin = managed;
        }
        match with_bot_fallback(|extra| job(cur_bin.clone(), extra)).await {
            Ok(v) => return Ok(v),
            Err(e) => {
                if !retryable_yt_error(&e.to_string()) {
                    return Err(e);
                }
                last_err = e;
            }
        }
    }

    if !crate::yt_tools::pot_provider_ready(data) {
        on_pot_prepare();
        match crate::yt_tools::ensure_pot_provider(data, cancel, |_, _| {}).await {
            Ok(_) => return with_bot_fallback(|extra| job(cur_bin.clone(), extra)).await,
            Err(_) => return Err(last_err),
        }
    }
    Err(last_err)
}

/// Asks a yt-dlp once (off the async workers) which options it knows, so the first real job doesn't pay an
/// extra cold start of the program inside a command. Call before `ytdlp_command` on an async path.
pub async fn warm_ytdlp(ytdlp: &Path) {
    let p = ytdlp.to_path_buf();
    let _ = tokio::task::spawn_blocking(move || knows_js_runtimes(&p)).await;
}

fn knows_js_runtimes(ytdlp: &Path) -> bool {
    let (len, mtime_ns) = file_fingerprint(ytdlp).unwrap_or((0, 0));
    let key = (ytdlp.to_path_buf(), len, mtime_ns);
    if let Some(v) = JS_RUNTIMES_CACHE.lock().get(&key) {
        return *v;
    }
    let mut c = std::process::Command::new(ytdlp);
    c.arg("--help");
    #[cfg(windows)]
    { use std::os::windows::process::CommandExt; c.creation_flags(0x08000000); }
    let ok = c.output().map(|o| String::from_utf8_lossy(&o.stdout).contains("--js-runtimes")).unwrap_or(false);
    let mut cache = JS_RUNTIMES_CACHE.lock();
    cache.retain(|(p, _, _), _| p != ytdlp);
    cache.insert(key, ok);
    ok
}

/// The sign-in made in SubCast no longer satisfies YouTube (signed out elsewhere, or expired).
pub const YT_SIGN_IN_AGAIN: &str = "YouTube 要求验证「不是机器人」。在 SubCast 里登录的 YouTube 已失效，请重新登录"; // i18n-ignore (the interface shows its own text)

/// yt-dlp could not read the browser's cookies because the browser encrypts them for itself (Chrome 127+ on
/// Windows, yt-dlp issue 10927), or the browser holds its cookie file open.
pub(crate) fn browser_locked(msg: &str) -> bool {
    let m = msg.to_lowercase();
    m.contains("dpapi")
        || m.contains("failed to decrypt")
        || m.contains("app-bound")
        || m.contains("v20")
        || m.contains("cookie database")
        || (m.contains("could not copy") && (m.contains("cookie") || m.contains("chrome") || m.contains("edge")))
}

fn bot_check(msg: &str) -> bool { let m = msg.to_lowercase(); m.contains("confirm you") && m.contains("bot") || m.contains("sign in to confirm") }

#[derive(Default)]
struct StderrPicker {
    last_error: Option<String>,
    last_line: String,
}

impl StderrPicker {
    fn push(&mut self, line: &str) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return;
        }
        if trimmed.starts_with("ERROR:") {
            self.last_error = Some(trimmed.to_string());
        }
        self.last_line = trimmed.to_string();
    }

    fn finish(self) -> String {
        self.last_error.unwrap_or(self.last_line)
    }
}

/// Picks the most useful error line from buffered yt-dlp stderr bytes, tolerating non-UTF-8 locales (e.g. GBK on Windows).
pub fn pick_ytdlp_error(stderr: &[u8]) -> String {
    let mut picker = StderrPicker::default();
    for line in String::from_utf8_lossy(stderr).lines() {
        picker.push(line);
    }
    picker.finish()
}

/// Reads yt-dlp stderr line-by-line as raw bytes so non-UTF-8 characters never abort reading and drop later `ERROR:` lines.
async fn read_ytdlp_stderr_from<R: tokio::io::AsyncRead + Unpin>(stream: R) -> String {
    let mut picker = StderrPicker::default();
    let mut reader = BufReader::new(stream);
    let mut buf = Vec::new();
    while matches!(reader.read_until(b'\n', &mut buf).await, Ok(n) if n > 0) {
        picker.push(&String::from_utf8_lossy(&buf));
        buf.clear();
    }
    picker.finish()
}

/// Reads yt-dlp `--newline` stdout line-by-line as raw bytes so non-UTF-8 paths/titles never stop progress updates.
async fn read_ytdlp_progress_from<R: tokio::io::AsyncRead + Unpin>(
    stream: R,
    tx: tokio::sync::mpsc::UnboundedSender<f64>,
    live_flag: Option<Arc<AtomicBool>>,
) {
    let mut reader = BufReader::new(stream);
    let mut buf = Vec::new();
    while matches!(reader.read_until(b'\n', &mut buf).await, Ok(n) if n > 0) {
        let line = String::from_utf8_lossy(&buf);
        if let Some(flag) = &live_flag {
            if line.contains("does not pass filter (!is_live)") {
                flag.store(true, Ordering::Relaxed);
            }
        }
        if let Some(v) = parse_ytdlp_progress(&line) {
            let _ = tx.send(v);
        }
        buf.clear();
    }
}

/// Spawns a background task to read yt-dlp stderr while keeping the most relevant error line.
pub fn spawn_ytdlp_stderr_tail(stderr: Option<tokio::process::ChildStderr>) -> tokio::task::JoinHandle<String> {
    tokio::spawn(async move {
        match stderr {
            Some(s) => read_ytdlp_stderr_from(s).await,
            None => String::new(),
        }
    })
}

fn parse_ytdlp_progress(line: &str) -> Option<f64> {
    if line.contains("[download]") {
        if let Some(pct_pos) = line.find('%') {
            let prefix = line[..pct_pos].trim_end();
            let num_start = prefix.rfind(|c: char| !c.is_ascii_digit() && c != '.').map(|i| i + 1).unwrap_or(0);
            if let Ok(v) = prefix[num_start..].parse::<f64>() {
                return Some((v / 100.0).clamp(0.0, 1.0));
            }
        }
    }
    if let Some(frag_idx) = line.find("(frag ") {
        let rest = &line[frag_idx + 6..];
        let end = rest.find(')')?;
        let (cur_s, total_s) = rest[..end].split_once('/')?;
        let cur: f64 = cur_s.trim().parse().ok()?;
        let total: f64 = total_s.trim().parse().ok()?;
        if total > 0.0 {
            return Some((cur / total).clamp(0.0, 0.99));
        }
    }
    None
}

fn extract_ytdlp_reason(line: &str) -> &str {
    let s = line.trim();
    let s = s.strip_prefix("ERROR:").unwrap_or(s).trim();
    if let Some(rest) = s.strip_prefix("[youtube]") {
        let rest = rest.trim();
        if let Some((_, msg)) = rest.split_once(": ") {
            return msg.trim();
        }
    }
    s
}

fn map_ytdlp_audio_error(last: &str, live_skipped: bool) -> anyhow::Error {
    let lower = last.to_lowercase();
    if lower.contains("live event will begin") || lower.contains("premieres in") {
        let detail = extract_ytdlp_reason(last);
        if detail.is_empty() {
            return anyhow!("这场直播或首映尚未开始，播完后再回来生成字幕");
        }
        return anyhow!("这场直播或首映尚未开始（{}），播完后再回来生成字幕", detail);
    }
    if lower.contains("live stream recording is not available") {
        return anyhow!("这场直播的回放暂不可用");
    }
    if live_skipped {
        return anyhow!("这个视频正在直播或首映中，暂时无法下载完整音频；若有 CC 字幕可先点「重新获取官方字幕」，或等播完后再转写");
    }
    anyhow!("下载 YouTube 音频失败：{}", last.chars().take(200).collect::<String>())
}

/// Downloads a video's audio (with client waterfall, cookies, yt-dlp upgrade, and PO-token fallback).
pub async fn youtube_audio(
    ytdlp: &Path,
    ffmpeg: Option<&Path>,
    video_id: &str,
    dir: &Path,
    cancel: Arc<AtomicBool>,
    progress: impl Fn(f64) + Send + Sync + Clone + 'static,
) -> Result<PathBuf> {
    let ff = ffmpeg.map(Path::to_path_buf);
    if let Some(d) = resolve_data_dir(ytdlp) {
        let cancel_no = AtomicBool::new(false);
        return with_bot_and_pot_fallback(&d, ytdlp, &cancel_no, || {}, move |bin, extra| {
            let (c, p, ff2) = (cancel.clone(), progress.clone(), ff.clone());
            async move { youtube_audio_with(&bin, ff2.as_deref(), video_id, dir, c, &extra, p).await }
        })
        .await;
    }
    with_bot_fallback(move |extra| {
        let (c, p, ff2) = (cancel.clone(), progress.clone(), ff.clone());
        async move { youtube_audio_with(ytdlp, ff2.as_deref(), video_id, dir, c, &extra, p).await }
    })
    .await
}

/// Downloads a video's audio, reporting when the Rust BgUtil PO-token component is being prepared.
pub async fn youtube_audio_with_pot(
    data: &Path,
    ytdlp: &Path,
    ffmpeg: Option<&Path>,
    video_id: &str,
    dir: &Path,
    cancel: Arc<AtomicBool>,
    on_pot_prepare: impl Fn() + Send + Sync,
    progress: impl Fn(f64) + Send + Sync + Clone + 'static,
) -> Result<PathBuf> {
    remember_data_dir(data);
    let ff = ffmpeg.map(Path::to_path_buf);
    let cancel_pot = cancel.clone();
    with_bot_and_pot_fallback(data, ytdlp, &cancel_pot, on_pot_prepare, move |bin, extra| {
        let (c, p, ff2) = (cancel.clone(), progress.clone(), ff.clone());
        async move { youtube_audio_with(&bin, ff2.as_deref(), video_id, dir, c, &extra, p).await }
    })
    .await
}

async fn youtube_audio_with(
    ytdlp: &Path,
    ffmpeg: Option<&Path>,
    video_id: &str,
    dir: &Path,
    cancel: Arc<AtomicBool>,
    extra: &[String],
    progress: impl Fn(f64),
) -> Result<PathBuf> {
    tokio::fs::create_dir_all(dir).await?;
    // Clean any partial/leftover output from an earlier retry before spawning yt-dlp.
    if let Ok(mut rd) = tokio::fs::read_dir(dir).await {
        while let Ok(Some(e)) = rd.next_entry().await {
            if e.file_name().to_string_lossy().starts_with(video_id) {
                let _ = tokio::fs::remove_file(e.path()).await;
            }
        }
    }
    let template = dir.join(format!("{video_id}.%(ext)s"));
    warm_ytdlp(ytdlp).await;
    let mut cmd = ytdlp_command(ytdlp);
    // Prefer direct m4a/mp4a (decodes without ffmpeg), then mp4/HLS audio-only (234/233),
    // any audio-only stream (e.g. opus/webm; transcoded via ffmpeg in decodable_audio),
    // low-bandwidth muxed streams (18/91/92/93/worst), and finally any playable stream as last resort.
    cmd.args([
        "-f",
        "bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]/bestaudio[ext=mp4]/234/233/bestaudio/18/91/92/93/worst[acodec!=none]/best",
        "--match-filter",
        "!is_live & !is_upcoming",
        "-N",
        "8",
        "--no-playlist",
        "--no-part",
        "--newline",
    ]);
    if let Some(ff) = ffmpeg {
        cmd.arg("--ffmpeg-location").arg(ff);
    }
    cmd.args(extra).arg("-o").arg(&template);
    cmd.arg(format!("https://www.youtube.com/watch?v={video_id}")).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().context("无法启动 yt-dlp")?;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<f64>();
    let live_skipped = Arc::new(AtomicBool::new(false));
    let live_flag = live_skipped.clone();
    let reader = tokio::spawn(async move {
        if let Some(s) = stdout {
            read_ytdlp_progress_from(s, tx, Some(live_flag)).await;
        }
    });
    let tail = spawn_ytdlp_stderr_tail(stderr);
    loop {
        while let Ok(p) = rx.try_recv() { progress(p); }
        if cancel.load(Ordering::Relaxed) { let _ = child.kill().await; return Err(anyhow!("已取消")); }
        if let Some(status) = child.try_wait()? {
            let _ = reader.await;
            while let Ok(p) = rx.try_recv() { progress(p); }
            let last = tail.await.unwrap_or_default();
            let skipped = live_skipped.load(Ordering::Relaxed);
            if skipped || !status.success() {
                return Err(map_ytdlp_audio_error(&last, skipped));
            }
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    let mut entries = tokio::fs::read_dir(dir).await?;
    while let Some(e) = entries.next_entry().await? {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with(video_id) && !name.ends_with(".part") && !name.ends_with(".ytdl") { return Ok(e.path()); }
    }
    Err(anyhow!("没有找到下载的音频"))
}

/// Downloads a video to keep (H.264 with the original AAC sound, one mp4) so a saved video episode plays
/// from disk. Without FFmpeg to join the two streams, format 18 (360p, already one file) is the fallback.
/// `progress` gets 0–1 from yt-dlp's own percentages (picture first, then sound).
pub async fn youtube_video(ytdlp: &Path, ffmpeg: Option<&Path>, video_id: &str, dir: &Path, cancel: Arc<AtomicBool>, progress: impl Fn(f64) + Send + Sync + Clone + 'static) -> Result<PathBuf> {
    youtube_video_max(ytdlp, ffmpeg, video_id, 720, dir, cancel, progress).await
}

/// Downloads a video capped at `max_h` vertical pixels (clamped 360–2160) so offline cache honors user quality.
pub async fn youtube_video_max(ytdlp: &Path, ffmpeg: Option<&Path>, video_id: &str, max_h: u32, dir: &Path, cancel: Arc<AtomicBool>, progress: impl Fn(f64) + Send + Sync + Clone + 'static) -> Result<PathBuf> {
    let max_h = max_h.clamp(360, 2160);
    if let Some(data_dir) = resolve_data_dir(ytdlp) {
        let cancel_pot = cancel.clone();
        return with_bot_and_pot_fallback(&data_dir, ytdlp, &cancel_pot, || {}, move |bin, extra| {
            let (c, p) = (cancel.clone(), progress.clone());
            async move { youtube_video_with(&bin, ffmpeg, video_id, max_h, dir, c, &extra, p).await }
        })
        .await;
    }
    with_bot_fallback(|extra| {
        let (c, p) = (cancel.clone(), progress.clone());
        async move { youtube_video_with(ytdlp, ffmpeg, video_id, max_h, dir, c, &extra, p).await }
    }).await
}

async fn youtube_video_with(ytdlp: &Path, ffmpeg: Option<&Path>, video_id: &str, max_h: u32, dir: &Path, cancel: Arc<AtomicBool>, extra: &[String], progress: impl Fn(f64)) -> Result<PathBuf> {
    tokio::fs::create_dir_all(dir).await?;
    let template = dir.join(format!("{video_id}.%(ext)s"));
    warm_ytdlp(ytdlp).await;
    let mut cmd = ytdlp_command(ytdlp);
    match ffmpeg {
        // yt-dlp's format sort puts the original-language audio first, so an AI dub isn't what gets saved.
        Some(ff) => {
            let fmt = format!(
                "bestvideo[height<={max_h}][vcodec^=avc1]+bestaudio[ext=m4a]/bestvideo[height<={max_h}][vcodec^=avc1]+bestaudio/best[height<={max_h}][ext=mp4]/18/best"
            );
            cmd.args(["-f", &fmt, "--merge-output-format", "mp4", "--postprocessor-args", "ffmpeg:-movflags +faststart", "--ffmpeg-location"]).arg(ff);
        }
        None => { cmd.args(["-f", "18/best[ext=mp4]/best"]); }
    }
    cmd.args(["--no-playlist", "--no-part", "--newline"]).args(extra).arg("-o").arg(&template);
    cmd.arg(format!("https://www.youtube.com/watch?v={video_id}")).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().context("无法启动 yt-dlp")?;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<f64>();
    let reader = tokio::spawn(async move {
        if let Some(s) = stdout {
            read_ytdlp_progress_from(s, tx, None).await;
        }
    });
    let tail = spawn_ytdlp_stderr_tail(stderr);
    // Picture then sound, each 0–100%: the picture is most of the bytes.
    let (mut part, mut last) = (0usize, 0.0f64);
    loop {
        while let Ok(v) = rx.try_recv() {
            if v + 0.2 < last { part += 1; }
            last = v;
            progress(if part == 0 { v * 0.9 } else { 0.9 + v * 0.1 }.min(0.99));
        }
        if cancel.load(Ordering::Relaxed) { let _ = child.kill().await; return Err(anyhow!("已取消")); }
        if let Some(status) = child.try_wait()? {
            let _ = reader.await;
            let last = tail.await.unwrap_or_default();
            if !status.success() { return Err(anyhow!("下载 YouTube 视频失败：{}", last.chars().take(200).collect::<String>())); }
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    let mut entries = tokio::fs::read_dir(dir).await?;
    while let Some(e) = entries.next_entry().await? {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with(video_id) && name.ends_with(".mp4") { return Ok(e.path()); }
    }
    Err(anyhow!("没有找到下载的视频"))
}

async fn resolve_stream_with_pot(ytdlp: &Path, video_id: &str) -> Result<ResolvedStreams> {
    if let Some(data_dir) = resolve_data_dir(ytdlp) {
        let cancel = AtomicBool::new(false);
        with_bot_and_pot_fallback(&data_dir, ytdlp, &cancel, || {}, |bin, extra| async move {
            stream_once(&bin, video_id, &extra).await
        })
        .await
    } else {
        with_bot_fallback(|extra| async move { stream_once(ytdlp, video_id, &extra).await }).await
    }
}

/// A playable address for videos whose owners block the embedded player: YouTube's HLS master playlist
/// (adaptive quality, plays natively in WebKit) or, failing that, a single file with both audio and video.
/// A stream the app's own <video> can play. `hls`: the WebView plays HLS natively (WebKit on macOS). Elsewhere
/// (WebView2, most WebKitGTK) only a progressive MP4 works: YouTube's HLS manifests send no CORS header, so
/// hls.js can't load them.
pub async fn youtube_stream_url(ytdlp: &Path, video_id: &str, hls: bool, fresh: bool) -> Result<String> {
    // An address is reused until 20 minutes before YouTube's own expiry (about 6 hours), across restarts.
    let key = format!("{video_id}|{hls}");
    if fresh {
        streams::forget(&key);
    } else if let Some(url) = streams::get(&key) {
        return Ok(url);
    }
    let resolved = resolve_stream_with_pot(ytdlp, video_id).await?;
    if let Some(ref u) = resolved.mp4 { streams::put(&format!("{video_id}|false"), u); }
    if let Some(ref u) = resolved.audio { streams::put(&format!("{video_id}|audio"), u); }
    let verified_hls = if hls {
        match resolved.hls {
            Some(ref u) if crate::youtube::hls_manifest_playable(u, &[]).await => {
                streams::put(&format!("{video_id}|true"), u);
                Some(u.clone())
            }
            Some(_) => {
                streams::forget(&format!("{video_id}|true"));
                None
            }
            None => None,
        }
    } else {
        None
    };
    let picked = if hls { verified_hls.or(resolved.mp4) } else { resolved.mp4 };
    picked.ok_or_else(|| anyhow!("这个视频没有可直接播放的格式"))
}

/// An audio-only m4a (AAC) URL from yt-dlp, preferring original-language audio over AI dubs and falling back
/// to progressive MP4 if no playable m4a is present.
pub async fn youtube_audio_url(ytdlp: &Path, video_id: &str, fresh: bool) -> Result<String> {
    let key = format!("{video_id}|audio");
    if !fresh { if let Some(url) = streams::get(&key) { return Ok(url); } }
    let resolved = resolve_stream_with_pot(ytdlp, video_id).await?;
    if let Some(ref u) = resolved.hls { streams::put(&format!("{video_id}|true"), u); }
    if let Some(ref u) = resolved.mp4 { streams::put(&format!("{video_id}|false"), u); }
    let chosen = match (resolved.audio, resolved.mp4) {
        (Some(a), Some(m)) => {
            if crate::youtube::audio_url_playable(&a, &[]).await { Some(a) } else { Some(m) }
        }
        (Some(a), None) => Some(a),
        (None, Some(m)) => Some(m),
        (None, None) => None,
    }
    .ok_or_else(|| anyhow!("这个视频没有可直接播放的格式"))?;
    streams::put(&key, &chosen);
    Ok(chosen)
}

/// Each video's length (seconds) as yt-dlp last reported it, for episodes whose feed gave none.
static DURATIONS: once_cell::sync::Lazy<parking_lot::Mutex<std::collections::HashMap<String, f64>>> = once_cell::sync::Lazy::new(Default::default);
pub fn video_duration(video_id: &str) -> Option<f64> { DURATIONS.lock().get(video_id).copied() }

/// Resolved video addresses, kept in memory and in `streams.json` next to the app's data.
pub mod streams {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use parking_lot::Mutex;
    use std::time::{SystemTime, UNIX_EPOCH};

    static FILE: once_cell::sync::OnceCell<PathBuf> = once_cell::sync::OnceCell::new();
    static MAP: once_cell::sync::Lazy<Mutex<HashMap<String, (String, u64)>>> = once_cell::sync::Lazy::new(|| {
        let saved = FILE.get().and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Mutex::new(saved)
    });
    const MARGIN: u64 = 20 * 60;
    const DEFAULT_LIFE: u64 = 4 * 3600;

    fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) }

    /// Where to persist; call once before the first lookup.
    pub fn init(data: &std::path::Path) {
        super::remember_data_dir(data);
        let _ = FILE.set(data.join("streams.json"));
    }

    /// YouTube's expiry time in a stream address: `expire=1700000000` in the query or `/expire/1700000000/` in an HLS path.
    pub fn expiry(url: &str) -> Option<u64> {
        let tail = url.split_once("expire=").or_else(|| url.split_once("/expire/"))?.1;
        let digits: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse().ok()
    }

    pub fn get(key: &str) -> Option<String> {
        let map = MAP.lock();
        map.get(key).filter(|(_, until)| *until > now()).map(|(u, _)| u.clone())
    }

    pub fn forget(key: &str) {
        let mut map = MAP.lock();
        if map.remove(key).is_some() {
            if let (Some(f), Ok(b)) = (FILE.get(), serde_json::to_vec(&*map)) { let _ = std::fs::write(f, b); }
        }
    }

    pub fn clear() {
        let mut map = MAP.lock();
        if !map.is_empty() {
            map.clear();
            if let (Some(f), Ok(b)) = (FILE.get(), serde_json::to_vec(&*map)) { let _ = std::fs::write(f, b); }
        }
    }

    pub fn put(key: &str, url: &str) {
        let t = now();
        let until = expiry(url).map(|e| e.saturating_sub(MARGIN)).unwrap_or(t + DEFAULT_LIFE);
        let mut map = MAP.lock();
        map.retain(|_, (_, u)| *u > t);
        if until > t { map.insert(key.to_string(), (url.to_string(), until)); }
        if let (Some(f), Ok(b)) = (FILE.get(), serde_json::to_vec(&*map)) { let _ = std::fs::write(f, b); }
    }

    #[cfg(test)]
    mod tests {
        use super::expiry;
        #[test]
        fn reads_expiry() {
            assert_eq!(expiry("https://rr1.googlevideo.com/videoplayback?expire=1700000000&ei=x"), Some(1700000000));
            assert_eq!(expiry("https://manifest.googlevideo.com/api/manifest/hls_variant/expire/1700001234/ei/abc/file/index.m3u8"), Some(1700001234));
            assert_eq!(expiry("https://example.com/a.mp4"), None);
        }
    }
}

/// How much a format's sound is the video's own: yt-dlp gives the original-language track a higher
/// `language_preference` than YouTube's AI dubs (same bitrate, other language), so this goes first in any choice.
pub fn audio_rank(f: &serde_json::Value) -> i64 {
    let note = f["format_note"].as_str().unwrap_or("").to_lowercase();
    f["language_preference"].as_i64().unwrap_or(0) + if note.contains("original") { 100 } else { 0 } - if note.contains("dubbed") { 100 } else { 0 }
}

fn pick_streams(formats: &[serde_json::Value]) -> (Option<String>, Option<String>) {
    let hls = formats
        .iter()
        .filter(|f| f["protocol"].as_str().is_some_and(|p| p.starts_with("m3u8")))
        .find_map(|f| f["manifest_url"].as_str().map(str::to_string));
    // Progressive files with both audio and video (format 18, 360p, is the one nearly every video has).
    let mp4 = formats
        .iter()
        .rev()
        .filter(|f| {
            f["vcodec"].as_str().is_some_and(|v| v != "none")
                && f["acodec"].as_str().is_some_and(|a| a != "none")
                && f["protocol"].as_str() == Some("https")
        })
        .max_by_key(|f| (audio_rank(f), f["ext"].as_str() == Some("mp4"), f["height"].as_i64().unwrap_or(0)))
        .and_then(|f| f["url"].as_str().map(str::to_string));
    (hls, mp4)
}

struct ResolvedStreams {
    hls: Option<String>,
    mp4: Option<String>,
    audio: Option<String>,
}

fn pick_audio_stream(formats: &[serde_json::Value]) -> Option<String> {
    formats
        .iter()
        .filter(|f| {
            f["vcodec"].as_str() == Some("none")
                && f["acodec"].as_str().is_some_and(|a| a != "none" && (a.starts_with("mp4a") || f["ext"].as_str() == Some("m4a")))
                && f["protocol"].as_str() == Some("https")
                && f["url"].as_str().is_some_and(|u| u.starts_with("https://"))
        })
        .max_by_key(|f| {
            let non_drc = !f["format_id"].as_str().is_some_and(|id| id.ends_with("-drc"));
            let abr = (f["abr"].as_f64().unwrap_or(0.0) * 10.0) as i64;
            (audio_rank(f), abr, non_drc)
        })
        .and_then(|f| f["url"].as_str().map(str::to_string))
}

async fn stream_once(ytdlp: &Path, video_id: &str, extra: &[String]) -> Result<ResolvedStreams> {
    warm_ytdlp(ytdlp).await;
    let mut cmd = ytdlp_command(ytdlp);
    cmd.args(["-j", "--no-playlist", "--no-warnings"]).args(extra);
    cmd.arg(format!("https://www.youtube.com/watch?v={video_id}"));
    let out = tokio::time::timeout(std::time::Duration::from_secs(45), cmd.output()).await.map_err(|_| anyhow!("获取视频地址超时"))?.context("无法启动 yt-dlp")?;
    let info: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|_| {
        anyhow!("无法获取视频地址：{}", pick_ytdlp_error(&out.stderr).chars().take(200).collect::<String>())
    })?;
    if let Some(d) = info["duration"].as_f64().filter(|d| *d > 0.0) { DURATIONS.lock().insert(video_id.to_string(), d); }
    let formats = info["formats"].as_array().cloned().unwrap_or_default();
    let (hls, mp4) = pick_streams(&formats);
    let audio = pick_audio_stream(&formats);
    if hls.is_none() && mp4.is_none() && audio.is_none() {
        return Err(anyhow!("这个视频没有可直接播放的格式"));
    }
    Ok(ResolvedStreams { hls, mp4, audio })
}

fn collect_ytdlp_tracks(obj: Option<&serde_json::Map<String, serde_json::Value>>, auto: bool, out: &mut Vec<crate::youtube::Track>) {
    let Some(map) = obj else { return };
    let orig_only = auto && map.keys().any(|k| k.ends_with("-orig"));
    for (lang, list) in map {
        if lang == "live_chat" {
            continue;
        }
        if orig_only && !lang.ends_with("-orig") {
            continue;
        }
        let Some(entries) = list.as_array() else { continue };
        let clean_lang = if auto { lang.strip_suffix("-orig").unwrap_or(lang) } else { lang.as_str() };
        let mut best: Option<(u8, String)> = None;
        for item in entries {
            let Some(url) = item["url"].as_str() else { continue };
            if url.contains("exp=xpe") || (auto && url.contains("tlang=")) {
                continue;
            }
            let rank = match item["ext"].as_str().unwrap_or("") {
                "json3" => 4,
                "vtt" => 3,
                "srv3" => 2,
                "srt" => 1,
                _ => 0,
            };
            if rank == 0 {
                continue;
            }
            if best.as_ref().is_none_or(|(r, _)| rank > *r) {
                best = Some((rank, url.to_string()));
            }
        }
        if let Some((_, url)) = best {
            out.push(crate::youtube::Track {
                base_url: url,
                language: clean_lang.to_string(),
                auto,
            });
        }
    }
}

pub fn parse_ytdlp_video_info(v: &serde_json::Value) -> Result<crate::youtube::VideoInfo> {
    let title = v["title"].as_str().unwrap_or("").trim().to_string();
    if title.is_empty() {
        return Err(anyhow!("YouTube 没有返回视频信息"));
    }
    let author = v["channel"].as_str().or_else(|| v["uploader"].as_str()).unwrap_or("").trim().to_string();
    let duration = v["duration"].as_f64().filter(|d| *d > 0.0);
    let description = v["description"].as_str().unwrap_or("").to_string();
    let channel_id = v["channel_id"]
        .as_str()
        .filter(|id| id.starts_with("UC") && id.len() == 24 && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'))
        .map(str::to_string);
    let author_url = v["channel_url"]
        .as_str()
        .or_else(|| v["uploader_url"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let original_language = v["language"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let mut tracks = Vec::new();
    collect_ytdlp_tracks(v["subtitles"].as_object(), false, &mut tracks);
    collect_ytdlp_tracks(v["automatic_captions"].as_object(), true, &mut tracks);
    Ok(crate::youtube::VideoInfo {
        title,
        author,
        duration,
        description,
        tracks,
        original_language,
        channel_id,
        author_url,
        playability_error: None,
    })
}

async fn youtube_video_info_with(ytdlp: &Path, video_id: &str, extra: &[String]) -> Result<crate::youtube::VideoInfo> {
    warm_ytdlp(ytdlp).await;
    let mut cmd = ytdlp_command(ytdlp);
    cmd.args(["-j", "--no-playlist", "--no-warnings", "--skip-download"]).args(extra);
    cmd.arg(format!("https://www.youtube.com/watch?v={video_id}"));
    let out = tokio::time::timeout(std::time::Duration::from_secs(45), cmd.output())
        .await
        .map_err(|_| anyhow!("获取视频信息超时"))?
        .context("无法启动 yt-dlp")?;
    if !out.status.success() {
        let reason = pick_ytdlp_error(&out.stderr).chars().take(200).collect::<String>();
        let lower = reason.to_lowercase();
        if lower.contains("live event will begin") || lower.contains("premieres in") {
            let detail = extract_ytdlp_reason(&reason);
            return Err(if detail.is_empty() {
                anyhow!("这场直播或首映尚未开始，播完后再回来生成字幕")
            } else {
                anyhow!("这场直播或首映尚未开始（{}），播完后再回来生成字幕", detail)
            });
        }
        if lower.contains("live stream recording is not available") {
            return Err(anyhow!("这场直播的回放暂不可用"));
        }
        return Err(anyhow!("YouTube 无法访问该视频：{reason}"));
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|_| {
        let reason = pick_ytdlp_error(&out.stderr).chars().take(200).collect::<String>();
        anyhow!("YouTube 无法访问该视频：{reason}")
    })?;
    parse_ytdlp_video_info(&v)
}

/// Fetches a video's metadata and official subtitle tracks via yt-dlp (with bot-check + cookie fallbacks),
/// cached briefly in memory so multiple episode calls share one yt-dlp invocation.
pub async fn youtube_video_info(ytdlp: &Path, video_id: &str) -> Result<crate::youtube::VideoInfo> {
    static CACHE: once_cell::sync::Lazy<parking_lot::Mutex<std::collections::HashMap<String, (std::time::Instant, crate::youtube::VideoInfo)>>> = once_cell::sync::Lazy::new(Default::default);
    if let Some((at, info)) = CACHE.lock().get(video_id) {
        if at.elapsed() < std::time::Duration::from_secs(300) {
            return Ok(info.clone());
        }
    }
    let info = if let Some(data) = resolve_data_dir(ytdlp) {
        let cancel = AtomicBool::new(false);
        with_bot_and_pot_fallback(&data, ytdlp, &cancel, || {}, move |bin, extra| async move {
            youtube_video_info_with(&bin, video_id, &extra).await
        })
        .await?
    } else {
        with_bot_fallback(move |extra| async move {
            youtube_video_info_with(ytdlp, video_id, &extra).await
        })
        .await?
    };
    {
        let mut cache = CACHE.lock();
        if cache.len() >= 32 {
            cache.retain(|_, (at, _)| at.elapsed() < std::time::Duration::from_secs(300));
            if cache.len() >= 32 { cache.clear(); }
        }
        cache.insert(video_id.to_string(), (std::time::Instant::now(), info.clone()));
    }
    Ok(info)
}

#[derive(Clone, Debug)]
pub struct FlatVideo {
    pub video_id: String,
    pub title: String,
    pub published: Option<i64>,
    pub duration: Option<f64>,
    pub cover: Option<String>,
}

fn parse_flat_date(v: &serde_json::Value) -> Option<i64> {
    if let Some(ts) = v["timestamp"].as_i64().or_else(|| v["release_timestamp"].as_i64()) {
        return Some(ts);
    }
    let raw = v["upload_date"].as_str()?;
    let date = chrono::NaiveDate::parse_from_str(raw.trim(), "%Y%m%d").ok()?;
    date.and_hms_opt(0, 0, 0).map(|dt| dt.and_utc().timestamp())
}

/// Lists older videos from a YouTube channel or playlist via `yt-dlp --flat-playlist`.
pub async fn youtube_channel_episodes(ytdlp: &Path, url: &str, start: usize, end: usize) -> Result<(Vec<FlatVideo>, bool)> {
    warm_ytdlp(ytdlp).await;
    let mut cmd = ytdlp_command(ytdlp);
    cmd.args(["--flat-playlist", "-J", "--no-warnings", "--playlist-start"])
        .arg(start.max(1).to_string())
        .arg("--playlist-end")
        .arg(end.max(start.max(1)).to_string())
        .arg(url);
    let out = tokio::time::timeout(std::time::Duration::from_secs(45), cmd.output())
        .await
        .map_err(|_| anyhow!("获取历史节目超时"))?
        .context("无法启动 yt-dlp")?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|_| {
        let reason = pick_ytdlp_error(&out.stderr).chars().take(200).collect::<String>();
        anyhow!("无法获取历史节目：{reason}")
    })?;
    let entries = v["entries"].as_array().cloned().unwrap_or_default();
    let want = end.saturating_sub(start.max(1)) + 1;
    let has_more = entries.len() >= want;
    Ok((parse_flat_channel_entries(&entries), has_more))
}

fn parse_flat_channel_entries(entries: &[serde_json::Value]) -> Vec<FlatVideo> {
    let mut out_items = Vec::new();
    for item in entries {
        let Some(id) = item["id"].as_str().map(str::trim).filter(|s| crate::feeds::is_youtube_video_id(s)) else { continue };
        if item["live_status"].as_str() == Some("is_upcoming") { continue; }
        let title = item["title"].as_str().unwrap_or("").trim().to_string();
        if title.is_empty() || title == "[Deleted video]" || title == "[Private video]" { continue; }
        let entry_url = item["url"].as_str().or_else(|| item["webpage_url"].as_str()).unwrap_or("");
        if entry_url.contains("/shorts/") { continue; }
        let cover = item["thumbnails"]
            .as_array()
            .and_then(|arr| arr.last())
            .and_then(|t| t["url"].as_str())
            .or_else(|| item["thumbnail"].as_str())
            .map(str::to_string);
        out_items.push(FlatVideo {
            video_id: id.to_string(),
            title,
            published: parse_flat_date(item),
            duration: item["duration"].as_f64().filter(|d| *d > 0.0),
            cover,
        });
    }
    out_items
}

// ---- CrispASR (runs Qwen3-ASR) ----------------------------------------------------------------------

const CRISPASR_VERSION: &str = "v0.8.54";

fn crispasr_asset() -> Option<&'static str> {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) { Some("crispasr-macos-arm64.tar.gz") }
    else if cfg!(target_os = "macos") { Some("crispasr-macos-x86_64.tar.gz") }
    else if cfg!(windows) { Some("crispasr-windows-x86_64-cpu.zip") }
    else if cfg!(all(target_os = "linux", target_arch = "aarch64")) { Some("crispasr-linux-arm64.tar.gz") }
    else if cfg!(target_os = "linux") { Some("crispasr-linux-x86_64.tar.gz") }
    else { None }
}

pub fn crispasr_supported() -> bool {
    crispasr_asset().is_some()
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.is_dir() { if let Some(f) = find_file(&p, name) { return Some(f); } }
        else if p.file_name().is_some_and(|n| n == name) { return Some(p); }
    }
    None
}

pub fn find_crispasr(data: &Path) -> Option<PathBuf> {
    find_file(&data.join("bin").join(format!("crispasr-{CRISPASR_VERSION}")), &exe("crispasr"))
}

pub async fn install_crispasr(data: &Path, cancel: &AtomicBool, progress: impl FnMut(u64, Option<u64>)) -> Result<PathBuf> {
    let asset = crispasr_asset().ok_or_else(|| anyhow!("这个系统暂不支持 Qwen3-ASR"))?;
    let archive = data.join("bin").join(asset);
    download(&format!("https://github.com/CrispStrobe/CrispASR/releases/download/{CRISPASR_VERSION}/{asset}"), &archive, cancel, progress).await?;
    let dest = data.join("bin").join(format!("crispasr-{CRISPASR_VERSION}"));
    let (a, d) = (archive.clone(), dest.clone());
    tokio::task::spawn_blocking(move || -> Result<()> {
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d)?;
        let file = std::fs::File::open(&a)?;
        if a.extension().is_some_and(|e| e == "zip") {
            zip::ZipArchive::new(file)?.extract(&d)?;
        } else {
            tar::Archive::new(flate2::read::GzDecoder::new(file)).unpack(&d)?;
        }
        Ok(())
    }).await??;
    let _ = std::fs::remove_file(&archive);
    let bin = find_crispasr(data).ok_or_else(|| anyhow!("识别程序安装不完整"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(bin)
}

/// Writes 16 kHz mono samples as a 16-bit PCM WAV file (what CrispASR reads most reliably).
pub fn write_wav(path: &Path, samples: &[f32]) -> Result<()> {
    use std::io::Write;
    let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);
    let data_len = (samples.len() * 2) as u32;
    f.write_all(b"RIFF")?; f.write_all(&(36 + data_len).to_le_bytes())?; f.write_all(b"WAVEfmt ")?;
    f.write_all(&16u32.to_le_bytes())?; f.write_all(&1u16.to_le_bytes())?; f.write_all(&1u16.to_le_bytes())?;
    f.write_all(&16000u32.to_le_bytes())?; f.write_all(&32000u32.to_le_bytes())?; f.write_all(&2u16.to_le_bytes())?; f.write_all(&16u16.to_le_bytes())?;
    f.write_all(b"data")?; f.write_all(&data_len.to_le_bytes())?;
    for s in samples { f.write_all(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes())?; }
    f.flush()?;
    Ok(())
}

/// Windows: the app-local Visual C++ runtime the installer ships (resources/vcrt). CrispASR's release build
/// imports MSVCP140, VCRUNTIME140(_1) and VCOMP140, which PCs without the Redistributable lack.
pub static VCRT_DIR: once_cell::sync::OnceCell<PathBuf> = once_cell::sync::OnceCell::new();

/// Copies the runtime DLLs next to an executable that needs them (the first place Windows looks).
pub fn place_runtime(bin: &Path) {
    let (Some(src), Some(dir)) = (VCRT_DIR.get(), bin.parent()) else { return };
    for entry in std::fs::read_dir(src).into_iter().flatten().flatten() {
        let p = entry.path();
        if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("dll")) {
            let to = dir.join(entry.file_name());
            if !to.exists() { let _ = std::fs::copy(&p, &to); }
        }
    }
}

/// Runs Qwen3-ASR on a 16 kHz WAV. CrispASR transcribes in ~30 s slices; each slice is split into sentences.
/// Background for a recogniser, in each form one reads (built by asr_context.rs; empty when there is none).
#[derive(Default, Clone, Debug)]
pub struct AsrContext {
    /// Whisper-style initial prompt (short; the end matters most).
    pub prompt: String,
    /// Qwen3-ASR `--context`, read whole.
    pub background: String,
    /// Doubao `corpus.context` JSON string.
    pub doubao: String,
    /// Names and terms from the episode's glossary, when one was made.
    pub hotwords: Vec<String>,
    /// Silero VAD for CrispASR (`--vad -vm`): slices start where speech starts, and music or silence between
    /// them is skipped. None: CrispASR's fixed 30 s slices (the energy VAD in vad.rs still picks the chunks).
    pub vad_model: Option<PathBuf>,
    /// Qwen3-ForcedAligner (wordalign.rs): sentences timed by real word times. None: the speech-energy estimate.
    pub aligner: Option<crate::wordalign::Aligner>,
}

// ---- Silero VAD ------------------------------------------------------------------------------------

/// ggml-org's Silero v6.2.0 for whisper.cpp/CrispASR: 885 KB, fetched once, checked against its SHA-256.
const SILERO: (&str, &str, &str) = (
    "ggml-org/whisper-vad",
    "ggml-silero-v6.2.0.bin",
    "2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987",
);

/// The Silero VAD model, downloaded the first time (hf-mirror.com, then huggingface.co). None when it can't be
/// had: transcription then runs without it, as before.
pub async fn ensure_silero(data: &Path) -> Option<PathBuf> {
    use sha2::{Digest, Sha256};
    let (repo, file, sum) = SILERO;
    let dest = models_dir(data).join(file);
    let ok = |p: &Path| std::fs::read(p).ok().is_some_and(|b| hex::encode(Sha256::digest(&b)) == sum);
    if dest.is_file() && ok(&dest) { return Some(dest); }
    let _ = tokio::fs::create_dir_all(models_dir(data)).await;
    let never = AtomicBool::new(false);
    for host in ["hf-mirror.com", "huggingface.co"] {
        let url = format!("https://{host}/{repo}/resolve/main/{file}");
        let got = tokio::time::timeout(std::time::Duration::from_secs(30), download(&url, &dest, &never, |_, _| {})).await;
        if matches!(got, Ok(Ok(()))) && ok(&dest) { return Some(dest); }
        let _ = tokio::fs::remove_file(&dest).await;
    }
    None
}

async fn run_crispasr_one(bin: &Path, model: &Path, wav: &Path, offset: f64, samples: Option<&[f32]>, language: &str, ctx: &AsrContext, cancel: Arc<AtomicBool>, mut on_progress: impl FnMut(f64)) -> Result<Vec<Segment>> {
    // With the aligner, CrispASR also times every word (`-am`, words in the full JSON). Should that run fail,
    // the same slice runs again without it: the aligner never costs a transcription.
    let aligner = ctx.aligner.as_ref().map(|a| a.model.as_path()).filter(|p| p.is_file());
    let v = match aligner {
        Some(am) => match crispasr_json(bin, model, wav, language, ctx, Some(am), &cancel, &mut on_progress).await {
            Ok(v) => v,
            Err(_) if cancel.load(Ordering::Relaxed) => return Err(anyhow!("已取消")),
            Err(e) => {
                eprintln!("[wordalign] Qwen3-ASR with aligner failed, retrying without: {e:#}");
                crispasr_json(bin, model, wav, language, ctx, None, &cancel, &mut on_progress).await?
            }
        },
        None => crispasr_json(bin, model, wav, language, ctx, None, &cancel, &mut on_progress).await?,
    };
    let mut segs = Vec::new();
    for t in v["transcription"].as_array().into_iter().flatten() {
        let start = t["offsets"]["from"].as_f64().unwrap_or(0.0) / 1000.0;
        let end = t["offsets"]["to"].as_f64().unwrap_or(0.0) / 1000.0;
        let text = t["text"].as_str().unwrap_or("").trim();
        if text.is_empty() { continue; }
        let words = crate::wordalign::words_from_item(t, offset);
        if let Some(timed) = crate::wordalign::sentences_from_words(text, &words) {
            segs.extend(timed);
            continue;
        }
        if let Some(pcm) = samples {
            let s_idx = ((start * 16_000.0).floor() as usize).min(pcm.len());
            let e_idx = ((end * 16_000.0).ceil() as usize).min(pcm.len());
            if e_idx > s_idx + 800 {
                segs.extend(crate::vad::align_sentences_to_audio(text, offset + start, offset + end, &pcm[s_idx..e_idx], 16_000));
                continue;
            }
        }
        segs.extend(crate::transcript::split_timed(text, offset + start, offset + end));
    }
    Ok(segs)
}

/// One CrispASR run over a WAV: its JSON output (full JSON, with word times, when `aligner` is given).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn crispasr_json(bin: &Path, model: &Path, wav: &Path, language: &str, ctx: &AsrContext, aligner: Option<&Path>, cancel: &AtomicBool, on_progress: &mut impl FnMut(f64)) -> Result<serde_json::Value> {
    let out = wav.with_extension("");
    if cfg!(windows) { place_runtime(bin); }
    let mut cmd = tokio::process::Command::new(bin);
    cmd.arg("-m").arg(model).arg("-f").arg(wav).args([if aligner.is_some() { "-ojf" } else { "-oj" }, "-np", "-pp"]).arg("-of").arg(&out);
    if let Some(am) = aligner { cmd.arg("-am").arg(am); }
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8);
    cmd.args(["-t", &threads.to_string()]);
    if language == "auto" { cmd.args(["-l", "auto", "--lid-backend", "off"]); } else { cmd.args(["-l", language]); }
    // Qwen3-ASR reads --context (the show notes) and --hotwords; --prompt is whisper-only in CrispASR.
    if !ctx.background.is_empty() { cmd.arg("--context").arg(&ctx.background); }
    let words: Vec<&str> = ctx.hotwords.iter().map(|w| w.trim()).filter(|w| !w.is_empty() && !w.contains(',')).take(60).collect();
    if !words.is_empty() { cmd.arg("--hotwords").arg(words.join(",")); }
    if let Some(vad) = ctx.vad_model.as_ref().filter(|p| p.is_file()) {
        // A short pause shouldn't split a sentence; a long stretch of speech is still cut near 30 s.
        cmd.arg("--vad").arg("-vm").arg(vad).args(["-vsd", "300", "-vmsd", "30", "-vp", "120"]);
    }
    cmd.kill_on_drop(true).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    { cmd.creation_flags(0x08000000); }
    let mut child = cmd.spawn().context("无法启动 Qwen3-ASR 识别程序")?;
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    static RE_PROG: once_cell::sync::Lazy<regex::Regex> = once_cell::sync::Lazy::new(|| regex::Regex::new(r"progress\s*=\s*(\d+)%").unwrap());
    let mut tail: Vec<String> = Vec::new();
    loop {
        // Checked every turn: with output arriving faster than the 300 ms tick, the tick branch would never run.
        if cancel.load(Ordering::Relaxed) { let _ = child.kill().await; return Err(anyhow!("已取消")); }
        tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line? else { break };
                if let Some(c) = RE_PROG.captures(&line) { on_progress(c[1].parse::<f64>().unwrap_or(0.0) / 100.0); }
                else if !line.starts_with("ggml_") { tail.push(line); if tail.len() > 6 { tail.remove(0); } }
            }
            _ = tokio::time::sleep(std::time::Duration::from_millis(300)) => {
                if cancel.load(Ordering::Relaxed) { let _ = child.kill().await; return Err(anyhow!("已取消")); }
            }
        }
    }
    let status = child.wait().await?;
    let json_path = out.with_extension("json");
    if !status.success() || !json_path.is_file() {
        return Err(anyhow!("Qwen3-ASR 识别失败：{}", tail.last().cloned().unwrap_or_default()));
    }
    let v: serde_json::Value = serde_json::from_str(&tokio::fs::read_to_string(&json_path).await?)?;
    let _ = tokio::fs::remove_file(&json_path).await;
    Ok(v)
}

pub async fn run_crispasr(bin: &Path, model: &Path, wav: &Path, language: &str, ctx: &AsrContext, cancel: Arc<AtomicBool>, on_progress: impl FnMut(f64)) -> Result<Vec<Segment>> {
    let wav_clone = wav.to_path_buf();
    let samples = tokio::task::spawn_blocking(move || decode_16k_mono(&wav_clone).ok()).await.ok().flatten();
    run_crispasr_one(bin, model, wav, 0.0, samples.as_deref(), language, ctx, cancel, on_progress).await
}

fn crisp_stream_chunks(samples: &[f32]) -> Vec<(f64, f64, usize, usize)> {
    let total_secs = samples.len() as f64 / 16_000.0;
    let mut chunks: Vec<(f64, f64, usize, usize)> = if total_secs <= 60.0 {
        crate::vad::split_audio_chunks(samples, 16_000, 35.0, 60.0)
    } else if let Some(&(s0, e0, si0, ei0)) = crate::vad::split_audio_chunks(samples, 16_000, 35.0, 50.0).first() {
        let mut all = vec![(s0, e0, si0, ei0)];
        let mut cursor_idx = ei0;
        let mut cursor_sec = e0;
        if samples.len().saturating_sub(cursor_idx) > 180 * 16_000 {
            if let Some(&(s1, e1, si1, ei1)) = crate::vad::split_audio_chunks(&samples[cursor_idx..], 16_000, 120.0, 150.0).first() {
                all.push((cursor_sec + s1, cursor_sec + e1, cursor_idx + si1, cursor_idx + ei1));
                cursor_idx += ei1;
                cursor_sec += e1;
            }
        }
        if cursor_idx < samples.len() {
            for (rs, re, rsi, rei) in crate::vad::split_audio_chunks(&samples[cursor_idx..], 16_000, 300.0, 360.0) {
                all.push((cursor_sec + rs, cursor_sec + re, cursor_idx + rsi, cursor_idx + rei));
            }
        }
        all
    } else {
        vec![]
    };
    if chunks.is_empty() && !samples.is_empty() {
        chunks.push((0.0, total_secs, 0, samples.len()));
    }
    chunks
}

/// Streams Qwen3-ASR over VAD-bounded chunks from in-memory 16k PCM (zero double WAV decode, fast ~4s TTFT).
pub async fn run_crispasr_stream(
    bin: &Path,
    model: &Path,
    samples: &[f32],
    work: &Path,
    language: &str,
    ctx: &AsrContext,
    cancel: Arc<AtomicBool>,
    mut on_progress: impl FnMut(f64),
    mut on_segment: impl FnMut(Segment),
) -> Result<Vec<Segment>> {
    let chunks = crisp_stream_chunks(samples);
    let total_samples = samples.len().max(1) as f64;
    let mut out = Vec::new();
    for (ci, (c_start, _c_end, s_idx, e_idx)) in chunks.into_iter().enumerate() {
        if cancel.load(Ordering::Relaxed) { return Err(anyhow!("已取消")); }
        let chunk_wav = work.join(format!("crisp-chunk-{ci}.wav"));
        let slice = &samples[s_idx..e_idx];
        let wav_path = chunk_wav.clone();
        let slice_vec = slice.to_vec();
        tokio::task::spawn_blocking(move || write_wav(&wav_path, &slice_vec)).await??;
        let base_p = s_idx as f64 / total_samples;
        let span_p = e_idx.saturating_sub(s_idx) as f64 / total_samples;
        let segs = run_crispasr_one(
            bin,
            model,
            &chunk_wav,
            c_start,
            Some(slice),
            language,
            ctx,
            cancel.clone(),
            |p| on_progress(base_p + p * span_p),
        ).await;
        let _ = tokio::fs::remove_file(&chunk_wav).await;
        let segs = segs?;
        for seg in segs {
            on_segment(seg.clone());
            out.push(seg);
        }
    }
    on_progress(1.0);
    Ok(out)
}

// ---- running the worker ---------------------------------------------------------------------------

pub enum WorkerEvent {
    Progress(f64),
    Segment(Segment),
}

pub struct WorkerResult {
    pub language: String,
    pub segments: Vec<Segment>,
}

const DECODE_FLAG: &str = "--decode";

/// Decodes `audio` to 16 kHz mono in a child process (`--asr-worker --decode`), the way whisper runs: a decoder
/// crash or runaway allocation on a bad file ends the child, not SubCast. The child writes a 16-bit WAV under
/// `work`; reading it back here is a plain PCM copy. When the child can't be started (tests, odd installs),
/// it decodes in-process as before.
pub async fn decode_16k_isolated(audio: &Path, work: &Path, cancel: &AtomicBool) -> Result<Vec<f32>> {
    let out = work.join(format!("decoded-{}.wav", uuid::Uuid::new_v4().simple()));
    let spawned = std::env::current_exe().ok().and_then(|me| {
        let mut cmd = tokio::process::Command::new(me);
        cmd.arg("--asr-worker").arg(DECODE_FLAG).arg(audio).arg(&out).kill_on_drop(true)
            .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped());
        #[cfg(windows)]
        { cmd.creation_flags(0x08000000); }
        cmd.spawn().ok()
    });
    let Some(mut child) = spawned else {
        let src = audio.to_path_buf();
        return tokio::task::spawn_blocking(move || decode_16k_mono(&src)).await?;
    };
    let mut err = BufReader::new(child.stderr.take().unwrap()).lines();
    let mut tail = String::new();
    let status = loop {
        if cancel.load(Ordering::Relaxed) { let _ = child.kill().await; let _ = tokio::fs::remove_file(&out).await; return Err(anyhow!("已取消")); }
        tokio::select! {
            line = err.next_line() => { if let Ok(Some(l)) = line { tail = l; } else { break child.wait().await?; } }
            _ = tokio::time::sleep(std::time::Duration::from_millis(300)) => {}
        }
    };
    let res = if status.success() {
        let p = out.clone();
        tokio::task::spawn_blocking(move || read_wav_16k(&p)).await?
    } else {
        Err(anyhow!("音频解码失败：{}", if tail.is_empty() { status.to_string() } else { tail }))
    };
    let _ = tokio::fs::remove_file(&out).await;
    res
}

/// Reads back a WAV written by [`write_wav`] (16 kHz mono 16-bit PCM, 44-byte header).
fn read_wav_16k(path: &Path) -> Result<Vec<f32>> {
    let bytes = std::fs::read(path)?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[36..40] != b"data" { return Err(anyhow!("解码结果格式不对")); }
    Ok(bytes[44..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect())
}

pub async fn run_worker(audio: &Path, model: &Path, language: &str, prompt: &str, cancel: Arc<AtomicBool>, mut on: impl FnMut(WorkerEvent)) -> Result<WorkerResult> {
    let me = std::env::current_exe()?;
    let mut cmd = tokio::process::Command::new(me);
    cmd.arg("--asr-worker").arg(audio).arg(model).arg(language).arg(prompt).kill_on_drop(true)
        .stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    { cmd.creation_flags(0x08000000); }
    let mut child = cmd.spawn()?;
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let stderr = child.stderr.take().unwrap();
    let errtail = tokio::spawn(async move {
        let mut tail = Vec::new();
        let mut l = BufReader::new(stderr).lines();
        while let Ok(Some(x)) = l.next_line().await { tail.push(x); if tail.len() > 8 { tail.remove(0); } }
        tail.join("\n")
    });
    let mut segments = Vec::new();
    let mut final_segments = Vec::new();
    let mut language_out = language.to_string();
    let mut error: Option<String> = None;
    loop {
        // Checked every turn: with output arriving faster than the 300 ms tick, the tick branch would never run.
        if cancel.load(Ordering::Relaxed) { let _ = child.kill().await; return Err(anyhow!("已取消")); }
        tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line? else { break };
                let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
                match v["type"].as_str() {
                    Some("progress") => on(WorkerEvent::Progress(v["p"].as_f64().unwrap_or(0.0))),
                    Some("segment") => {
                        let s = Segment { speaker: None, start: v["start"].as_f64().unwrap_or(0.0), end: v["end"].as_f64().unwrap_or(0.0), text: v["text"].as_str().unwrap_or("").trim().to_string(), words: None };
                        if !s.text.is_empty() { on(WorkerEvent::Segment(s.clone())); segments.push(s); }
                    }
                    Some("final_segment") => {
                        let words: Option<Vec<WordTiming>> = serde_json::from_value(v["words"].clone()).ok().filter(|w: &Vec<WordTiming>| !w.is_empty());
                        let s = Segment { speaker: None, start: v["start"].as_f64().unwrap_or(0.0), end: v["end"].as_f64().unwrap_or(0.0), text: v["text"].as_str().unwrap_or("").trim().to_string(), words };
                        if !s.text.is_empty() { final_segments.push(s); }
                    }
                    Some("language") => language_out = v["language"].as_str().unwrap_or(language).to_string(),
                    Some("error") => error = v["message"].as_str().map(String::from),
                    _ => {}
                }
            }
            _ = tokio::time::sleep(std::time::Duration::from_millis(300)) => {
                if cancel.load(Ordering::Relaxed) { let _ = child.kill().await; return Err(anyhow!("已取消")); }
            }
        }
    }
    let status = child.wait().await?;
    let tail = errtail.await.unwrap_or_default();
    if let Some(e) = error { return Err(anyhow!(e)); }
    if !status.success() { return Err(anyhow!("转写进程异常退出：{}", tail.lines().last().unwrap_or(""))); }
    Ok(WorkerResult { language: language_out, segments: if !final_segments.is_empty() { final_segments } else { segments } })
}

// ---- the worker itself -----------------------------------------------------------------------------

fn emit(v: serde_json::Value) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

/// Returns whether symphonia can probe and decode at least one audio track in `path`.
pub fn can_decode(path: &Path) -> bool {
    use symphonia::core::{codecs::DecoderOptions, formats::FormatOptions, io::MediaSourceStream, meta::MetadataOptions, probe::Hint};
    let Ok(file) = std::fs::File::open(path) else { return false };
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) { hint.with_extension(ext); }
    let Ok(probed) = symphonia::default::get_probe().format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default()) else {
        return false;
    };
    let Some(track) = probed.format.tracks().iter().find(|t| t.codec_params.codec != symphonia::core::codecs::CODEC_TYPE_NULL && t.codec_params.sample_rate.is_some()) else {
        return false;
    };
    if is_he_aac(&track.codec_params) { return false; }
    symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default()).is_ok()
}

/// HE-AAC (SBR, and v2 with PS) as symphonia would see it. Symphonia decodes only the AAC-LC core: the result
/// has half the bandwidth and recognition gets worse, so such files go through ffmpeg instead.
/// Explicit signalling: the AudioSpecificConfig names object type 5 (SBR) or 29 (PS). Implicit signalling
/// (common in low-bitrate podcasts): the core runs at ≤24 kHz. A plain AAC-LC file at ≤24 kHz also goes to
/// ffmpeg, which decodes it the same.
fn is_he_aac(p: &symphonia::core::codecs::CodecParameters) -> bool {
    if p.codec != symphonia::core::codecs::CODEC_TYPE_AAC { return false; }
    let object_type = p.extra_data.as_deref().and_then(|d| d.first()).map(|b| b >> 3);
    matches!(object_type, Some(5 | 29)) || p.sample_rate.is_some_and(|r| r <= 24_000)
}

/// Converts any audio/video container (e.g. HLS MPEG-TS or WebM/Opus) to 16 kHz mono WAV via ffmpeg.
pub async fn transcode_to_wav_16k(ffmpeg: &Path, src: &Path, dest: &Path, cancel: &AtomicBool) -> Result<()> {
    transcode_range_to_wav_16k(ffmpeg, src, dest, 0.0, 0.0, cancel).await
}

/// Converts a slice (or full file when `dur_sec <= 0.05`) of any audio/video container to 16 kHz mono WAV via ffmpeg.
pub async fn transcode_range_to_wav_16k(
    ffmpeg: &Path,
    src: &Path,
    dest: &Path,
    start_sec: f64,
    dur_sec: f64,
    cancel: &AtomicBool,
) -> Result<()> {
    let mut cmd = tokio::process::Command::new(ffmpeg);
    cmd.args(["-y", "-v", "error"]);
    if start_sec > 0.01 {
        cmd.args(["-ss", &format!("{start_sec:.3}")]);
    }
    cmd.arg("-i").arg(src);
    if dur_sec > 0.05 {
        cmd.args(["-t", &format!("{dur_sec:.3}")]);
    }
    cmd.args(["-vn", "-ac", "1", "-ar", "16000", "-f", "wav"]).arg(dest)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    { use std::os::windows::process::CommandExt; cmd.creation_flags(0x08000000); }
    let mut child = cmd.spawn().context("无法启动 ffmpeg")?;
    let stderr = child.stderr.take();
    let tail = tokio::spawn(async move {
        let mut text = String::new();
        if let Some(s) = stderr {
            let mut lines = BufReader::new(s).lines();
            while let Ok(Some(l)) = lines.next_line().await { text = l; }
        }
        text
    });
    loop {
        if cancel.load(Ordering::Relaxed) { let _ = child.kill().await; return Err(anyhow!("已取消")); }
        if let Some(status) = child.try_wait()? {
            let last = tail.await.unwrap_or_default();
            if !status.success() {
                return Err(anyhow!("音频格式转换失败：{}", last.chars().take(200).collect::<String>()));
            }
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

/// Decodes any mp3/m4a/aac/wav/flac/ogg file to 16 kHz mono f32, the input whisper.cpp wants.
pub fn decode_16k_mono(path: &Path) -> Result<Vec<f32>> {
    // Mixed down and resampled packet by packet: only the 16 kHz result is kept.
    let mut resampler: Option<Resampler> = None;
    decode_mono(path, |rate, samples| {
        let r = resampler.get_or_insert_with(|| Resampler::new(rate, 16000));
        for &x in samples { r.push(x); }
    })?;
    Ok(resampler.map(Resampler::finish).unwrap_or_default())
}

/// Decodes an audio file and hands it to `f` packet by packet, mixed down to mono at the file's own sample rate.
pub fn decode_mono(path: &Path, mut f: impl FnMut(u32, &[f32])) -> Result<()> {
    use symphonia::core::{audio::SampleBuffer, codecs::DecoderOptions, errors::Error, formats::FormatOptions, io::MediaSourceStream, meta::MetadataOptions, probe::Hint};
    let file = std::fs::File::open(path)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) { hint.with_extension(ext); }
    let probed = symphonia::default::get_probe().format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default()).map_err(|e| anyhow!("无法识别音频格式：{e}"))?;
    let mut format = probed.format;
    // A saved video carries a picture track too: the sound is the track with a sample rate.
    let track = format.tracks().iter().find(|t| t.codec_params.codec != symphonia::core::codecs::CODEC_TYPE_NULL && t.codec_params.sample_rate.is_some()).ok_or_else(|| anyhow!("没有音轨"))?;
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default()).map_err(|e| anyhow!("不支持的音频编码：{e}"))?;
    let mut buf: Option<SampleBuffer<f32>> = None;
    let mut mono: Vec<f32> = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(Error::ResetRequired) => break,
            Err(e) => return Err(anyhow!("读取音频失败：{e}")),
        };
        if packet.track_id() != track_id { continue; }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(Error::DecodeError(_)) => continue,
            Err(e) => return Err(anyhow!("解码失败：{e}")),
        };
        let spec = *decoded.spec();
        let channels = spec.channels.count().max(1);
        if buf.as_ref().is_none_or(|b| b.capacity() < decoded.capacity() * channels) {
            buf = Some(SampleBuffer::new(decoded.capacity() as u64, spec));
        }
        let b = buf.as_mut().unwrap();
        b.copy_interleaved_ref(decoded);
        mono.clear();
        mono.extend(b.samples().chunks(channels).map(|frame| frame.iter().sum::<f32>() / channels as f32));
        f(spec.rate, &mono);
    }
    Ok(())
}

/// Box-filtered linear resampling of a whole buffer (tests compare `Resampler` against it).
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || input.is_empty() { return input.to_vec(); }
    let mut r = Resampler::new(from, to);
    for &x in input { r.push(x); }
    r.finish()
}

/// `resample` one sample at a time, so a long episode never has to sit in memory at its original rate:
/// only the 16 kHz output is kept (a 3-hour episode at 48 kHz was over 2 GB as intermediate buffers).
pub struct Resampler { ratio: f64, width: usize, hist: std::collections::VecDeque<f32>, acc: f32, count: usize, prev: Option<f32>, next: usize, out: Vec<f32> }

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        let ratio = from as f64 / to as f64;
        let width = ratio.ceil().max(1.0) as usize;
        Self { ratio, width, hist: std::collections::VecDeque::with_capacity(width + 1), acc: 0.0, count: 0, prev: None, next: 0, out: Vec::new() }
    }
    pub fn push(&mut self, x: f32) {
        // Moving average over the last `width` inputs (fewer at the very start).
        let f = if self.width > 1 {
            self.acc += x;
            self.hist.push_back(x);
            if self.hist.len() > self.width { self.acc -= self.hist.pop_front().unwrap_or(0.0); }
            self.acc / self.hist.len() as f32
        } else { x };
        let i = self.count;
        self.count += 1;
        // Every output that falls between the previous filtered sample and this one.
        if let Some(p) = self.prev {
            loop {
                let pos = self.next as f64 * self.ratio;
                let j = pos as usize;
                if j + 1 != i { break; }
                let frac = (pos - j as f64) as f32;
                self.out.push(p + (f - p) * frac);
                self.next += 1;
            }
        }
        self.prev = Some(f);
    }
    pub fn finish(mut self) -> Vec<f32> {
        let n = (self.count as f64 / self.ratio) as usize;
        if let Some(p) = self.prev { while self.next < n { self.out.push(p); self.next += 1; } }
        self.out.truncate(n);
        self.out
    }
}

#[cfg(test)]
mod decode_bench {
    /// SUBCAST_AUDIO: a long audio file. Prints how long decoding takes and how many 16 kHz samples come out.
    #[test]
    #[ignore]
    fn decode_long_file() {
        let path = std::env::var("SUBCAST_AUDIO").unwrap();
        let t = std::time::Instant::now();
        let s = super::decode_16k_mono(std::path::Path::new(&path)).unwrap();
        println!("decoded {} samples ({:.0} min) in {:?}", s.len(), s.len() as f64 / 16000.0 / 60.0, t.elapsed());
    }
}

#[cfg(test)]
mod decode_tests {
    use super::*;
    use symphonia::core::codecs::{CodecParameters, CODEC_TYPE_AAC, CODEC_TYPE_MP3};

    fn aac(rate: u32, asc: Option<&[u8]>) -> CodecParameters {
        let mut p = CodecParameters::new();
        p.for_codec(CODEC_TYPE_AAC).with_sample_rate(rate);
        if let Some(d) = asc { p.with_extra_data(d.to_vec().into_boxed_slice()); }
        p
    }

    #[test]
    fn he_aac_goes_to_ffmpeg() {
        // AudioSpecificConfig: object type in the top 5 bits (2 = LC, 5 = SBR, 29 = PS).
        assert!(!is_he_aac(&aac(44_100, Some(&[2 << 3, 0]))));
        assert!(is_he_aac(&aac(44_100, Some(&[5 << 3, 0]))));
        assert!(is_he_aac(&aac(44_100, Some(&[29 << 3, 0]))));
        // Implicit signalling: ADTS gives only the 22.05/24 kHz core.
        assert!(is_he_aac(&aac(24_000, None)));
        assert!(!is_he_aac(&aac(48_000, None)));
        let mut mp3 = CodecParameters::new();
        mp3.for_codec(CODEC_TYPE_MP3).with_sample_rate(22_050);
        assert!(!is_he_aac(&mp3));
    }

    #[test]
    fn wav_round_trip() {
        let dir = std::env::temp_dir().join(format!("subcast-wav-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.wav");
        let pcm: Vec<f32> = (0..1600).map(|i| ((i as f32) / 40.0).sin() * 0.5).collect();
        write_wav(&p, &pcm).unwrap();
        let back = read_wav_16k(&p).unwrap();
        assert_eq!(back.len(), pcm.len());
        assert!(back.iter().zip(&pcm).all(|(a, b)| (a - b).abs() < 1e-3));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn isolated_decode_reports_a_bad_file() {
        // Under `cargo test` the child is the test binary, which doesn't know `--asr-worker`: it must fail
        // cleanly with an error, never hang or return silence.
        let dir = std::env::temp_dir().join(format!("subcast-dec-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let bad = dir.join("bad.mp3");
        std::fs::write(&bad, b"not audio").unwrap();
        let r = tokio::time::timeout(std::time::Duration::from_secs(60), decode_16k_isolated(&bad, &dir, &AtomicBool::new(false))).await;
        assert!(matches!(r, Ok(Err(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod resample_tests {
    /// The previous all-in-memory version, kept to check the streaming one against.
    fn batch(input: &[f32], from: u32, to: u32) -> Vec<f32> {
        if from == to || input.is_empty() { return input.to_vec(); }
        let ratio = from as f64 / to as f64;
        let width = ratio.ceil().max(1.0) as usize;
        let filtered: Vec<f32> = if width > 1 {
            let mut acc = 0.0f32;
            let mut out = Vec::with_capacity(input.len());
            for i in 0..input.len() { acc += input[i]; if i >= width { acc -= input[i - width]; } out.push(acc / width.min(i + 1) as f32); }
            out
        } else { input.to_vec() };
        let n = (input.len() as f64 / ratio) as usize;
        (0..n).map(|i| {
            let pos = i as f64 * ratio; let j = pos as usize; let frac = (pos - j as f64) as f32;
            let a = filtered[j.min(filtered.len() - 1)]; let b = filtered[(j + 1).min(filtered.len() - 1)];
            a + (b - a) * frac
        }).collect()
    }
    #[test]
    fn streaming_matches_batch() {
        let input: Vec<f32> = (0..100_003).map(|i| ((i as f32) * 0.013).sin() * 0.7 + ((i * 7919 % 1000) as f32 / 1000.0 - 0.5) * 0.2).collect();
        for (from, to) in [(48_000, 16_000), (44_100, 16_000), (22_050, 16_000), (8_000, 16_000), (16_000, 16_000)] {
            let a = batch(&input, from, to);
            let b = super::resample(&input, from, to);
            assert_eq!(a.len(), b.len(), "{from}->{to} length");
            let worst = a.iter().zip(&b).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
            assert!(worst < 1e-4, "{from}->{to} differs by {worst}");
        }
    }
}

fn collect_whisper_words(state: &whisper_rs::WhisperState, seg_idx: std::ffi::c_int, offset: f64) -> Vec<WordTiming> {
    let Ok(n_tok) = state.full_n_tokens(seg_idx) else { return vec![]; };
    let mut words: Vec<WordTiming> = Vec::new();
    for tidx in 0..n_tok {
        let Ok(txt) = state.full_get_token_text_lossy(seg_idx, tidx) else { continue };
        if txt.starts_with("[_") || (txt.starts_with('<') && txt.ends_with('>')) {
            continue;
        }
        let Ok(data) = state.full_get_token_data(seg_idx, tidx) else { continue };
        let s = offset + data.t0.max(0) as f64 / 100.0;
        let e = offset + data.t1.max(data.t0 + 2) as f64 / 100.0;
        let has_leading_space = txt.starts_with(' ');
        let clean = txt.trim();
        if clean.is_empty() { continue; }
        let is_cjk = clean.chars().all(|c| ('\u{4e00}'..='\u{9fff}').contains(&c) || ('\u{3040}'..='\u{30ff}').contains(&c) || ('\u{ac00}'..='\u{d7af}').contains(&c));
        if is_cjk {
            let chars: Vec<char> = clean.chars().collect();
            let span = (e - s).max(0.02);
            for (ci, ch) in chars.iter().enumerate() {
                let cs = s + span * (ci as f64 / chars.len() as f64);
                let ce = s + span * ((ci + 1) as f64 / chars.len() as f64);
                words.push(WordTiming::new(cs, ce.max(cs + 0.02), ch.to_string()));
            }
        } else if has_leading_space || words.is_empty() {
            words.push(WordTiming::new(s, e, clean.to_string()));
        } else if let Some(last) = words.last_mut() {
            last.w.push_str(clean);
            last.e = last.e.max(e);
        }
    }
    words
}

pub fn worker_main(args: &[String]) -> i32 {
    // `--asr-worker --decode <in> <out.wav>`: decode only, so a bad file breaks this child, not the app.
    if let [flag, input, out] = args {
        if flag == DECODE_FLAG {
            return match decode_16k_mono(Path::new(input)).and_then(|pcm| write_wav(Path::new(out), &pcm)) {
                Ok(()) => 0,
                Err(e) => { eprintln!("{e:#}"); 1 }
            };
        }
    }
    let run = || -> Result<()> {
        let [audio, model, language, prompt] = args else { return Err(anyhow!("参数错误")) };
        let samples = decode_16k_mono(Path::new(audio))?;
        emit(serde_json::json!({"type": "progress", "p": 0.02}));
        // Split along natural silence valleys (>4s silent stretches skipped) for better accuracy and zero silent hallucinations.
        let chunks = crate::vad::split_audio_chunks(&samples, 16_000, 120.0, 180.0);
        let chunks = if chunks.is_empty() {
            vec![(0.0, samples.len() as f64 / 16_000.0, 0, samples.len())]
        } else {
            chunks
        };
        use whisper_rs::{DtwMode, DtwModelPreset, FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};
        let mut ctx_params = WhisperContextParameters::default();
        let model_low = Path::new(model).file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
        let preset = if model_low.contains("large-v3-turbo") {
            Some(DtwModelPreset::LargeV3Turbo)
        } else if model_low.contains("large-v3") {
            Some(DtwModelPreset::LargeV3)
        } else if model_low.contains("small.en") {
            Some(DtwModelPreset::SmallEn)
        } else if model_low.contains("small") {
            Some(DtwModelPreset::Small)
        } else if model_low.contains("base.en") {
            Some(DtwModelPreset::BaseEn)
        } else if model_low.contains("base") {
            Some(DtwModelPreset::Base)
        } else if model_low.contains("medium.en") {
            Some(DtwModelPreset::MediumEn)
        } else if model_low.contains("medium") {
            Some(DtwModelPreset::Medium)
        } else {
            None
        };
        if let Some(model_preset) = preset {
            ctx_params.dtw_parameters.mode = DtwMode::ModelPreset { model_preset };
            ctx_params.dtw_parameters.dtw_mem_size = 64 * 1024 * 1024;
        }
        let ctx = WhisperContext::new_with_params(model, ctx_params).map_err(|e| anyhow!("加载模型失败：{e}"))?;
        let mut state = ctx.create_state().map_err(|e| anyhow!("{e}"))?;
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8) as i32;
        let total_chunks = chunks.len().max(1) as f64;
        let mut detected_lang: Option<String> = None;

        for (ci, (chunk_start, _chunk_end, s_idx, e_idx)) in chunks.into_iter().enumerate() {
            let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
            params.set_n_threads(threads);
            let chunk_lang = if language != "auto" {
                Some(language.as_str())
            } else {
                detected_lang.as_deref()
            };
            params.set_language(chunk_lang);
            if !prompt.is_empty() { params.set_initial_prompt(prompt); }
            params.set_print_progress(false);
            params.set_print_realtime(false);
            params.set_print_special(false);
            params.set_print_timestamps(false);
            params.set_suppress_blank(true);
            params.set_token_timestamps(true);
            params.set_temperature_inc(0.2);
            params.set_entropy_thold(2.4);
            params.set_logprob_thold(-1.0);
            // Keeps one stuck hallucination from echoing through the rest of the file.
            params.set_no_context(true);
            let base_p = ci as f64 / total_chunks;
            let span_p = 1.0 / total_chunks;
            params.set_progress_callback_safe(move |p: i32| {
                emit(serde_json::json!({"type": "progress", "p": (base_p + (p as f64 / 100.0) * span_p).max(0.02)}));
            });
            params.set_segment_callback_safe_lossy(move |s: whisper_rs::SegmentCallbackData| {
                emit(serde_json::json!({"type": "segment", "start": chunk_start + s.start_timestamp as f64 / 100.0, "end": chunk_start + s.end_timestamp as f64 / 100.0, "text": s.text}));
            });
            state.full(params, &samples[s_idx..e_idx]).map_err(|e| anyhow!("转写失败：{e}"))?;
            if detected_lang.is_none() {
                if let Ok(id) = state.full_lang_id_from_state() {
                    if let Some(l) = whisper_rs::get_lang_str(id) {
                        detected_lang = Some(l.to_string());
                        emit(serde_json::json!({"type": "language", "language": l}));
                    }
                }
            }
            if let Ok(n_seg) = state.full_n_segments() {
                for si in 0..n_seg {
                    let Ok(text) = state.full_get_segment_text_lossy(si) else { continue };
                    let text = text.trim();
                    if text.is_empty() { continue; }
                    let s0 = chunk_start + state.full_get_segment_t0(si).unwrap_or(0).max(0) as f64 / 100.0;
                    let s1 = chunk_start + state.full_get_segment_t1(si).unwrap_or(0).max(0) as f64 / 100.0;
                    let words = collect_whisper_words(&state, si, chunk_start);
                    emit(serde_json::json!({
                        "type": "final_segment",
                        "start": s0,
                        "end": s1.max(s0 + 0.05),
                        "text": text,
                        "words": words,
                    }));
                }
            }
        }
        emit(serde_json::json!({"type": "progress", "p": 1.0}));
        Ok(())
    };
    match run() {
        Ok(()) => 0,
        Err(e) => { emit(serde_json::json!({"type": "error", "message": e.to_string()})); 1 }
    }
}

#[cfg(test)]
mod scan_tests {
    use super::*;
    #[test]
    fn links_models_found_elsewhere_and_unlinks_without_touching_them() {
        let home = std::env::temp_dir().join(format!("subcast-scan-{}", uuid::Uuid::new_v4()));
        let other = home.join("OtherApp/models");
        std::fs::create_dir_all(&other).unwrap();
        let mut ggml = b"lmgg".to_vec(); ggml.resize(31 * 1_048_576, 0);
        std::fs::write(other.join("ggml-medium.bin"), &ggml).unwrap();
        std::fs::write(other.join("ggml-tiny.bin"), b"lmgg too small").unwrap();
        let mut fake = b"XXXX".to_vec(); fake.resize(31 * 1_048_576, 0);
        std::fs::write(other.join("ggml-small-q5_1.bin"), &fake).unwrap();
        let data = home.join("data");
        std::fs::create_dir_all(models_dir(&data)).unwrap();
        let mut found = Vec::new();
        // The same linking as adopt_found, rooted at the test folder.
        for e in std::fs::read_dir(&other).unwrap().flatten() { found.push(e.path()); }
        for src in found {
            let name = src.file_name().unwrap().to_string_lossy().to_string();
            let Some(engine) = engine_of(&name) else { continue };
            if looks_like_model(&src, engine) {
                let dest = models_dir(&data).join(&name);
                #[cfg(unix)]
                std::os::unix::fs::symlink(&src, &dest).unwrap();
                #[cfg(windows)]
                std::fs::hard_link(&src, &dest).or_else(|_| std::os::windows::fs::symlink_file(&src, &dest)).unwrap();
            }
        }
        let list = list_models(&data);
        let medium = list.iter().find(|m| m.id == "file:ggml-medium.bin").expect("found model listed");
        assert!(medium.installed && medium.from.is_some(), "{:?}", medium.from);
        assert!(!list.iter().any(|m| m.id == "file:ggml-tiny.bin"), "too small is not a model");
        assert!(!list.iter().find(|m| m.id == "small").unwrap().installed, "wrong magic is not adopted");
        let r = resolve(&data, "file:ggml-medium.bin").unwrap();
        assert_eq!(r.engine, "whisper");
        std::fs::remove_file(&r.path).unwrap();
        assert!(other.join("ggml-medium.bin").is_file(), "the original stays");
        assert!(resolve(&data, "file:../x.bin").is_none());
        let _ = std::fs::remove_dir_all(&home);
    }
    /// On this computer: what a real scan finds (prints, doesn't assert).
    #[test]
    #[ignore]
    fn scan_this_computer() {
        let data = std::env::temp_dir().join(format!("subcast-scan-real-{}", uuid::Uuid::new_v4()));
        let t0 = std::time::Instant::now();
        for m in list_models(&data) { println!("{} installed={} {} from={:?}", m.id, m.installed, m.size_mb, m.from); }
        println!("elsewhere: {:?}", elsewhere());
        println!("scan took {:?}", t0.elapsed());
        let _ = std::fs::remove_dir_all(&data);
    }
}


#[cfg(test)]
mod video_file_tests {
    use super::*;
    /// A saved YouTube episode is now an mp4 with H.264 picture and AAC sound: transcription reads the sound.
    #[test]
    fn decodes_the_sound_of_a_video_file() {
        let Some(ff) = ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg", "/usr/bin/ffmpeg"].iter().map(Path::new).find(|p| p.exists()) else { return };
        let dir = std::env::temp_dir().join(format!("subcast-asr-mp4-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("v.mp4");
        let ok = std::process::Command::new(ff).args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=320x180:rate=25:duration=3", "-f", "lavfi", "-i", "sine=frequency=440:duration=3",
            "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac", "-shortest"]).arg(&f).status().unwrap().success();
        assert!(ok);
        let pcm = decode_16k_mono(&f).unwrap();
        assert!((pcm.len() as f64 / 16000.0 - 3.0).abs() < 0.3, "{} samples", pcm.len());
        assert!(pcm.iter().any(|x| x.abs() > 0.05));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod ytdlp_version_tests {
    use super::{newer_version, parse_ytdlp_video_info};
    #[test]
    fn compares_release_dates() {
        assert!(newer_version("2026.11.23", "2026.10.26"));
        assert!(newer_version("2026.11.22.232654", "2026.11.22"));
        assert!(newer_version("2027.01.02", "2026.12.31"));
        assert!(!newer_version("2026.10.26", "2026.11.23"));
        assert!(!newer_version("2026.11.23", "2026.11.23"));
        assert!(!newer_version("", "2026.11.23"));
        assert!(!newer_version("2026.11.23", "nightly"));
    }
    #[test]
    fn parses_ytdlp_metadata_and_subtitles() {
        let v = serde_json::json!({
            "title": "Demo Talk",
            "channel": "Demo Channel",
            "channel_url": "https://www.youtube.com/channel/UCFDMMIHbtRdrVhHlGXVzApA",
            "channel_id": "UCFDMMIHbtRdrVhHlGXVzApA",
            "duration": 612.0,
            "description": "About this talk",
            "language": "en",
            "subtitles": {
                "live_chat": [{"ext": "json", "url": "https://example.com/chat"}],
                "zh-Hans": [
                    {"ext": "vtt", "url": "https://example.com/zh.vtt"},
                    {"ext": "json3", "url": "https://example.com/zh.json3"}
                ]
            },
            "automatic_captions": {
                "en-orig": [
                    {"ext": "json3", "url": "https://example.com/en-orig.json3"}
                ],
                "ja": [
                    {"ext": "json3", "url": "https://example.com/asr?tlang=ja"}
                ],
                "fr": [
                    {"ext": "json3", "url": "https://example.com/asr?exp=xpe"}
                ]
            }
        });
        let info = parse_ytdlp_video_info(&v).unwrap();
        assert_eq!(info.title, "Demo Talk");
        assert_eq!(info.author, "Demo Channel");
        assert_eq!(info.channel_id.as_deref(), Some("UCFDMMIHbtRdrVhHlGXVzApA"));
        assert_eq!(info.author_url.as_deref(), Some("https://www.youtube.com/channel/UCFDMMIHbtRdrVhHlGXVzApA"));
        assert_eq!(info.original_language.as_deref(), Some("en"));
        assert_eq!(info.tracks.len(), 2);
        assert!(info.tracks.iter().any(|t| !t.auto && t.language == "zh-Hans" && t.base_url.ends_with("zh.json3")));
        assert!(info.tracks.iter().any(|t| t.auto && t.language == "en" && t.base_url.ends_with("en-orig.json3")));
    }

    #[test]
    fn picks_both_hls_and_mp4_streams() {
        let formats = vec![
            serde_json::json!({"protocol": "m3u8_native", "manifest_url": "https://manifest.googlevideo.com/hls.m3u8"}),
            serde_json::json!({"protocol": "https", "ext": "mp4", "height": 360, "vcodec": "avc1", "acodec": "mp4a", "format_note": "English original", "url": "https://rr1.googlevideo.com/360.mp4"}),
            serde_json::json!({"protocol": "https", "ext": "mp4", "height": 720, "vcodec": "avc1", "acodec": "mp4a", "format_note": "dubbed", "url": "https://rr1.googlevideo.com/dub.mp4"}),
        ];
        let (hls, mp4) = super::pick_streams(&formats);
        assert_eq!(hls.as_deref(), Some("https://manifest.googlevideo.com/hls.m3u8"));
        assert_eq!(mp4.as_deref(), Some("https://rr1.googlevideo.com/360.mp4"));

        let mp4_only = vec![
            serde_json::json!({"protocol": "https", "ext": "mp4", "height": 360, "vcodec": "avc1", "acodec": "mp4a", "url": "https://rr1.googlevideo.com/only.mp4"}),
        ];
        let (hls2, mp42) = super::pick_streams(&mp4_only);
        assert!(hls2.is_none());
        assert_eq!(mp42.as_deref(), Some("https://rr1.googlevideo.com/only.mp4"));
    }

    #[test]
    fn picks_original_m4a_audio_over_dub_drc_and_webm() {
        let formats = vec![
            serde_json::json!({"format_id": "251", "protocol": "https", "ext": "webm", "vcodec": "none", "acodec": "opus", "abr": 160.0, "format_note": "English original", "url": "https://rr1.googlevideo.com/251.webm"}),
            serde_json::json!({"format_id": "139", "protocol": "https", "ext": "m4a", "vcodec": "none", "acodec": "mp4a.40.5", "abr": 48.8, "format_note": "English original", "url": "https://rr1.googlevideo.com/139.m4a"}),
            serde_json::json!({"format_id": "140-drc", "protocol": "https", "ext": "m4a", "vcodec": "none", "acodec": "mp4a.40.2", "abr": 129.5, "format_note": "English original, DRC", "url": "https://rr1.googlevideo.com/140-drc.m4a"}),
            serde_json::json!({"format_id": "140", "protocol": "https", "ext": "m4a", "vcodec": "none", "acodec": "mp4a.40.2", "abr": 129.5, "format_note": "English original", "url": "https://rr1.googlevideo.com/140.m4a"}),
            serde_json::json!({"format_id": "140-dub", "protocol": "https", "ext": "m4a", "vcodec": "none", "acodec": "mp4a.40.2", "abr": 192.0, "format_note": "Spanish dubbed", "url": "https://rr1.googlevideo.com/140-dub.m4a"}),
        ];
        assert_eq!(super::pick_audio_stream(&formats).as_deref(), Some("https://rr1.googlevideo.com/140.m4a"));
    }

    #[test]
    fn parses_ytdlp_download_and_frag_progress() {
        assert!((super::parse_ytdlp_progress("[download]  42.3% of ~ 120.50MiB at 2.10MiB/s ETA 00:32").unwrap() - 0.423).abs() < 1e-6);
        assert!((super::parse_ytdlp_progress("[download] 100% of 10.00MiB in 00:02").unwrap() - 1.0).abs() < 1e-6);
        assert!((super::parse_ytdlp_progress("[download]   0.0% of ~ 50.00MiB at  100.00KiB/s ETA Unknown (frag 12/120)").unwrap() - 0.0).abs() < 1e-6);
        assert!((super::parse_ytdlp_progress("[download] Downloading fragment 12 (frag 12/120)").unwrap() - 0.1).abs() < 1e-6);
        assert!(super::parse_ytdlp_progress("[info] iiM5A0xa5Gg: Downloading webpage").is_none());
    }

    #[test]
    fn prefers_orig_automatic_captions_over_translated_tracks() {
        let v = serde_json::json!({
            "title": "Orig Captions",
            "automatic_captions": {
                "en-orig": [{"ext": "json3", "url": "https://example.com/en-orig.json3"}],
                "zh-Hans": [{"ext": "json3", "url": "https://example.com/zh-hans.json3"}]
            }
        });
        let info = super::parse_ytdlp_video_info(&v).unwrap();
        assert_eq!(info.tracks.len(), 1);
        assert_eq!(info.tracks[0].language, "en");
    }

    #[test]
    fn picks_gbk_bot_error_after_warning() {
        let mut raw = b"WARNING: [youtube] No title found in player responses\r\nERROR: [youtube] X90Z02hojbc: Sign in to confirm you".to_vec();
        raw.extend_from_slice(&[0xA1, 0xAF]);
        raw.extend_from_slice(b"re not a bot. Use --cookies for authentication.\r\n\r\n");
        let picked = super::pick_ytdlp_error(&raw);
        assert!(picked.starts_with("ERROR: [youtube] X90Z02hojbc:"));
        assert!(super::bot_check(&picked));
    }

    #[test]
    fn prefers_error_even_if_warning_follows() {
        let with_trailing_warn = b"WARNING: first\nERROR: [youtube] bad video\nWARNING: trailing\n\n";
        assert_eq!(super::pick_ytdlp_error(with_trailing_warn), "ERROR: [youtube] bad video");
        let only_warnings = b"WARNING: first\nWARNING: second\n\n";
        assert_eq!(super::pick_ytdlp_error(only_warnings), "WARNING: second");
    }

    #[tokio::test]
    async fn streaming_stderr_and_progress_survive_non_utf8() {
        let mut raw = b"WARNING: [youtube] No title\nERROR: [youtube] X90Z02hojbc: Sign in to confirm you".to_vec();
        raw.extend_from_slice(&[0xA1, 0xAF]);
        raw.extend_from_slice(b"re not a bot.\n");
        let picked = super::read_ytdlp_stderr_from(std::io::Cursor::new(raw)).await;
        assert!(picked.starts_with("ERROR: [youtube] X90Z02hojbc:"));
        assert!(super::bot_check(&picked));

        let mut prog = b"[download] Destination: C:\\Users\\".to_vec();
        prog.extend_from_slice(&[0xD6, 0xD0, 0xCE, 0xC4]);
        prog.extend_from_slice(b"\\video.mp4\r\n[download]  42.5% of 10.00MiB at 2.00MiB/s\r\n[download] 100% of 10.00MiB\r\n");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        super::read_ytdlp_progress_from(std::io::Cursor::new(prog), tx, None).await;
        let mut values = Vec::new();
        while let Ok(v) = rx.try_recv() { values.push(v); }
        assert_eq!(values, vec![0.425, 1.0]);
    }

    #[test]
    fn retryable_errors_and_upcoming_mapping() {
        assert!(super::retryable_yt_error("ERROR: [youtube] abc: Sign in to confirm you're not a bot"));
        assert!(super::retryable_yt_error("YouTube 要求验证「不是机器人」。请在 SubCast 里登录 YouTube"));
        assert!(super::retryable_yt_error("YouTube 要求验证登录（当前代理节点可能受限）"));
        assert!(super::retryable_yt_error("ERROR: [youtube] abc: Requested format is not available"));
        assert!(super::retryable_yt_error("ERROR: [youtube] abc: No video formats found!"));
        assert!(super::retryable_yt_error("ERROR: unable to download video data: HTTP Error 403: Forbidden"));
        assert!(super::retryable_yt_error("WARNING: YouTube is forcing SABR streaming"));
        assert!(super::embed_disabled_error("ERROR: [youtube] abc: Playback on other websites has been disabled by the video owner"));
        assert!(!super::retryable_yt_error("这场直播或首映尚未开始（This live event will begin in 8 hours.），播完后再回来生成字幕"));
        assert!(!super::retryable_yt_error("ERROR: [youtube] Iz9O7p8REx8: This live event will begin in 8 hours."));
        assert!(!super::retryable_yt_error("已取消"));

        let mapped = super::map_ytdlp_audio_error("ERROR: [youtube] Iz9O7p8REx8: This live event will begin in 8 hours.", false).to_string();
        assert!(mapped.contains("尚未开始"));
        assert!(mapped.contains("This live event will begin in 8 hours."));

        let live = super::map_ytdlp_audio_error("", true).to_string();
        assert!(live.contains("正在直播或首映中"));

        let entries = vec![
            serde_json::json!({"id": "Iz9O7p8REx8", "title": "Upcoming Live", "live_status": "is_upcoming"}),
            serde_json::json!({"id": "hO78yPNeKMw", "title": "Normal Video", "live_status": "was_live"}),
        ];
        let parsed = super::parse_flat_channel_entries(&entries);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].video_id, "hO78yPNeKMw");
    }

    #[tokio::test]
    async fn replace_executable_swaps_existing_file_and_clears_tmp() {
        let tmp_dir = std::env::temp_dir().join(format!("subcast-replace-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let dest = tmp_dir.join(super::exe("yt-dlp"));
        let incoming = tmp_dir.join("yt-dlp.incoming.download");
        std::fs::write(&dest, b"old-binary").unwrap();
        std::fs::write(&incoming, b"new-binary").unwrap();

        super::replace_executable(&incoming, &dest).await.unwrap();
        assert!(!incoming.exists());
        assert_eq!(std::fs::read(&dest).unwrap(), b"new-binary");

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn clear_ytdlp_cap_cache_removes_entry() {
        let fake = std::path::PathBuf::from(format!("/nonexistent/subcast-cap-{}", uuid::Uuid::new_v4().simple()));
        super::JS_RUNTIMES_CACHE.lock().insert((fake.clone(), 0, 0), false);
        assert_eq!(super::JS_RUNTIMES_CACHE.lock().get(&(fake.clone(), 0, 0)).copied(), Some(false));
        super::clear_ytdlp_cap_cache(&fake);
        assert!(!super::JS_RUNTIMES_CACHE.lock().contains_key(&(fake, 0, 0)));
    }

    #[test]
    fn ytdlp_command_attaches_explicit_qjs_and_bgutil_cli_paths() {
        let tmp_dir = std::env::temp_dir().join(format!("subcast-cmd-{}", uuid::Uuid::new_v4().simple()));
        let bin_dir = tmp_dir.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();

        let fake_ytdlp = bin_dir.join(super::exe("yt-dlp"));
        let fake_qjs = bin_dir.join(super::exe("qjs"));
        let fake_pot = crate::yt_tools::bgutil_bin_path(&tmp_dir);
        let cli_plugin = crate::yt_tools::bgutil_cli_plugin_file(&tmp_dir);
        std::fs::create_dir_all(cli_plugin.parent().unwrap()).unwrap();
        std::fs::write(&fake_ytdlp, b"stub").unwrap();
        std::fs::write(&fake_qjs, b"stub").unwrap();
        std::fs::write(&fake_pot, b"stub").unwrap();
        std::fs::write(&cli_plugin, b"# cli").unwrap();

        let fp = super::file_fingerprint(&fake_ytdlp).unwrap_or((0, 0));
        super::JS_RUNTIMES_CACHE.lock().insert((fake_ytdlp.clone(), fp.0, fp.1), true);
        let cmd = super::ytdlp_command(&fake_ytdlp);
        let args: Vec<String> = cmd.as_std().get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        super::clear_ytdlp_cap_cache(&fake_ytdlp);

        assert!(args.contains(&format!("quickjs:{}", fake_qjs.display())), "args={args:?}");
        assert!(args.contains(&format!("youtubepot-bgutilcli:cli_path={}", fake_pot.display())), "args={args:?}");

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn toolchain_state_roundtrip_and_backoff_policy() {
        let tmp = std::env::temp_dir().join(format!("subcast-tcstate-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&tmp).unwrap();
        let now_ms: i64 = 1_760_000_000_000;

        let mut st = super::YtdlpUpdateState {
            last_checked_at_ms: Some(now_ms - 60_000),
            last_success_at_ms: Some(now_ms - 3_600_000),
            last_updated_at_ms: Some(now_ms - 3_600_000),
            installed_version: Some("2026.11.23".into()),
            latest_known_version: Some("2026.11.23".into()),
            latest_source: Some("mirror".into()),
            last_result: "up_to_date".into(),
            ..Default::default()
        };
        super::save_toolchain_state(&tmp, &st).unwrap();
        let loaded = super::load_toolchain_state(&tmp);
        assert_eq!(loaded.installed_version.as_deref(), Some("2026.11.23"));
        assert_eq!(loaded.latest_source.as_deref(), Some("mirror"));

        assert!(super::should_skip_update_check(&loaded, now_ms, super::UpdateCheckOptions::background(), false));
        assert!(super::should_skip_update_check(&loaded, now_ms, super::UpdateCheckOptions::forced_retry(), false));
        assert!(!super::should_skip_update_check(&loaded, now_ms, super::UpdateCheckOptions::manual(false), false));
        assert!(!super::should_skip_update_check(&loaded, now_ms, super::UpdateCheckOptions::manual(true), false));

        assert_eq!(super::retry_backoff_secs(1), 900);
        assert_eq!(super::retry_backoff_secs(2), 3600);
        assert_eq!(super::retry_backoff_secs(3), 14_400);
        assert_eq!(super::retry_backoff_secs(8), 14_400);
        st.last_success_at_ms = None;
        st.last_result = "error".into();
        st.consecutive_failures = 1;
        st.next_retry_after_ms = Some(now_ms + 900_000);
        assert!(super::should_skip_update_check(&st, now_ms, super::UpdateCheckOptions::background(), false));
        assert!(!super::should_skip_update_check(&st, now_ms + 901_000, super::UpdateCheckOptions::background(), false));
        st.last_checked_at_ms = Some(now_ms - 130_000);
        assert!(!super::should_skip_update_check(&st, now_ms, super::UpdateCheckOptions::forced_retry(), false));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn ytdlp_option_cache_invalidates_on_file_update() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = std::env::temp_dir().join(format!("subcast-jscache-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&tmp).unwrap();
        let script = tmp.join("yt-dlp-fake");

        std::fs::write(&script, "#!/bin/sh\necho 'usage: old'\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!super::knows_js_runtimes(&script));

        std::fs::write(&script, "#!/bin/sh\necho 'usage: --js-runtimes'\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(super::knows_js_runtimes(&script));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    #[ignore]
    async fn live_youtube_audio_download_with_quickjs_and_pot() {
        let tmp = std::env::temp_dir().join(format!("subcast-live-yt-{}", uuid::Uuid::new_v4().simple()));
        let bin_dir = tmp.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let existing_ytdlp = super::find_ytdlp(&tmp).expect("system or app yt-dlp required for live test");
        let own_ytdlp = bin_dir.join(super::exe("yt-dlp"));
        #[cfg(unix)]
        std::os::unix::fs::symlink(&existing_ytdlp, &own_ytdlp).unwrap();
        #[cfg(not(unix))]
        std::fs::copy(&existing_ytdlp, &own_ytdlp).unwrap();

        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let pot_prepared = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let pot_flag = pot_prepared.clone();
        let work = tmp.join("work");
        let audio = super::youtube_audio_with_pot(
            &tmp,
            &own_ytdlp,
            None,
            "hO78yPNeKMw",
            &work,
            cancel,
            move || pot_flag.store(true, std::sync::atomic::Ordering::Relaxed),
            |_| {},
        )
        .await
        .expect("real YouTube audio download should succeed");
        let meta = std::fs::metadata(&audio).unwrap();
        assert!(meta.len() > 100_000, "downloaded audio too small: {} bytes", meta.len());

        let _ = std::fs::remove_dir_all(&tmp);
    }
}

#[cfg(test)]
mod crisp_stream_tests {
    use super::crisp_stream_chunks;

    #[test]
    fn crisp_stream_chunks_ramps_up_and_covers_long_audio() {
        let samples: Vec<f32> = (0..55 * 60 * 16_000)
            .map(|i| {
                let sec = i / 16_000;
                let in_pause = matches!(sec, 42 | 175) || (sec >= 475 && (sec - 475) % 300 == 0);
                if in_pause { 0.0 } else if (i / 16) % 2 == 0 { 0.25 } else { -0.25 }
            })
            .collect();
        let chunks = crisp_stream_chunks(&samples);
        assert!((9..=14).contains(&chunks.len()), "got {} chunks", chunks.len());
        assert_eq!(chunks.first().unwrap().2, 0);
        assert_eq!(chunks.last().unwrap().3, samples.len());
        for w in chunks.windows(2) {
            assert!(w[1].2 <= w[0].3 && w[0].3 - w[1].2 <= 1, "bad boundary: {:?} -> {:?}", w[0], w[1]);
        }
        assert!(chunks[0].1 - chunks[0].0 <= 55.0);
        assert!(chunks[1].1 - chunks[1].0 <= 155.0);
        for c in &chunks[2..] {
            assert!(c.1 - c.0 <= 365.0);
        }
    }
}
