//! Engine host client and supervisor (`EngineManager`, ported from `cadence/host/manager.py`).
//! Wire format: 4-byte big-endian header length, JSON header, then `header["payload_bytes"]` raw bytes.
//! Uses Unix sockets on Unix and loopback TCP on Windows.

use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

#[cfg(unix)]
type Stream = std::os::unix::net::UnixStream;
#[cfg(windows)]
type Stream = std::net::TcpStream;

static HOST_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
pub enum EngineError {
    Died(String),
    Remote { kind: String, message: String },
    Other(anyhow::Error),
}

impl EngineError {
    pub fn is_died(&self) -> bool {
        matches!(self, EngineError::Died(_))
    }
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EngineError::Died(msg) => write!(f, "engine died: {msg}"),
            EngineError::Remote { kind, message } => write!(f, "{kind}: {message}"),
            EngineError::Other(e) => write!(f, "{e:#}"),
        }
    }
}

impl std::error::Error for EngineError {}

impl From<anyhow::Error> for EngineError {
    fn from(e: anyhow::Error) -> Self {
        EngineError::Other(e)
    }
}

pub struct EngineHost {
    child: Child,
    stream: Stream,
    dir: PathBuf,
    broken: bool,
}

/// Recompute the remaining budget for each partial read/write. A peer that
/// dribbles bytes cannot keep a single request alive indefinitely.
struct TimedStream<'a> {
    stream: &'a Stream,
    deadline: Instant,
}

impl TimedStream<'_> {
    fn remaining(&self) -> std::io::Result<Duration> {
        self.deadline.checked_duration_since(Instant::now())
            .filter(|t| !t.is_zero())
            .ok_or_else(|| std::io::ErrorKind::TimedOut.into())
    }
}

impl Read for TimedStream<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.stream.set_read_timeout(Some(self.remaining()?))?;
        self.stream.read(buf)
    }
}

impl Write for TimedStream<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.stream.set_write_timeout(Some(self.remaining()?))?;
        self.stream.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn connect_host(socket: String) -> Result<Stream> {
    // UnixStream has no connect_timeout. On timeout the caller kills the
    // listening child and a late stream is dropped by the failed send.
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let _ = tx.send(Stream::connect(socket));
    });
    rx.recv_timeout(Duration::from_secs(3)).context("host connection timed out")?
        .context("connecting to the host")
}

/// One manifest entry, as the desktop app needs it.
#[derive(Clone, Debug)]
pub struct Entry {
    pub id: String,
    pub runtime: String,
    pub model: String,
    pub license: String,
    /// Base URL the model files download from (first run of a release build); None: the files must exist.
    pub source: Option<String>,
    /// (file name, sha256) for each file under `model`.
    pub files: Vec<(String, String)>,
}

impl Entry {
    /// Whether this build can run the entry: MLX needs Apple Silicon, the Python host needs the repo (dev).
    pub fn runs_here(&self) -> bool {
        match self.runtime.as_str() {
            "rust" => cfg!(all(target_os = "macos", target_arch = "aarch64")),
            "gguf" => true,
            "apple" => apple_speech_available(),
            _ => cfg!(debug_assertions),
        }
    }

    /// The host binary for this entry's runtime, in `dir`; None for the Python host.
    pub fn host_binary(&self, dir: &Path) -> Option<PathBuf> {
        let name = match self.runtime.as_str() {
            "rust" => "cadence-engine-host",
            "gguf" => "cadence-gguf-host",
            "apple" => "cadence-apple-host",
            _ => return None,
        };
        Some(dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)))
    }

    pub fn model_path(&self, root: &Path) -> PathBuf {
        if Path::new(&self.model).is_absolute() { PathBuf::from(&self.model) } else { root.join(&self.model) }
    }

    /// Downloads missing model files into `root`, checking each file's sha256; `progress(done, total)` in bytes.
    /// shortcut: no resume; an interrupted download starts that file again on the next start.
    pub fn ensure_model(&self, root: &Path, progress: impl FnMut(u64, u64)) -> Result<()> {
        self.fetch_files(root, false, progress)
    }

    /// Explicit integrity check. Do not hash hundreds of MB synchronously at startup.
    pub fn verify_cached(&self, root: &Path) -> Result<()> {
        let dir = self.model_path(root);
        for (name, sha) in &self.files {
            verify_file(&dir.join(name), sha)?;
        }
        Ok(())
    }

    /// Replace only missing or invalid assets, preserving old bytes until verification succeeds.
    pub fn repair_model(&self, root: &Path, progress: impl FnMut(u64, u64)) -> Result<()> {
        self.fetch_files(root, true, progress)
    }

    fn fetch_files(&self, root: &Path, verify: bool, progress: impl FnMut(u64, u64)) -> Result<()> {
        let dir = self.model_path(root);
        let missing: Vec<_> = self.files.iter().filter(|(f, sha)| {
            let path = dir.join(f);
            if verify { verify_file(&path, sha).is_err() } else { !path.is_file() }
        }).collect();
        if missing.is_empty() {
            return Ok(());
        }
        let source = self.source.as_deref().ok_or_else(|| anyhow!("{} is missing and has no download source", dir.display()))?;
        let specs: Vec<(String, String, &str)> = missing
            .into_iter()
            .map(|(f, sha)| (f.clone(), format!("{source}/{f}"), sha.as_str()))
            .collect();
        download_verified(&dir, &specs, progress)
    }
}

fn verify_file(path: &Path, expected: &str) -> Result<()> {
    let mut file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hash = Sha256::new();
    std::io::copy(&mut file, &mut hash).with_context(|| format!("reading {}", path.display()))?;
    if format!("{:x}", hash.finalize()) != expected {
        bail!("{}: checksum mismatch", path.display());
    }
    Ok(())
}

pub struct PipelinePaths {
    pub silero_vad: PathBuf,
    pub smart_turn: PathBuf,
    pub mel: PathBuf,
    pub emb: PathBuf,
    pub wake_word: Option<PathBuf>,
}

const HEY_CADENCE_SHA256: &str =
    "f56a17dbf05dc61db9bc227d11150787158de6df8b0b600c8c2ceeda90e0161d";

/// Optional WeSpeaker ResNet34-LM ONNX speaker embedding model (~26.5 MB, CC-BY-4.0 / VoxCeleb2).
/// Downloaded on demand only when the user enables speaker diarization.
pub const SPEAKER_EMBED_FILE: (&str, &str, &str) = (
    "speaker_embed.onnx",
    "https://huggingface.co/Wespeaker/wespeaker-voxceleb-resnet34-LM/resolve/f0c48c298fd835726c27956a5d617bad7115627e/voxceleb_resnet34_LM.onnx",
    "7bb2f06e9df17cdf1ef14ee8a15ab08ed28e8d0ef5054ee135741560df2ec068",
);

/// Ensures the optional WeSpeaker speaker-embedding ONNX model exists and matches its SHA-256.
pub fn ensure_diarize_model(models_root: &Path, progress: impl FnMut(u64, u64)) -> Result<PathBuf> {
    let dir = models_root.join("models").join("pipeline");
    let path = dir.join(SPEAKER_EMBED_FILE.0);
    if path.is_file() && verify_file(&path, SPEAKER_EMBED_FILE.2).is_ok() {
        return Ok(path);
    }
    let files = [(
        SPEAKER_EMBED_FILE.0.to_string(),
        SPEAKER_EMBED_FILE.1.to_string(),
        SPEAKER_EMBED_FILE.2,
    )];
    download_verified(&dir, &files, progress)?;
    Ok(path)
}

const PIPELINE_FILES: [(&str, &str, &str); 4] = [
    (
        "silero_vad.onnx",
        "https://raw.githubusercontent.com/snakers4/silero-vad/63d4a2a7bfce8cd9bb39ed8fa0afcb5236d73e01/src/silero_vad/data/silero_vad.onnx",
        "f6f4407b41e05e277e7f5cfd9b9ae957b1dfe763c6076a934734c0b448e09b31",
    ),
    (
        "smart-turn-v3.2-cpu.onnx",
        "https://huggingface.co/pipecat-ai/smart-turn-v3/resolve/f766f81d3cfdf7737ac64aad813d91bbfd56bf93/smart-turn-v3.2-cpu.onnx",
        "2bb026316b14a660486a75b1733cd3fbab8c2fd0314dc9af7be49f8cca967e4f",
    ),
    (
        "melspectrogram.onnx",
        "https://github.com/dscripka/openWakeWord/releases/download/v0.5.1/melspectrogram.onnx",
        "ba2b0e0f8b7b875369a2c89cb13360ff53bac436f2895cced9f479fa65eb176f",
    ),
    (
        "embedding_model.onnx",
        "https://github.com/dscripka/openWakeWord/releases/download/v0.5.1/embedding_model.onnx",
        "70d164290c1d095d1d4ee149bc5e00543250a7316b59f31d056cff7bd3075c1f",
    ),
];

/// Model folders earlier releases downloaded that no shipped engine uses any more.
/// nano-q4: v0.1's 4-bit MLX default (348 MB), replaced by nano-q3 in v0.2.
const RETIRED_MODELS: [&str; 1] = ["nano-q4"];

/// Deletes retired model folders under `models_root/models`. Only for the installed app's config dir:
/// in a repo checkout the dev-only Python host still reads models/nano-q4.
pub fn prune_retired_models(models_root: &Path) {
    for name in RETIRED_MODELS {
        let dir = models_root.join("models").join(name);
        if dir.is_dir() {
            if let Err(err) = std::fs::remove_dir_all(&dir) {
                eprintln!("could not remove retired model {}: {err}", dir.display());
            }
        }
    }
}

/// Ensures the 4 pinned ONNX pipeline models exist under `models_root/models/pipeline` and locates `hey_cadence.onnx`.
pub fn ensure_pipeline_models(
    models_root: &Path,
    resource_dir: Option<&Path>,
    progress: impl FnMut(u64, u64),
) -> Result<PipelinePaths> {
    let dir = models_root.join("models").join("pipeline");
    let missing: Vec<(String, String, &str)> = PIPELINE_FILES
        .iter()
        .filter(|(name, _, _)| !dir.join(name).exists())
        .map(|(name, url, sha)| ((*name).into(), (*url).into(), *sha))
        .collect();
    if !missing.is_empty() {
        download_verified(&dir, &missing, progress)?;
    }

    let local_ww = dir.join("hey_cadence.onnx");
    let bundled_ww = resource_dir.and_then(|res| {
        [
            res.join("assets/hey_cadence.onnx"),
            res.join("models/pipeline/hey_cadence.onnx"),
            res.join("hey_cadence.onnx"),
        ]
        .into_iter()
        .find(|p| p.exists())
    });
    let wake_word = if local_ww.exists() {
        Some(local_ww)
    } else if let Some(ref b) = bundled_ww {
        if verify_file(b, HEY_CADENCE_SHA256).is_ok() {
            // Also mirror into models/pipeline for consistent offline access if writable.
            if !local_ww.exists() {
                let _ = std::fs::create_dir_all(&dir);
                let _ = std::fs::copy(b, &local_ww);
            }
            Some(if local_ww.exists() { local_ww } else { b.clone() })
        } else {
            None
        }
    } else {
        None
    };

    Ok(PipelinePaths {
        silero_vad: dir.join("silero_vad.onnx"),
        smart_turn: dir.join("smart-turn-v3.2-cpu.onnx"),
        mel: dir.join("melspectrogram.onnx"),
        emb: dir.join("embedding_model.onnx"),
        wake_word,
    })
}

const MAX_HEADER_BYTES: usize = 1 << 20;
const MAX_PAYLOAD_BYTES: usize = 64 << 20;

fn http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(Duration::from_secs(1800)))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .build(),
        )
        .build()
        .into()
}

fn download_verified(dir: &Path, specs: &[(String, String, &str)], mut progress: impl FnMut(u64, u64)) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let agent = http_agent();
    let mut sizes = Vec::with_capacity(specs.len());
    for (f, url, _) in specs {
        let r = agent.head(url).call().with_context(|| format!("checking {f}"))?;
        sizes.push(r.headers().get("content-length").and_then(|v| v.to_str().ok()?.parse::<u64>().ok()).unwrap_or(0));
    }
    let (total, mut done) = (sizes.iter().sum::<u64>(), 0u64);
    for (f, url, sha) in specs {
        let mut body = agent.get(url).call().with_context(|| format!("downloading {url}"))?.into_body().into_reader();
        let seq = HOST_SEQ.fetch_add(1, Ordering::Relaxed);
        let part = dir.join(format!("{f}.{}.{seq}.part", std::process::id()));
        let mut out = std::fs::File::create_new(&part)?;
        let mut staged = StagedDownload(Some(part.clone()));
        let mut hash = Sha256::new();
        let mut buf = vec![0u8; 1 << 20];
        loop {
            let n = body.read(&mut buf).with_context(|| format!("downloading {f}"))?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
            hash.update(&buf[..n]);
            done += n as u64;
            progress(done, total);
        }
        out.sync_all()?;
        drop(out);
        let got = format!("{:x}", hash.finalize());
        if &got != sha {
            bail!("{f}: checksum mismatch (got {got}, expected {sha})");
        }
        std::fs::rename(&part, dir.join(f))?;
        staged.0 = None;
    }
    Ok(())
}

struct StagedDownload(Option<PathBuf>);

impl Drop for StagedDownload {
    fn drop(&mut self) {
        if let Some(part) = &self.0 {
            let _ = std::fs::remove_file(part);
        }
    }
}

/// Apple's SpeechAnalyzer (the apple-speech engine) needs macOS 26 on Apple Silicon.
pub fn apple_speech_available() -> bool {
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        return false;
    }
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        Command::new("sw_vers").arg("-productVersion").output().ok()
            .and_then(|o| String::from_utf8(o.stdout).ok()?.trim().split('.').next()?.parse::<u32>().ok())
            .is_some_and(|major| major >= 26)
    })
}
/// Engines in `models.toml`, in file order.
pub fn manifest(path: &Path) -> Result<Vec<Entry>> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let table: toml::Table = text.parse()?;
    // toml::Table is ordered by key, not by file order; recover file order from the section headers.
    let order: Vec<&str> = text.lines().filter_map(|l| l.trim().strip_prefix('[')?.strip_suffix(']')).collect();
    order.iter().filter_map(|id| table.get(*id).map(|e| (id, e))).map(|(id, e)| {
        let s = |k: &str| e.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_string();
        let files = e.get("files").and_then(|f| f.as_table()).map(|t| {
            t.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string())).collect()
        }).unwrap_or_default();
        Ok(Entry {
            id: id.to_string(),
            runtime: e.get("runtime").and_then(|v| v.as_str()).unwrap_or("python").into(),
            model: s("model"),
            license: s("license"),
            source: e.get("source").and_then(|v| v.as_str()).map(String::from),
            files,
        })
    }).collect()
}

/// A fresh address for the host to listen on.
#[cfg(unix)]
fn socket_address(dir: &Path, id: &str) -> Result<String> {
    let safe_id: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    let sock = dir.join(format!("{safe_id}.sock"));
    let _ = std::fs::remove_file(&sock);
    Ok(sock.to_string_lossy().into_owned())
}

/// shortcut: a free loopback port picked here and released before the host binds it; another process could
/// take it in between (the start then fails and the user retries). Any local process can connect to it.
#[cfg(windows)]
fn socket_address(_dir: &Path, _id: &str) -> Result<String> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.to_string())
}

pub(crate) fn parse_progress_line(line: &str) -> Option<(f32, &str)> {
    let rest = line.strip_prefix("PROGRESS ")?.trim_start();
    let (pct_str, label) = match rest.split_once(char::is_whitespace) {
        Some((p, l)) => (p, l.trim()),
        None => (rest, ""),
    };
    let pct: f32 = pct_str.parse().ok()?;
    if !pct.is_finite() {
        return None;
    }
    Some(((pct / 100.0).clamp(0.0, 1.0), label))
}

fn recv_frame(stream: &mut impl Read) -> std::io::Result<(Value, Vec<u8>)> {
    let mut n = [0u8; 4];
    stream.read_exact(&mut n)?;
    let hdr_len = u32::from_be_bytes(n) as usize;
    if hdr_len > MAX_HEADER_BYTES {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "header too large"));
    }
    let mut raw = vec![0u8; hdr_len];
    stream.read_exact(&mut raw)?;
    let header: Value = serde_json::from_slice(&raw).map_err(std::io::Error::other)?;
    let payload_bytes = match header.get("payload_bytes") {
        None | Some(Value::Null) => 0,
        Some(v) => v
            .as_u64()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid payload_bytes"))?,
    };
    if payload_bytes > MAX_PAYLOAD_BYTES as u64 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "payload too large"));
    }
    let mut payload = vec![0u8; payload_bytes as usize];
    stream.read_exact(&mut payload)?;
    Ok((header, payload))
}

impl EngineHost {
    /// Starts the host for `entry`. Local model paths resolve against `root` (the repo in dev, which also
    /// holds models.toml for the Python host); `host_dir` holds the host binaries.
    pub fn start(entry: &Entry, root: &Path, host_dir: &Path, ready_timeout: Duration) -> Result<Self> {
        Self::start_with_progress(entry, root, host_dir, ready_timeout, |_, _| {})
    }

    /// Starts the host for `entry`, forwarding `PROGRESS <0..100> <stage>` lines emitted before `READY`.
    pub fn start_with_progress(
        entry: &Entry,
        root: &Path,
        host_dir: &Path,
        ready_timeout: Duration,
        on_progress: impl FnMut(f32, &str) + Send + 'static,
    ) -> Result<Self> {
        Self::start_with_options(entry, root, host_dir, ready_timeout, false, on_progress)
    }

    /// Starts the host for `entry` with optional `--fast-wake` (skips initial silent Metal warmup on MLX).
    pub fn start_with_options(
        entry: &Entry,
        root: &Path,
        host_dir: &Path,
        ready_timeout: Duration,
        fast_wake: bool,
        on_progress: impl FnMut(f32, &str) + Send + 'static,
    ) -> Result<Self> {
        let mut cmd = if let Some(bin) = entry.host_binary(host_dir) {
            if !bin.exists() {
                let build = match entry.runtime.as_str() {
                    "rust" => "cargo build --release -p cadence-nano",
                    "apple" => "swift build -c release --package-path apple --product cadence-apple-host",
                    _ => "cargo build --release -p cadence-gguf",
                };
                bail!("{} not built ({build})", bin.display());
            }
            let mut c = Command::new(bin);
            if entry.runtime != "apple" { // SpeechAnalyzer brings its own model
                c.arg("--model").arg(entry.model_path(root));
            }
            if fast_wake && entry.runtime == "rust" {
                c.arg("--fast-wake");
            }
            c.arg("--license").arg(&entry.license);
            c
        } else {
            // Dev only (docs/plan.md, "Decisions for the desktop prototype"): the repo's uv environment.
            let mut c = Command::new("uv");
            c.args(["run", "python", "-m", "cadence.host.server", "--manifest"]).arg(root.join("models.toml"));
            c
        };
        Self::start_command_with_progress(&entry.id, &mut cmd, root, ready_timeout, on_progress)
    }

    /// Starts an engine host from a pre-configured `Command` (used by `Entry` and tests with fake factories).
    pub fn start_command(id: &str, cmd: &mut Command, root: &Path, ready_timeout: Duration) -> Result<Self> {
        Self::start_command_with_progress(id, cmd, root, ready_timeout, |_, _| {})
    }

    /// Starts an engine host from a pre-configured `Command`, forwarding `PROGRESS` lines before `READY`.
    pub fn start_command_with_progress(
        id: &str,
        cmd: &mut Command,
        root: &Path,
        ready_timeout: Duration,
        mut on_progress: impl FnMut(f32, &str) + Send + 'static,
    ) -> Result<Self> {
        enum StartupLine {
            Progress(f32, String),
            Ready,
            Eof,
        }

        let seq = HOST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("cad-desktop-{}-{seq}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let sock = match socket_address(&dir, id) {
            Ok(s) => s,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        };
        let mut child = match cmd
            .arg("--socket")
            .arg(&sock)
            .arg("--engine-id")
            .arg(id)
            .current_dir(root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .context("starting engine host")
        {
            Ok(c) => c,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        };

        let (tx, rx) = mpsc::sync_channel(8);
        let stdout = child.stdout.take().unwrap();
        std::thread::spawn(move || {
            let mut lines = BufReader::new(stdout).lines();
            let mut sent_ready = false;
            while let Some(Ok(line)) = lines.next() {
                if !sent_ready {
                    if line == "READY" {
                        sent_ready = true;
                        let _ = tx.send(StartupLine::Ready);
                    } else if let Some((pct, label)) = parse_progress_line(&line) {
                        let _ = tx.send(StartupLine::Progress(pct, label.to_string()));
                    }
                }
                // Keep draining stdout until EOF so late child writes never hit SIGPIPE.
            }
            if !sent_ready {
                let _ = tx.send(StartupLine::Eof);
            }
        });

        let mut deadline = Instant::now() + ready_timeout;
        let absolute_deadline = deadline + ready_timeout.min(Duration::from_secs(30));
        loop {
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_dir_all(&dir);
                bail!("host not ready within {ready_timeout:?}");
            };
            match rx.recv_timeout(rem) {
                Ok(StartupLine::Progress(pct, label)) => {
                    on_progress(pct, &label);
                    deadline = (Instant::now() + ready_timeout).min(absolute_deadline);
                }
                Ok(StartupLine::Ready) => break,
                Ok(StartupLine::Eof) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    // A host can close stdout without exiting.
                    let _ = child.kill();
                    let code = child.wait().ok().and_then(|s| s.code());
                    let _ = std::fs::remove_dir_all(&dir);
                    bail!("host exited during startup (code {code:?})");
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = std::fs::remove_dir_all(&dir);
                    bail!("host not ready within {ready_timeout:?}");
                }
            }
        }
        let stream = match connect_host(sock) {
            Ok(s) => s,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        };
        Ok(Self { child, stream, dir, broken: false })
    }

    fn request(&mut self, header: Value, payload: &[u8]) -> std::result::Result<(Value, Vec<u8>), EngineError> {
        let timeout = match header["op"].as_str() {
            Some("shutdown") => Duration::from_millis(250),
            Some("transcribe") => {
                // Allow slower CPUs to retry a longer saved clip, normally ≤30 s per live segment.
                let seconds = payload.len() / (16_000 * std::mem::size_of::<f32>());
                Duration::from_secs((seconds as u64 / 3).clamp(10, 120))
            }
            _ => Duration::from_secs(5),
        };
        self.request_with_timeout(header, payload, timeout)
    }

    fn request_with_timeout(
        &mut self,
        header: Value,
        payload: &[u8],
        timeout: Duration,
    ) -> std::result::Result<(Value, Vec<u8>), EngineError> {
        if self.broken {
            return Err(EngineError::Died("connection closed".into()));
        }
        if payload.len() > MAX_PAYLOAD_BYTES {
            return Err(EngineError::Other(anyhow!("audio payload too large")));
        }
        let mut header = header;
        header["payload_bytes"] = json!(payload.len());
        let raw = serde_json::to_vec(&header).map_err(|e| EngineError::Other(e.into()))?;
        let response = (|| {
            let mut wire = TimedStream { stream: &self.stream, deadline: Instant::now() + timeout };
            wire.write_all(&(raw.len() as u32).to_be_bytes())?;
            wire.write_all(&raw)?;
            wire.write_all(payload)?;
            recv_frame(&mut wire)
        })();
        let (header, payload) = response.map_err(|e| {
            // After a partial frame a later request cannot safely reuse this socket.
            self.broken = true;
            let _ = self.stream.shutdown(std::net::Shutdown::Both);
            let _ = self.child.kill();
            let _ = self.child.wait();
            if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) {
                EngineError::Died(format!("{} timed out", header["op"].as_str().unwrap_or("request")))
            } else {
                EngineError::Died(e.to_string())
            }
        })?;
        if header["ok"] == json!(false) {
            let e = &header["error"];
            return Err(EngineError::Remote {
                kind: e["type"].as_str().unwrap_or("EngineError").to_string(),
                message: e["message"].as_str().unwrap_or("").to_string(),
            });
        }
        Ok((header, payload))
    }

    /// The host's EngineInfo as JSON (id, family, license, capabilities...).
    pub fn info(&mut self) -> Result<Value> {
        let (h, _) = self.request(json!({"op": "info"}), &[])?;
        h.get("info").cloned().ok_or_else(|| anyhow!("info reply without info"))
    }

    /// Pre-warms the host's GPU/audio pipeline while idle.
    pub fn warm(&mut self) -> std::result::Result<(), EngineError> {
        self.request(json!({"op": "warm"}), &[])?;
        Ok(())
    }

    /// Transcribes mono 16 kHz audio; returns the Transcript JSON (text, latency_s, ...).
    pub fn transcribe(&mut self, audio: &[f32], language: Option<&str>) -> std::result::Result<Value, EngineError> {
        self.transcribe_with_hints(audio, language, &[])
    }

    /// Transcribes mono 16 kHz audio with optional vocabulary bias hints.
    pub fn transcribe_with_hints(
        &mut self,
        audio: &[f32],
        language: Option<&str>,
        vocabulary: &[String],
    ) -> std::result::Result<Value, EngineError> {
        let payload: Vec<u8> = audio.iter().flat_map(|x| x.to_le_bytes()).collect();
        let hints = if vocabulary.is_empty() {
            Value::Null
        } else {
            json!({"vocabulary": vocabulary})
        };
        let (h, _) = self.request(json!({"op": "transcribe", "language": language, "hints": hints}), &payload)?;
        h.get("transcript").cloned().ok_or_else(|| EngineError::Other(anyhow!("transcribe reply without transcript")))
    }
}

impl Drop for EngineHost {
    fn drop(&mut self) {
        if !self.broken {
            let _ = self.request(json!({"op": "shutdown"}), &[]);
        }
        if !self.broken && self.child.wait_timeout_secs(1).is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

trait WaitTimeout {
    fn wait_timeout_secs(&mut self, secs: u64) -> Option<std::process::ExitStatus>;
}

impl WaitTimeout for Child {
    fn wait_timeout_secs(&mut self, secs: u64) -> Option<std::process::ExitStatus> {
        for _ in 0..secs * 20 {
            if let Ok(Some(s)) = self.try_wait() {
                return Some(s);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        None
    }
}

#[derive(Clone, Debug)]
pub struct HealthCheck {
    pub audio: Vec<f32>,
    pub expected: String,
    pub budget: Duration,
    pub language: Option<String>,
}

#[derive(Clone)]
enum HostSpec {
    Entry { entry: Entry, root: PathBuf, host_dir: PathBuf },
    #[cfg(test)]
    Factory { id: String, root: PathBuf, factory: String },
}

impl HostSpec {
    fn id(&self) -> &str {
        match self {
            HostSpec::Entry { entry, .. } => &entry.id,
            #[cfg(test)]
            HostSpec::Factory { id, .. } => id,
        }
    }
}

struct HostSlot {
    id: String,
    host: Mutex<EngineHost>,
    inflight: Mutex<usize>,
    idle: Condvar,
}

struct InflightGuard(Arc<HostSlot>);

impl Drop for InflightGuard {
    fn drop(&mut self) {
        let mut n = self.0.inflight.lock().unwrap();
        *n -= 1;
        if *n == 0 {
            self.0.idle.notify_all();
        }
    }
}

type ProgressCb = Box<dyn FnMut(f32, &str) + Send + 'static>;

const WATCHDOG_INTERVAL: Duration = Duration::from_secs(15);

pub struct ManagerState {
    health: Option<HealthCheck>,
    ready_timeout: Duration,
    swap_lock: Mutex<()>,
    current: Mutex<Option<Arc<HostSlot>>>,
    last_spec: Mutex<Option<HostSpec>>,
    retiring: Mutex<Vec<JoinHandle<()>>>,
    whisper_mode: AtomicBool,
    vocabulary_hints: Mutex<Vec<String>>,
    sleeping: AtomicBool,
    last_used: Mutex<Instant>,
    idle_timeout: Mutex<Option<Duration>>,
    battery_throttling: AtomicBool,
    watchdog_stop: (Mutex<bool>, Condvar),
}

/// Supervises engine host processes: startup health checks, zero-downtime hot swap, idle auto-sleep, and crash restart.
pub struct EngineManager {
    state: Arc<ManagerState>,
    watchdog: Mutex<Option<JoinHandle<()>>>,
}

impl Deref for EngineManager {
    type Target = ManagerState;

    fn deref(&self) -> &Self::Target {
        &self.state
    }
}

/// Normalizes whispered speech across all engines while leaving silence, steady room tone
/// (crest factor < 4.0), and normal speech levels untouched.
fn whisper_normalize(audio: &[f32]) -> Option<Vec<f32>> {
    const MIN_LEN: usize = 3200;
    const MIN_PEAK: f32 = 0.00002;
    const MAX_PEAK: f32 = 0.025;
    const TARGET_RMS: f32 = 0.1; // -20 dBFS
    const MAX_GAIN: f32 = 20.0;
    const SOFT_LIMIT: f32 = 0.85;
    const MIN_CREST: f32 = 4.0;

    if audio.len() < MIN_LEN {
        return None;
    }
    let mut peak = 0_f32;
    let mut sum_sq = 0_f64;
    for &x in audio {
        if !x.is_finite() {
            return None;
        }
        let a = x.abs();
        if a >= MAX_PEAK {
            return None;
        }
        peak = peak.max(a);
        sum_sq += (x as f64) * (x as f64);
    }
    if peak < MIN_PEAK {
        return None;
    }
    let rms = (sum_sq / audio.len() as f64).sqrt() as f32;
    if rms <= 1e-7 || peak / rms < MIN_CREST {
        return None;
    }
    let gain = (TARGET_RMS / rms).min(MAX_GAIN);
    Some(
        audio
            .iter()
            .map(|&x| SOFT_LIMIT * ((x * gain) / SOFT_LIMIT).tanh())
            .collect(),
    )
}

#[test]
fn boost_is_bounded_and_skips_silence_noise_and_normal_levels() {
    for value in [0., 0.0003, 0.025, 0.9, f32::NAN] {
        assert!(whisper_normalize(&[value; 6400]).is_none());
    }
    let mut audio = [0.; 6400];
    audio[320..640].fill(-0.0002);
    assert!(whisper_normalize(&audio[..1000]).is_none());
    let boosted = whisper_normalize(&audio).unwrap();
    assert!(boosted[321] < -0.0039 && boosted[321] > -0.0041);
    audio[0] = 0.025;
    assert!(whisper_normalize(&audio).is_none());
}

impl EngineManager {
    pub fn set_whisper_mode(&self, enabled: bool) {
        self.whisper_mode.store(enabled, Ordering::Relaxed);
    }

    pub fn new(health: Option<HealthCheck>, ready_timeout: Duration) -> Self {
        let state = Arc::new(ManagerState {
            health,
            ready_timeout,
            swap_lock: Mutex::new(()),
            current: Mutex::new(None),
            last_spec: Mutex::new(None),
            retiring: Mutex::new(Vec::new()),
            whisper_mode: AtomicBool::new(false),
            vocabulary_hints: Mutex::new(Vec::new()),
            sleeping: AtomicBool::new(false),
            last_used: Mutex::new(Instant::now()),
            idle_timeout: Mutex::new(None),
            battery_throttling: AtomicBool::new(false),
            watchdog_stop: (Mutex::new(false), Condvar::new()),
        });
        let bg = state.clone();
        let watchdog = std::thread::spawn(move || loop {
            let (lock, cv) = &bg.watchdog_stop;
            let mut stop = lock.lock().unwrap();
            if *stop {
                break;
            }
            let (guard, _) = cv.wait_timeout(stop, WATCHDOG_INTERVAL).unwrap();
            stop = guard;
            if *stop {
                break;
            }
            drop(stop);
            bg.sleep_if_idle();
        });
        Self { state, watchdog: Mutex::new(Some(watchdog)) }
    }
}

impl ManagerState {
    pub fn set_vocabulary_hints(&self, terms: Vec<String>) {
        *self.vocabulary_hints.lock().unwrap() = terms;
    }

    pub fn vocabulary_hints(&self) -> Vec<String> {
        self.vocabulary_hints.lock().unwrap().clone()
    }

    pub fn set_idle_timeout(&self, timeout: Option<Duration>) {
        *self.idle_timeout.lock().unwrap() = timeout;
        self.watchdog_stop.1.notify_all();
    }

    pub fn set_battery_throttling(&self, enabled: bool) {
        self.battery_throttling.store(enabled, Ordering::Relaxed);
        self.watchdog_stop.1.notify_all();
    }

    fn effective_idle_timeout(&self) -> Option<Duration> {
        let base = *self.idle_timeout.lock().unwrap();
        let throttle = self.battery_throttling.load(Ordering::Relaxed);
        if !throttle {
            return base;
        }
        effective_idle_timeout_for(base, true, crate::power::current_power_source())
    }

    pub fn is_sleeping(&self) -> bool {
        self.sleeping.load(Ordering::SeqCst)
    }

    pub fn engine_id(&self) -> Option<String> {
        if let Some(slot) = self.current.lock().unwrap().as_ref() {
            return Some(slot.id.clone());
        }
        if self.is_sleeping() {
            return self.last_spec.lock().unwrap().as_ref().map(|s| s.id().to_string());
        }
        None
    }

    /// Starts the initial engine host. Replaces any running host cleanly.
    pub fn start(&self, entry: &Entry, root: &Path, host_dir: &Path) -> Result<Value> {
        self.start_with_progress(entry, root, host_dir, |_, _| {})
    }

    /// Starts the initial engine host while forwarding startup `PROGRESS` updates.
    pub fn start_with_progress(
        &self,
        entry: &Entry,
        root: &Path,
        host_dir: &Path,
        on_progress: impl FnMut(f32, &str) + Send + 'static,
    ) -> Result<Value> {
        self.install_entry(entry, root, host_dir, on_progress)
    }

    /// Starts host B while host A keeps serving; swaps atomically once B passes `info` + health check.
    /// If B fails, A remains active and untouched.
    pub fn swap(&self, entry: &Entry, root: &Path, host_dir: &Path) -> Result<Value> {
        self.swap_with_progress(entry, root, host_dir, |_, _| {})
    }

    /// Hot-swaps to `entry` while forwarding startup `PROGRESS` updates. If the new host fails, the active host remains untouched.
    pub fn swap_with_progress(
        &self,
        entry: &Entry,
        root: &Path,
        host_dir: &Path,
        on_progress: impl FnMut(f32, &str) + Send + 'static,
    ) -> Result<Value> {
        self.install_entry(entry, root, host_dir, on_progress)
    }

    fn install_entry(
        &self,
        entry: &Entry,
        root: &Path,
        host_dir: &Path,
        on_progress: impl FnMut(f32, &str) + Send + 'static,
    ) -> Result<Value> {
        let spec = HostSpec::Entry { entry: entry.clone(), root: root.to_path_buf(), host_dir: host_dir.to_path_buf() };
        self.install(spec, Box::new(on_progress))
    }

    /// Re-launches the current/last started engine spec (e.g. after `EngineError::Died`).
    pub fn restart(&self) -> Result<Value> {
        let spec = self.last_spec.lock().unwrap().clone().ok_or_else(|| anyhow!("nothing to restart"))?;
        self.install(spec, Box::new(|_, _| {}))
    }

    #[cfg(test)]
    fn start_factory(&self, id: &str, root: &Path, factory: &str) -> Result<Value> {
        self.install(
            HostSpec::Factory { id: id.to_string(), root: root.to_path_buf(), factory: factory.to_string() },
            Box::new(|_, _| {}),
        )
    }

    fn install(&self, spec: HostSpec, on_progress: ProgressCb) -> Result<Value> {
        let _guard = self.swap_lock.lock().unwrap();
        let (mut host, id) = self.launch(&spec, false, on_progress)?;
        let info = host.info()?;
        if let Some(h) = &self.health {
            let t0 = Instant::now();
            let tr = host.transcribe(&h.audio, h.language.as_deref())?;
            let dt = t0.elapsed();
            let text = tr["text"].as_str().unwrap_or_default();
            if !text.to_lowercase().contains(&h.expected.to_lowercase()) {
                bail!("health check: expected {:?} in {:?}", h.expected, text);
            }
            if dt > h.budget {
                bail!("health check: {:.2}s over budget {:.2}s", dt.as_secs_f64(), h.budget.as_secs_f64());
            }
        }
        let slot = Arc::new(HostSlot { id, host: Mutex::new(host), inflight: Mutex::new(0), idle: Condvar::new() });
        let old = self.current.lock().unwrap().replace(slot);
        *self.last_spec.lock().unwrap() = Some(spec);
        self.sleeping.store(false, Ordering::SeqCst);
        *self.last_used.lock().unwrap() = Instant::now();
        if let Some(old) = old {
            let t = std::thread::spawn(move || retire_slot(old));
            let mut retiring = self.retiring.lock().unwrap();
            retiring.retain(|h| !h.is_finished());
            retiring.push(t);
        }
        Ok(info)
    }

    fn launch(&self, spec: &HostSpec, fast_wake: bool, on_progress: ProgressCb) -> Result<(EngineHost, String)> {
        match spec {
            HostSpec::Entry { entry, root, host_dir } => {
                let host = EngineHost::start_with_options(entry, root, host_dir, self.ready_timeout, fast_wake, on_progress)?;
                Ok((host, entry.id.clone()))
            }
            #[cfg(test)]
            HostSpec::Factory { id, root, factory } => {
                let py = root.join(".venv/bin/python");
                let mut cmd = if py.exists() { Command::new(py) } else { Command::new("python3") };
                cmd.env("PYTHONPATH", root)
                    .args(["-m", "cadence.host.server", "--factory", factory]);
                let host = EngineHost::start_command_with_progress(id, &mut cmd, root, self.ready_timeout, on_progress)?;
                Ok((host, id.clone()))
            }
        }
    }

    /// Shuts down the active engine host after `idle_timeout` to free GPU/RAM while keeping `last_spec` for pre-wake.
    pub fn sleep_if_idle(&self) -> bool {
        if self.current.lock().unwrap().is_none() {
            return false;
        }
        let Some(timeout) = self.effective_idle_timeout() else {
            return false;
        };
        if self.last_used.lock().unwrap().elapsed() < timeout {
            return false;
        }
        let _guard = self.swap_lock.lock().unwrap();
        let Some(timeout) = self.effective_idle_timeout() else {
            return false;
        };
        if self.last_used.lock().unwrap().elapsed() < timeout {
            return false;
        }
        let slot = {
            let mut cur = self.current.lock().unwrap();
            let Some(slot) = cur.as_ref() else {
                return false;
            };
            // apple-speech host uses ~10 MB dirty RAM with system-managed weights; keep it ready.
            if slot.id == "apple-speech" || *slot.inflight.lock().unwrap() > 0 {
                return false;
            }
            cur.take().unwrap()
        };
        self.sleeping.store(true, Ordering::SeqCst);
        drop(_guard);
        retire_slot(slot);
        true
    }

    /// Reloads a sleeping engine host using `--fast-wake` if currently parked.
    pub fn ensure_awake(&self) -> Result<()> {
        if self.current.lock().unwrap().is_some() {
            return Ok(());
        }
        let _guard = self.swap_lock.lock().unwrap();
        if self.current.lock().unwrap().is_some() {
            return Ok(());
        }
        let spec = self.last_spec.lock().unwrap().clone().ok_or_else(|| anyhow!("no engine running"))?;
        let (mut host, id) = self.launch(&spec, true, Box::new(|_, _| {}))?;
        let _ = host.info()?;
        let slot = Arc::new(HostSlot { id, host: Mutex::new(host), inflight: Mutex::new(0), idle: Condvar::new() });
        *self.current.lock().unwrap() = Some(slot);
        self.sleeping.store(false, Ordering::SeqCst);
        *self.last_used.lock().unwrap() = Instant::now();
        Ok(())
    }

    /// Pre-warms the active engine host if idle, or wakes a sleeping host while the user speaks.
    pub fn warm(&self) {
        if self.current.lock().unwrap().is_none() && self.is_sleeping() {
            if let Err(err) = self.ensure_awake() {
                eprintln!("wake failed (ignored): {err:#}");
            }
            return;
        }
        let slot = {
            let cur = self.current.lock().unwrap();
            let Some(slot) = cur.as_ref() else { return };
            *slot.inflight.lock().unwrap() += 1;
            slot.clone()
        };
        let _guard = InflightGuard(slot.clone());
        let Ok(mut host) = slot.host.try_lock() else {
            return;
        };
        if let Err(err) = host.warm() {
            if !matches!(err, EngineError::Remote { .. }) {
                eprintln!("warm failed (ignored): {err}");
            }
        }
        *self.last_used.lock().unwrap() = Instant::now();
    }

    pub fn transcribe(&self, audio: &[f32], language: Option<&str>) -> std::result::Result<Value, EngineError> {
        let slot = {
            let mut cur = self.current.lock().unwrap();
            if cur.is_none() && self.is_sleeping() {
                drop(cur);
                self.ensure_awake().map_err(|e| EngineError::Died(format!("wake failed: {e:#}")))?;
                cur = self.current.lock().unwrap();
            }
            let slot = cur.as_ref().ok_or_else(|| EngineError::Died("no engine running".into()))?.clone();
            *slot.inflight.lock().unwrap() += 1;
            slot
        };
        *self.last_used.lock().unwrap() = Instant::now();
        let _guard = InflightGuard(slot.clone());
        let mut host = slot.host.lock().unwrap();
        let boosted = if self.whisper_mode.load(Ordering::Relaxed) {
            whisper_normalize(audio)
        } else {
            None
        };
        let vocab = self.vocabulary_hints.lock().unwrap().clone();
        let res = host.transcribe_with_hints(boosted.as_deref().unwrap_or(audio), language, &vocab);
        *self.last_used.lock().unwrap() = Instant::now();
        res
    }

    /// Blocks until all retired hosts have finished in-flight calls and exited.
    pub fn wait_retired(&self) {
        let handles = std::mem::take(&mut *self.retiring.lock().unwrap());
        for h in handles {
            let _ = h.join();
        }
    }

    pub fn close(&self) {
        let _guard = self.swap_lock.lock().unwrap();
        self.sleeping.store(false, Ordering::SeqCst);
        let old = self.current.lock().unwrap().take();
        if let Some(slot) = old {
            retire_slot(slot);
        }
        self.wait_retired();
    }
}

impl Drop for EngineManager {
    fn drop(&mut self) {
        {
            let mut stop = self.state.watchdog_stop.0.lock().unwrap();
            *stop = true;
            self.state.watchdog_stop.1.notify_all();
        }
        if let Some(h) = self.watchdog.lock().unwrap().take() {
            let _ = h.join();
        }
        self.state.close();
    }
}

fn effective_idle_timeout_for(
    base: Option<Duration>,
    battery_throttling: bool,
    source: crate::power::PowerSource,
) -> Option<Duration> {
    let base = base?;
    if !battery_throttling || base.as_secs() == 0 {
        return Some(base);
    }
    Some(Duration::from_secs(crate::power::effective_idle_sleep_secs(
        base.as_secs(),
        source,
    )))
}

fn retire_slot(slot: Arc<HostSlot>) {
    {
        let mut n = slot.inflight.lock().unwrap();
        while *n > 0 {
            n = slot.idle.wait(n).unwrap();
        }
    }
    drop(slot);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
    }

    #[test]
    fn reads_the_repo_manifest_in_file_order() {
        let ids: Vec<String> = manifest(&root().join("models.toml")).unwrap().into_iter().map(|e| e.id).collect();
        assert_eq!(
            ids,
            [
                "apple-speech",
                "nano-q3",
                "nano-q4-gguf",
                "nano-q4-python",
                "whisper-large-v3-turbo-gguf",
                "parakeet-v3-gguf",
            ]
        );
    }

    #[test]
    fn effective_idle_timeout_respects_battery_throttling() {
        use crate::power::PowerSource;
        let base = Some(Duration::from_secs(300));
        assert_eq!(
            effective_idle_timeout_for(base, true, PowerSource::Battery),
            Some(Duration::from_secs(120))
        );
        assert_eq!(
            effective_idle_timeout_for(base, false, PowerSource::Battery),
            Some(Duration::from_secs(300))
        );
        assert_eq!(
            effective_idle_timeout_for(base, true, PowerSource::Ac),
            Some(Duration::from_secs(300))
        );
        assert_eq!(
            effective_idle_timeout_for(None, true, PowerSource::Battery),
            None
        );
    }

    #[test]
    fn prune_removes_only_retired_models() {
        let tmp = std::env::temp_dir().join(format!("cad-prune-{}", std::process::id()));
        for d in ["nano-q4", "nano-q3", "nano-q4-gguf", "pipeline"] {
            std::fs::create_dir_all(tmp.join("models").join(d)).unwrap();
            std::fs::write(tmp.join("models").join(d).join("f"), b"x").unwrap();
        }
        prune_retired_models(&tmp);
        prune_retired_models(&tmp); // second launch: nothing left to remove, no error
        assert!(!tmp.join("models/nano-q4").exists());
        for d in ["nano-q3", "nano-q4-gguf", "pipeline"] {
            assert!(tmp.join("models").join(d).join("f").exists(), "{d} was removed");
        }
        // The retired id must not come back as a shipped engine's folder.
        for e in manifest(&root().join("models.toml")).unwrap() {
            if e.runtime != "python" {
                assert!(RETIRED_MODELS.iter().all(|r| e.model != format!("models/{r}")), "{} uses a retired folder", e.id);
            }
        }
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn cached_assets_are_checked_offline_and_repaired_selectively() {
        let dir = std::env::temp_dir().join(format!("cad-repair-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut entry = Entry {
            id: "mock".into(), runtime: "rust".into(), license: String::new(), model: String::new(),
            source: None,
            files: vec![
                ("ok".into(), format!("{:x}", Sha256::digest(b"known"))),
                ("broken".into(), format!("{:x}", Sha256::digest(b"fresh"))),
            ],
        };
        std::fs::write(dir.join("ok"), b"known").unwrap();
        assert!(entry.verify_cached(&dir).is_err());
        std::fs::write(dir.join("broken"), b"stale").unwrap();
        assert!(entry.verify_cached(&dir).unwrap_err().to_string().contains("checksum mismatch"));
        assert!(entry.repair_model(&dir, |_, _| {}).is_err());
        assert_eq!(std::fs::read(dir.join("broken")).unwrap(), b"stale");

        // A deliberate hash mismatch must leave the original file intact and no .part behind.
        for bytes in ["wrong", "fresh"] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            entry.source = Some(format!("http://{}", listener.local_addr().unwrap()));
            let server = std::thread::spawn(move || {
                for method in ["HEAD", "GET"] {
                    let (mut conn, _) = listener.accept().unwrap();
                    let mut lines = BufReader::new(&conn).lines();
                    assert!(lines.next().unwrap().unwrap().starts_with(&format!("{method} /broken ")));
                    while !lines.next().unwrap().unwrap().is_empty() {}
                    write!(conn, "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\n").unwrap();
                    if method == "GET" {
                        conn.write_all(bytes.as_bytes()).unwrap();
                    }
                }
            });
            let result = entry.repair_model(&dir, |_, _| {});
            if bytes == "fresh" {
                result.unwrap();
            } else {
                assert!(result.unwrap_err().to_string().contains("checksum mismatch"));
            }
            server.join().unwrap();
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
            if bytes == "wrong" {
                assert_eq!(std::fs::read(dir.join("broken")).unwrap(), b"stale");
            }
        }
        entry.source = None;
        entry.verify_cached(&dir).unwrap();
        entry.repair_model(&dir, |_, _| panic!("valid files should not be fetched")).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Needs the release host binaries and the models; skips each engine otherwise.
    #[test]
    fn rust_hosts_start_answers_info_and_transcribes_silence() {
        let root = root();
        for id in ["apple-speech", "nano-q3", "nano-q4-gguf"] {
            let entry = manifest(&root.join("models.toml")).unwrap().into_iter().find(|e| e.id == id).unwrap();
            let bin_dir = if id == "apple-speech" { root.join("apple/.build/release") } else { root.join("target/release") };
            if !entry.runs_here() || !entry.host_binary(&bin_dir).unwrap().exists() || entry.files.iter().any(|(f, _)| !entry.model_path(&root).join(f).exists()) {
                eprintln!("skipping {id}: build its host and fetch its model first");
                continue;
            }
            let mut host = EngineHost::start(&entry, &root, &bin_dir, Duration::from_secs(60)).unwrap();
            assert_eq!(host.info().unwrap()["id"], id);
            assert_eq!(host.transcribe(&[], Some("en")).unwrap()["text"], "");
            let err = host.transcribe(&[0.0; 1600], Some("xx")).unwrap_err().to_string();
            assert!(err.starts_with("UnsupportedLanguage"), "{err}");
        }
    }

    /// Every downloadable entry lists files with full sha256 hashes and a pinned (non-main) revision.
    #[test]
    fn download_entries_are_pinned() {
        for e in manifest(&root().join("models.toml")).unwrap().into_iter().filter(|e| e.source.is_some()) {
            assert!(!e.files.is_empty(), "{}", e.id);
            assert!(e.files.iter().all(|(_, h)| h.len() == 64), "{}", e.id);
            assert!(!e.source.as_deref().unwrap().contains("/resolve/main"), "{}", e.id);
        }
    }

    fn fake_health(expected: &str, budget: Duration) -> HealthCheck {
        HealthCheck { audio: vec![0.0; 1600], expected: expected.into(), budget, language: Some("en".into()) }
    }

    #[test]
    fn manager_health_check_pass_and_fail() {
        let r = root();
        let ok = EngineManager::new(Some(fake_health("SAMPLES", Duration::from_secs(5))), Duration::from_secs(20));
        ok.start_factory("echo", &r, "tests.fakes_host:build").unwrap();
        assert_eq!(ok.engine_id().as_deref(), Some("echo"));

        let bad_text = EngineManager::new(Some(fake_health("nope", Duration::from_secs(5))), Duration::from_secs(20));
        assert!(bad_text.start_factory("echo", &r, "tests.fakes_host:build").is_err());
        assert!(bad_text.engine_id().is_none());

        let slow = EngineManager::new(Some(fake_health("samples", Duration::from_millis(100))), Duration::from_secs(20));
        assert!(slow.start_factory("slow:0.5", &r, "tests.fakes_host:build").is_err());
        assert!(slow.engine_id().is_none());
    }

    #[test]
    fn manager_hot_swap_drains_inflight() {
        let r = root();
        let mgr = Arc::new(EngineManager::new(Some(fake_health("samples", Duration::from_secs(5))), Duration::from_secs(20)));
        mgr.start_factory("slow:1.0", &r, "tests.fakes_host:build").unwrap();

        let mgr_c = mgr.clone();
        let (tx, rx) = mpsc::channel();
        let h = std::thread::spawn(move || {
            let _ = tx.send(());
            mgr_c.transcribe(&[0.0; 1600], Some("en")).unwrap()
        });
        rx.recv().unwrap();
        std::thread::sleep(Duration::from_millis(100));

        mgr.start_factory("echo", &r, "tests.fakes_host:build").unwrap();
        assert_eq!(mgr.transcribe(&[0.0; 1600], Some("en")).unwrap()["engine_id"], "echo");
        assert_eq!(h.join().unwrap()["engine_id"], "slow:1.0");
        mgr.wait_retired();
    }

    #[test]
    fn manager_failed_swap_keeps_old_host() {
        let r = root();
        let mgr = EngineManager::new(Some(fake_health("samples", Duration::from_secs(5))), Duration::from_secs(20));
        mgr.start_factory("echo", &r, "tests.fakes_host:build").unwrap();
        for bad in ["fail-load", "fail-transcribe"] {
            assert!(mgr.start_factory(bad, &r, "tests.fakes_host:build").is_err());
        }
        assert_eq!(mgr.engine_id().as_deref(), Some("echo"));
        assert_eq!(mgr.transcribe(&[0.0; 1600], Some("en")).unwrap()["engine_id"], "echo");
    }

    #[test]
    fn manager_crash_then_restart() {
        let r = root();
        let mgr = EngineManager::new(None, Duration::from_secs(20));
        mgr.start_factory("crash", &r, "tests.fakes_host:build").unwrap();
        assert_eq!(mgr.transcribe(&[0.0; 1600], Some("en")).unwrap()["engine_id"], "crash");
        let err = mgr.transcribe(&[0.0; 1600], Some("en")).unwrap_err();
        assert!(err.is_died(), "{err}");
        mgr.restart().unwrap();
        assert_eq!(mgr.transcribe(&[0.0; 1600], Some("en")).unwrap()["engine_id"], "crash");
    }

    #[test]
    fn http_agent_uses_native_tls() {
        let agent = http_agent();
        assert_eq!(agent.config().tls_config().provider(), ureq::tls::TlsProvider::NativeTls);
    }

    #[test]
    fn parse_progress_line_parses_and_clamps() {
        assert_eq!(parse_progress_line("PROGRESS 15 loading model weights"), Some((0.15, "loading model weights")));
        assert_eq!(parse_progress_line("PROGRESS 100 ready"), Some((1.0, "ready")));
        assert_eq!(parse_progress_line("PROGRESS 150 over"), Some((1.0, "over")));
        assert_eq!(parse_progress_line("PROGRESS 50"), Some((0.5, "")));
        assert_eq!(parse_progress_line("PROGRESS nope foo"), None);
        assert_eq!(parse_progress_line("READY"), None);
    }

    #[test]
    fn recv_frame_validates_payload_bytes() {
        fn frame(header: &Value, payload: &[u8]) -> Vec<u8> {
            let raw = serde_json::to_vec(header).unwrap();
            let mut buf = (raw.len() as u32).to_be_bytes().to_vec();
            buf.extend_from_slice(&raw);
            buf.extend_from_slice(payload);
            buf
        }

        let (hdr, payload) = recv_frame(&mut std::io::Cursor::new(frame(&json!({"ok": true}), &[]))).unwrap();
        assert_eq!(hdr["ok"], true);
        assert!(payload.is_empty());

        let (_, payload) = recv_frame(&mut std::io::Cursor::new(frame(
            &json!({"ok": true, "payload_bytes": null}),
            &[],
        )))
        .unwrap();
        assert!(payload.is_empty());

        let (_, payload) = recv_frame(&mut std::io::Cursor::new(frame(
            &json!({"ok": true, "payload_bytes": 3}),
            b"abc",
        )))
        .unwrap();
        assert_eq!(payload, b"abc");

        for bad in [
            json!({"ok": true, "payload_bytes": -1}),
            json!({"ok": true, "payload_bytes": "3"}),
            json!({"ok": true, "payload_bytes": 1.5}),
            json!({"ok": true, "payload_bytes": false}),
        ] {
            let err = recv_frame(&mut std::io::Cursor::new(frame(&bad, &[]))).unwrap_err();
            assert!(err.to_string().contains("invalid payload_bytes"), "{bad}: {err}");
        }

        let err = recv_frame(&mut std::io::Cursor::new(frame(
            &json!({"ok": true, "payload_bytes": MAX_PAYLOAD_BYTES + 1}),
            &[],
        )))
        .unwrap_err();
        assert!(err.to_string().contains("payload too large"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn partial_frames_obey_one_deadline_for_the_whole_exchange() {
        let (reader, mut writer) = Stream::pair().unwrap();
        let thread = std::thread::spawn(move || {
            for byte in (40u32).to_be_bytes().into_iter().chain([b' '; 40]) {
                if writer.write_all(&[byte]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let start = Instant::now();
        let mut stream = TimedStream { stream: &reader, deadline: start + Duration::from_millis(120) };
        let err = recv_frame(&mut stream).unwrap_err();
        assert!(matches!(err.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock));
        assert!(start.elapsed() < Duration::from_millis(500));
        drop(reader);
        thread.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn hung_read_write_and_shutdown_reap_host_and_release_socket() {
        let script = r#"
import socket, sys, time
srv = socket.socket(socket.AF_UNIX)
srv.bind(sys.argv[sys.argv.index("--socket") + 1])
srv.listen(1)
print("READY", flush=True)
conn, _ = srv.accept()
time.sleep(20)
"#;
        for op in ["warm", "transcribe", "shutdown"] {
            let mut cmd = Command::new("python3");
            cmd.args(["-c", script]);
            let mut host = EngineHost::start_command(op, &mut cmd, &root(), Duration::from_secs(5)).unwrap();
            let dir = host.dir.clone();
            let start = Instant::now();
            if op != "shutdown" {
                let body = if op == "transcribe" { vec![0; 4 << 20] } else { Vec::new() };
                let err = host.request_with_timeout(json!({"op": op}), &body, Duration::from_millis(120)).unwrap_err();
                assert!(err.is_died() && err.to_string().contains("timed out"), "{err}");
                assert!(host.child.try_wait().unwrap().is_some());
                assert!(host.warm().unwrap_err().is_died());
            }
            drop(host);
            assert!(!dir.exists());
            assert!(start.elapsed() < Duration::from_secs(2), "stalled during {op}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn progress_cannot_extend_startup_indefinitely_or_eof_block_wait() {
        for script in [
            "import time\nfor i in range(100):\n print('PROGRESS 30 waiting', flush=True)\n time.sleep(.05)",
            "import os,time; os.close(1); time.sleep(5)",
        ] {
            let mut cmd = Command::new("python3");
            cmd.args(["-c", script]);
            let start = Instant::now();
            assert!(EngineHost::start_command("bad", &mut cmd, &root(), Duration::from_millis(250)).is_err());
            assert!(start.elapsed() < Duration::from_secs(2));
        }
    }

    #[cfg(unix)]
    #[test]
    fn start_with_progress_drains_stdout_and_warms() {
        let script = r#"
import argparse, json, os, socket, struct, sys, time
p = argparse.ArgumentParser()
p.add_argument("--socket", required=True)
p.add_argument("--engine-id", required=True)
a = p.parse_args()
srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
srv.bind(a.socket)
srv.listen(4)
print("PROGRESS 20 loading weights", flush=True)
print("PROGRESS 80 compiling Metal shaders", flush=True)
print("READY", flush=True)
print("late stdout line after READY", flush=True)
conn, _ = srv.accept()
warm_calls = 0
def read_exact(n):
    buf = bytearray()
    while len(buf) < n:
        c = conn.recv(n - len(buf))
        if not c:
            return None
        buf.extend(c)
    return bytes(buf)
while True:
    hdr_n = read_exact(4)
    if not hdr_n:
        break
    n = struct.unpack(">I", hdr_n)[0]
    hdr = json.loads(read_exact(n))
    _ = read_exact(hdr.get("payload_bytes", 0))
    op = hdr["op"]
    if op == "info":
        rep = {"ok": True, "info": {"id": a.engine_id}, "payload_bytes": 0}
    elif op == "warm":
        warm_calls += 1
        if warm_calls == 1:
            rep = {"ok": True, "warmed": True, "payload_bytes": 0}
        else:
            rep = {"ok": False, "error": {"type": "Unsupported", "message": "no warm"}, "payload_bytes": 0}
    elif op == "transcribe":
        time.sleep(0.2)
        rep = {"ok": True, "transcript": {"text": "ok", "latency_s": 0.2}, "payload_bytes": 0}
    elif op == "shutdown":
        rep = {"ok": True, "payload_bytes": 0}
        b = json.dumps(rep).encode()
        conn.sendall(struct.pack(">I", len(b)) + b)
        break
    else:
        rep = {"ok": False, "error": {"type": "Unknown", "message": op}, "payload_bytes": 0}
    b = json.dumps(rep).encode()
    conn.sendall(struct.pack(">I", len(b)) + b)
conn.close()
srv.close()
"#;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_c = seen.clone();
        let mut cmd = Command::new("python3");
        cmd.args(["-c", script]);
        let mut host = EngineHost::start_command_with_progress(
            "fake-prog",
            &mut cmd,
            &root(),
            Duration::from_secs(5),
            move |pct, label| {
                seen_c.lock().unwrap().push((pct, label.to_string()));
            },
        )
        .unwrap();
        let events = seen.lock().unwrap().clone();
        assert_eq!(events.len(), 2);
        assert!((events[0].0 - 0.20).abs() < 1e-6 && events[0].1 == "loading weights");
        assert!((events[1].0 - 0.80).abs() < 1e-6 && events[1].1 == "compiling Metal shaders");
        assert_eq!(host.info().unwrap()["id"], "fake-prog");
        // First warm succeeds; second returns Remote error.
        host.warm().unwrap();
        let err = host.warm().unwrap_err();
        assert!(matches!(err, EngineError::Remote { .. }), "{err}");
        drop(host);

        // EngineManager::warm skips when busy and ignores Remote errors without restarting.
        let mut cmd2 = Command::new("python3");
        cmd2.args(["-c", script]);
        let mgr_host = EngineHost::start_command("fake-mgr", &mut cmd2, &root(), Duration::from_secs(5)).unwrap();
        let mgr = Arc::new(EngineManager::new(None, Duration::from_secs(5)));
        let slot = Arc::new(HostSlot {
            id: "fake-mgr".into(),
            host: Mutex::new(mgr_host),
            inflight: Mutex::new(0),
            idle: Condvar::new(),
        });
        *mgr.current.lock().unwrap() = Some(slot);
        let mgr_c = mgr.clone();
        let (tx, rx) = mpsc::channel();
        let t = std::thread::spawn(move || {
            let _ = tx.send(());
            mgr_c.transcribe(&[0.0; 160], Some("en")).unwrap()
        });
        rx.recv().unwrap();
        std::thread::sleep(Duration::from_millis(30));
        // Should return immediately via try_lock while transcribe holds slot.host.
        let t0 = Instant::now();
        mgr.warm();
        assert!(t0.elapsed() < Duration::from_millis(100));
        assert_eq!(t.join().unwrap()["text"], "ok");
        // Now idle: warm succeeds, then second warm receives Remote error and ignores it cleanly.
        mgr.warm();
        mgr.warm();
        assert_eq!(mgr.engine_id().as_deref(), Some("fake-mgr"));
    }

    #[test]
    fn sleep_if_idle_and_prewake_lifecycle() {
        let mgr = EngineManager::new(None, Duration::from_secs(10));
        mgr.start_factory("echo", &root(), "tests.fakes_host:build").unwrap();
        assert!(!mgr.is_sleeping());

        // Not idle long enough -> stays awake.
        mgr.set_idle_timeout(Some(Duration::from_secs(60)));
        assert!(!mgr.sleep_if_idle());
        assert!(!mgr.is_sleeping());

        // Idle timeout elapsed -> sleeps, engine_id stays known, transcribe auto-wakes.
        mgr.set_idle_timeout(Some(Duration::from_millis(10)));
        std::thread::sleep(Duration::from_millis(25));
        assert!(mgr.sleep_if_idle());
        assert!(mgr.is_sleeping());
        assert!(mgr.current.lock().unwrap().is_none());
        assert_eq!(mgr.engine_id().as_deref(), Some("echo"));
        assert_eq!(mgr.transcribe(&[0.0; 1600], Some("en")).unwrap()["engine_id"], "echo");
        assert!(!mgr.is_sleeping());
        assert!(mgr.current.lock().unwrap().is_some());

        // Warm wakes a sleeping host cleanly.
        std::thread::sleep(Duration::from_millis(25));
        assert!(mgr.sleep_if_idle());
        assert!(mgr.is_sleeping());
        mgr.warm();
        assert!(!mgr.is_sleeping());
        assert!(mgr.current.lock().unwrap().is_some());

        // Does not sleep while a slow transcription is in flight.
        mgr.start_factory("slow:0.25", &root(), "tests.fakes_host:build").unwrap();
        mgr.set_idle_timeout(Some(Duration::from_millis(10)));
        let mgr_arc = Arc::new(mgr);
        let mgr_c = mgr_arc.clone();
        let (tx, rx) = mpsc::channel();
        let h = std::thread::spawn(move || {
            let _ = tx.send(());
            mgr_c.transcribe(&[0.0; 1600], Some("en")).unwrap()
        });
        rx.recv().unwrap();
        std::thread::sleep(Duration::from_millis(30));
        assert!(!mgr_arc.sleep_if_idle());
        assert_eq!(h.join().unwrap()["engine_id"], "slow:0.25");
        std::thread::sleep(Duration::from_millis(25));
        assert!(mgr_arc.sleep_if_idle());
    }

    #[cfg(unix)]
    #[test]
    fn vocabulary_hints_sent_on_wire_when_nonempty_and_null_when_empty() {
        let script = r#"
import json, socket, struct, sys
sock_path = sys.argv[sys.argv.index("--socket") + 1]
srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
srv.bind(sock_path)
srv.listen(1)
print("READY", flush=True)
conn, _ = srv.accept()
def recv_exact(n):
    b = bytearray()
    while len(b) < n:
        c = conn.recv(n - len(b))
        if not c: return None
        b.extend(c)
    return bytes(b)
while True:
    hdr_len = recv_exact(4)
    if not hdr_len: break
    hdr = json.loads(recv_exact(struct.unpack(">I", hdr_len)[0]))
    _ = recv_exact(hdr.get("payload_bytes", 0))
    op = hdr.get("op")
    if op == "shutdown":
        resp = {"ok": True, "payload_bytes": 0}
    elif op == "transcribe":
        resp = {"ok": True, "payload_bytes": 0, "transcript": {"text": "ok", "echo_hints": hdr.get("hints")}}
    else:
        resp = {"ok": True, "payload_bytes": 0}
    raw = json.dumps(resp).encode()
    conn.sendall(struct.pack(">I", len(raw)) + raw)
    if op == "shutdown": break
"#;
        let mut cmd = Command::new("python3");
        cmd.args(["-c", script]);
        let host = EngineHost::start_command("fake-hints", &mut cmd, &root(), Duration::from_secs(5)).unwrap();
        let mgr = EngineManager::new(None, Duration::from_secs(5));
        let slot = Arc::new(HostSlot {
            id: "fake-hints".into(),
            host: Mutex::new(host),
            inflight: Mutex::new(0),
            idle: Condvar::new(),
        });
        *mgr.current.lock().unwrap() = Some(slot);

        let r0 = mgr.transcribe(&[0.0; 160], Some("en")).unwrap();
        assert_eq!(r0["echo_hints"], Value::Null);

        mgr.set_vocabulary_hints(vec!["Siobhan".into(), "cadence.dev".into()]);
        assert_eq!(mgr.vocabulary_hints(), vec!["Siobhan", "cadence.dev"]);
        let r1 = mgr.transcribe(&[0.0; 160], Some("en")).unwrap();
        assert_eq!(r1["echo_hints"], json!({"vocabulary": ["Siobhan", "cadence.dev"]}));

        mgr.set_vocabulary_hints(Vec::new());
        let r2 = mgr.transcribe(&[0.0; 160], Some("en")).unwrap();
        assert_eq!(r2["echo_hints"], Value::Null);
    }

    #[cfg(unix)]
    #[test]
    fn whisper_normalize_lifts_low_snr_speech_and_applies_to_all_engines() {
        // Real whispered amplitude (~-34 dBFS peak) with crest factor >= 4.0.
        let mut whisper = vec![0.0f32; 6400];
        whisper[640..960].fill(0.02);
        let normed = whisper_normalize(&whisper).expect("whisper audio should normalize");
        let out_peak = normed.iter().copied().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(out_peak > 0.25 && out_peak <= 0.85, "out_peak={out_peak}");

        // Steady room-tone noise and digital silence must return None.
        assert!(whisper_normalize(&vec![0.0f32; 6400]).is_none());
        let steady: Vec<f32> = (0..6400)
            .map(|i| 0.01 * (2.0 * std::f32::consts::PI * 120.0 * i as f32 / 16000.0).sin())
            .collect();
        assert!(whisper_normalize(&steady).is_none());

        let script = r#"
import array, json, socket, struct, sys
sock_path = sys.argv[sys.argv.index("--socket") + 1]
srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
srv.bind(sock_path)
srv.listen(1)
print("READY", flush=True)
conn, _ = srv.accept()
def recv_exact(n):
    b = bytearray()
    while len(b) < n:
        c = conn.recv(n - len(b))
        if not c: return None
        b.extend(c)
    return bytes(b)
while True:
    hdr_len = recv_exact(4)
    if not hdr_len: break
    hdr = json.loads(recv_exact(struct.unpack(">I", hdr_len)[0]))
    payload = recv_exact(hdr.get("payload_bytes", 0))
    op = hdr.get("op")
    if op == "shutdown":
        resp = {"ok": True, "payload_bytes": 0}
    elif op == "transcribe":
        samples = array.array("f")
        samples.frombytes(payload)
        peak = max((abs(x) for x in samples), default=0.0)
        resp = {"ok": True, "payload_bytes": 0, "transcript": {"text": "ok", "peak": peak}}
    else:
        resp = {"ok": True, "payload_bytes": 0}
    raw = json.dumps(resp).encode()
    conn.sendall(struct.pack(">I", len(raw)) + raw)
    if op == "shutdown": break
"#;
        for engine_id in ["nano-q3", "nano-q3-gguf", "nano-q4-gguf", "apple-speech"] {
            let mut cmd = Command::new("python3");
            cmd.args(["-c", script]);
            let host = EngineHost::start_command(engine_id, &mut cmd, &root(), Duration::from_secs(5)).unwrap();
            let mgr = EngineManager::new(None, Duration::from_secs(5));
            let slot = Arc::new(HostSlot {
                id: engine_id.into(),
                host: Mutex::new(host),
                inflight: Mutex::new(0),
                idle: Condvar::new(),
            });
            *mgr.current.lock().unwrap() = Some(slot);

            let raw_res = mgr.transcribe(&whisper, Some("en")).unwrap();
            assert!((raw_res["peak"].as_f64().unwrap() - 0.02).abs() < 1e-4, "{engine_id} raw");

            mgr.set_whisper_mode(true);
            let boost_res = mgr.transcribe(&whisper, Some("en")).unwrap();
            let peak = boost_res["peak"].as_f64().unwrap();
            assert!(peak > 0.25 && peak <= 0.85, "{engine_id} boosted peak={peak}");
        }
    }
}
