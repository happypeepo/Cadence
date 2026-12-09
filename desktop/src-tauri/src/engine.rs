//! Client for an engine host process (cadence/host/protocol.py): spawn it, wait for READY, then exchange
//! messages over its Unix socket. Wire format: 4-byte big-endian header length, JSON header, then
//! header["payload_bytes"] raw bytes.
//!
//! shortcut: one host, no hot swap or health check yet; the full EngineManager port is step 3.1 in docs/plan.md.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

pub struct EngineHost {
    child: Child,
    stream: UnixStream,
    dir: PathBuf,
}

/// One manifest entry, as the desktop app needs it.
pub struct Entry {
    pub id: String,
    pub runtime: String,
    pub model: String,
    pub license: String,
}

/// Engines in `models.toml`, in file order.
pub fn manifest(path: &Path) -> Result<Vec<Entry>> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let table: toml::Table = text.parse()?;
    // toml::Table is ordered by key, not by file order; recover file order from the section headers.
    let order: Vec<&str> = text.lines().filter_map(|l| l.trim().strip_prefix('[')?.strip_suffix(']')).collect();
    order.iter().filter_map(|id| table.get(*id).map(|e| (id, e))).map(|(id, e)| {
        let s = |k: &str| e.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_string();
        Ok(Entry { id: id.to_string(), runtime: e.get("runtime").and_then(|v| v.as_str()).unwrap_or("python").into(), model: s("model"), license: s("license") })
    }).collect()
}

impl EngineHost {
    /// Starts the host for `entry`. `root` holds models.toml (local model paths resolve against it);
    /// `rust_host` is the cadence-engine-host binary for runtime = "rust".
    pub fn start(entry: &Entry, root: &Path, rust_host: &Path, ready_timeout: Duration) -> Result<Self> {
        let dir = std::env::temp_dir().join(format!("cad-desktop-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let sock = dir.join(format!("{}.sock", entry.id));
        let _ = std::fs::remove_file(&sock);
        let mut cmd = if entry.runtime == "rust" {
            if !rust_host.exists() {
                bail!("{} not built (cargo build --release -p cadence-nano)", rust_host.display());
            }
            let model = if entry.model.starts_with('/') { PathBuf::from(&entry.model) } else { root.join(&entry.model) };
            let mut c = Command::new(rust_host);
            c.arg("--model").arg(model).arg("--license").arg(&entry.license);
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
        let stream = UnixStream::connect(&sock).context("connecting to the host")?;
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
    #[allow(dead_code)] // the app calls it once audio capture lands (step 3.2); tested below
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
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    #[test]
    fn reads_the_repo_manifest_in_file_order() {
        let ids: Vec<String> = manifest(&root().join("models.toml")).unwrap().into_iter().map(|e| e.id).collect();
        assert_eq!(ids, ["nano-q4", "nano-q4-python"]);
    }

    /// Needs target/release/cadence-engine-host and models/nano-q4; skips otherwise.
    #[test]
    fn rust_host_starts_answers_info_and_transcribes_silence() {
        let root = root();
        let bin = root.join("target/release/cadence-engine-host");
        if !bin.exists() || !root.join("models/nano-q4/config.json").exists() {
            return eprintln!("skipping: build the Rust host and models/nano-q4 first");
        }
        let entry = manifest(&root.join("models.toml")).unwrap().into_iter().find(|e| e.id == "nano-q4").unwrap();
        let mut host = EngineHost::start(&entry, &root, &bin, Duration::from_secs(60)).unwrap();
        assert_eq!(host.info().unwrap()["id"], "nano-q4");
        assert_eq!(host.transcribe(&[], Some("en")).unwrap()["text"], "");
        let err = host.transcribe(&[0.0; 1600], Some("xx")).unwrap_err().to_string();
        assert!(err.starts_with("UnsupportedLanguage"), "{err}");
    }
}
