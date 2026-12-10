//! Client for an engine host process (cadence/host/protocol.py): spawn it, wait for READY, then exchange
//! messages over its socket. Wire format: 4-byte big-endian header length, JSON header, then
//! header["payload_bytes"] raw bytes. The socket is a Unix socket, except on Windows, where Rust's std has
//! none: there the host listens on a loopback TCP port (only the GGUF host builds there).
//!
//! shortcut: one host, no hot swap or health check yet; the full EngineManager port is step 3.1 in docs/plan.md.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

#[cfg(unix)]
type Stream = std::os::unix::net::UnixStream;
#[cfg(windows)]
type Stream = std::net::TcpStream;

pub struct EngineHost {
    child: Child,
    stream: Stream,
    dir: PathBuf,
}

/// One manifest entry, as the desktop app needs it.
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

    fn model_path(&self, root: &Path) -> PathBuf {
        if Path::new(&self.model).is_absolute() { PathBuf::from(&self.model) } else { root.join(&self.model) }
    }

    /// Downloads missing model files into `root`, checking each file's sha256; `progress(done, total)` in bytes.
    /// shortcut: no resume; an interrupted download starts that file again on the next start.
    pub fn ensure_model(&self, root: &Path, mut progress: impl FnMut(u64, u64)) -> Result<()> {
        let dir = self.model_path(root);
        let missing: Vec<_> = self.files.iter().filter(|(f, _)| !dir.join(f).exists()).collect();
        if missing.is_empty() {
            return Ok(());
        }
        let source = self.source.as_deref().ok_or_else(|| anyhow!("{} is missing and has no download source", dir.display()))?;
        std::fs::create_dir_all(&dir)?;
        let mut sizes = Vec::new();
        for (f, _) in &missing {
            let r = ureq::head(&format!("{source}/{f}")).call().with_context(|| format!("checking {f}"))?;
            sizes.push(r.headers().get("content-length").and_then(|v| v.to_str().ok()?.parse::<u64>().ok()).unwrap_or(0));
        }
        let (total, mut done) = (sizes.iter().sum::<u64>(), 0u64);
        for (f, sha) in missing {
            let url = format!("{source}/{f}");
            let mut body = ureq::get(&url).call().with_context(|| format!("downloading {url}"))?.into_body().into_reader();
            let part = dir.join(format!("{f}.part"));
            let mut out = std::fs::File::create(&part)?;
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
            let got = format!("{:x}", hash.finalize());
            if &got != sha {
                let _ = std::fs::remove_file(&part);
                bail!("{f}: checksum mismatch (got {got}, expected {sha})");
            }
            std::fs::rename(&part, dir.join(f))?; // only verified files get their final name
        }
        Ok(())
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
    let sock = dir.join(format!("{id}.sock"));
    let _ = std::fs::remove_file(&sock);
    Ok(sock.to_string_lossy().into_owned())
}

/// shortcut: a free loopback port picked here and released before the host binds it; another process could
/// take it in between (the start then fails and the user retries). Any local process can connect to it.
#[cfg(windows)]
fn socket_address(_dir: &Path, _id: &str) -> Result<String> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.to_string())
}

impl EngineHost {
    /// Starts the host for `entry`. Local model paths resolve against `root` (the repo in dev, which also
    /// holds models.toml for the Python host); `host_dir` holds the host binaries.
    pub fn start(entry: &Entry, root: &Path, host_dir: &Path, ready_timeout: Duration) -> Result<Self> {
        let dir = std::env::temp_dir().join(format!("cad-desktop-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let sock = socket_address(&dir, &entry.id)?;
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
            c.arg("--license").arg(&entry.license);
            c
        } else {
            // Dev only (docs/plan.md, "Decisions for the desktop prototype"): the repo's uv environment.
            let mut c = Command::new("uv");
            c.args(["run", "python", "-m", "cadence.host.server", "--manifest"]).arg(root.join("models.toml"));
            c
        };
        let mut child = cmd.arg("--socket").arg(&sock).arg("--engine-id").arg(&entry.id)
            .current_dir(root).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::inherit())
            .spawn().with_context(|| format!("starting the {} host", entry.runtime))?;

        let (tx, rx) = mpsc::channel();
        let stdout = child.stdout.take().unwrap();
        std::thread::spawn(move || {
            let ready = BufReader::new(stdout).lines().map_while(Result::ok).any(|l| l == "READY");
            let _ = tx.send(ready);
        });
        match rx.recv_timeout(ready_timeout) {
            Ok(true) => {}
            Ok(false) => {
                let code = child.wait().ok().and_then(|s| s.code());
                bail!("host exited during startup (code {code:?})");
            }
            Err(_) => {
                let _ = child.kill();
                bail!("host not ready within {ready_timeout:?}");
            }
        }
        let stream = Stream::connect(&sock).context("connecting to the host")?;
        Ok(Self { child, stream, dir })
    }

    fn request(&mut self, header: Value, payload: &[u8]) -> Result<(Value, Vec<u8>)> {
        let mut header = header;
        header["payload_bytes"] = json!(payload.len());
        let raw = serde_json::to_vec(&header)?;
        self.stream.write_all(&(raw.len() as u32).to_be_bytes())?;
        self.stream.write_all(&raw)?;
        self.stream.write_all(payload)?;
        let mut n = [0u8; 4];
        self.stream.read_exact(&mut n)?;
        let mut raw = vec![0u8; u32::from_be_bytes(n) as usize];
        self.stream.read_exact(&mut raw)?;
        let header: Value = serde_json::from_slice(&raw)?;
        let mut payload = vec![0u8; header["payload_bytes"].as_u64().unwrap_or(0) as usize];
        self.stream.read_exact(&mut payload)?;
        if header["ok"] == json!(false) {
            let e = &header["error"];
            bail!("{}: {}", e["type"].as_str().unwrap_or("EngineError"), e["message"].as_str().unwrap_or(""));
        }
        Ok((header, payload))
    }

    /// The host's EngineInfo as JSON (id, family, license, capabilities...).
    pub fn info(&mut self) -> Result<Value> {
        let (h, _) = self.request(json!({"op": "info"}), &[])?;
        h.get("info").cloned().ok_or_else(|| anyhow!("info reply without info"))
    }

    /// Transcribes mono 16 kHz audio; returns the Transcript JSON (text, latency_s, ...).
    pub fn transcribe(&mut self, audio: &[f32], language: Option<&str>) -> Result<Value> {
        let payload: Vec<u8> = audio.iter().flat_map(|x| x.to_le_bytes()).collect();
        let (h, _) = self.request(json!({"op": "transcribe", "language": language, "hints": null}), &payload)?;
        h.get("transcript").cloned().ok_or_else(|| anyhow!("transcribe reply without transcript"))
    }
}

impl Drop for EngineHost {
    fn drop(&mut self) {
        let _ = self.request(json!({"op": "shutdown"}), &[]);
        if self.child.wait_timeout_secs(3).is_none() {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
    }

    #[test]
    fn reads_the_repo_manifest_in_file_order() {
        let ids: Vec<String> = manifest(&root().join("models.toml")).unwrap().into_iter().map(|e| e.id).collect();
        assert_eq!(ids, ["apple-speech", "nano-q4", "nano-q4-gguf", "nano-q4-python"]);
    }

    /// Needs the release host binaries and the models; skips each engine otherwise.
    #[test]
    fn rust_hosts_start_answers_info_and_transcribes_silence() {
        let root = root();
        for id in ["apple-speech", "nano-q4", "nano-q4-gguf"] {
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
}
