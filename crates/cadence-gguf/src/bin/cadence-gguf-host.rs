//! Engine host for Nano on transcribe.cpp (GGUF on ggml): the same protocol as `cadence-engine-host`
//! (crates/cadence-nano) and `python -m cadence.host.server` (cadence/host/protocol.py), but it builds and
//! runs on Windows and Linux too. CPU everywhere, Metal on Apple Silicon.
//!
//! cadence-gguf-host --socket ADDR --engine-id ID --model PATH [--license SPDX]
//!
//! ADDR is a Unix socket path, except on Windows, where it is a loopback TCP address (127.0.0.1:PORT):
//! Rust's std has no Unix sockets there. PATH is a .gguf file or a directory holding exactly one.
//! CADENCE_GGUF_BACKEND=cpu forces the CPU backend (for measuring it on a Mac).
//!
//! Wire format: 4-byte big-endian header length, UTF-8 JSON header, then header["payload_bytes"] bytes.
//! Ops: info, transcribe (payload: little-endian f32 PCM, 16 kHz mono), shutdown.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use transcribe_cpp::{Backend, Model, ModelOptions, RunOptions, Session, TimestampKind, TranscriptStyle};

#[cfg(unix)]
use std::os::unix::net::UnixListener as Listener;
#[cfg(windows)]
use std::net::TcpListener as Listener;

/// The model's 14 languages (the same list as crates/cadence-nano).
const LANGUAGES: [&str; 14] = ["ar", "de", "el", "en", "es", "fr", "it", "ja", "ko", "nl", "pl", "pt", "vi", "zh"];
const MAX_HEADER: usize = 1 << 20;

struct Args {
    socket: String,
    engine_id: String,
    model: String,
    license: String,
}

fn args() -> Result<Args> {
    let mut a = std::env::args().skip(1);
    let (mut socket, mut engine_id, mut model, mut license) = (None, None, None, String::new());
    while let Some(k) = a.next() {
        let v = a.next().with_context(|| format!("{k} needs a value"))?;
        match k.as_str() {
            "--socket" => socket = Some(v),
            "--engine-id" => engine_id = Some(v),
            "--model" => model = Some(v),
            "--license" => license = v,
            _ => bail!("unknown argument {k}"),
        }
    }
    Ok(Args {
        socket: socket.context("--socket is required")?,
        engine_id: engine_id.context("--engine-id is required")?,
        model: model.context("--model is required")?,
        license,
    })
}

/// The .gguf file itself, or the only .gguf in a directory.
fn gguf_path(model: &str) -> Result<PathBuf> {
    let p = Path::new(model);
    if !p.is_dir() {
        return Ok(p.to_path_buf());
    }
    let found: Vec<PathBuf> = std::fs::read_dir(p)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|f| f.extension().is_some_and(|x| x == "gguf"))
        .collect();
    match found.as_slice() {
        [one] => Ok(one.clone()),
        _ => bail!("{model}: expected exactly one .gguf file, found {}", found.len()),
    }
}

fn recv(conn: &mut impl Read) -> std::io::Result<(Value, Vec<u8>)> {
    let mut n = [0u8; 4];
    conn.read_exact(&mut n)?;
    let n = u32::from_be_bytes(n) as usize;
    if n > MAX_HEADER {
        return Err(std::io::Error::other("header too large"));
    }
    let mut header = vec![0u8; n];
    conn.read_exact(&mut header)?;
    let header: Value = serde_json::from_slice(&header).map_err(std::io::Error::other)?;
    let mut payload = vec![0u8; header["payload_bytes"].as_u64().unwrap_or(0) as usize];
    conn.read_exact(&mut payload)?;
    Ok((header, payload))
}

fn send(conn: &mut impl Write, mut header: Value) -> std::io::Result<()> {
    header["payload_bytes"] = json!(0);
    let raw = serde_json::to_vec(&header)?;
    conn.write_all(&(raw.len() as u32).to_be_bytes())?;
    conn.write_all(&raw)
}

/// An engine error, reported with the Python exception name the client expects.
struct EngineError(&'static str, String);

struct Engine {
    session: Session,
    backend: String,
    a: Args,
}

impl Engine {
    fn info(&self) -> Value {
        json!({"id": self.a.engine_id, "family": "cohere", "model": self.a.model, "license": self.a.license,
               "disk_bytes": null, "backend": self.backend,
               "capabilities": {"languages": LANGUAGES, "auto_language": true, "hotwords": false,
                                "streaming": false, "word_timestamps": false}})
    }

    /// Mirrors the MLX host (crates/cadence-nano/src/bin/cadence-engine-host.rs).
    fn transcribe(&mut self, header: &Value, payload: &[u8]) -> Result<Value, EngineError> {
        let language = header["language"].as_str();
        if let Some(l) = language {
            if !LANGUAGES.contains(&l) {
                return Err(EngineError("UnsupportedLanguage", format!("{} does not support {l:?}", self.a.engine_id)));
            }
        }
        if payload.len() % 4 != 0 {
            return Err(EngineError("ValueError", "audio payload is not whole float32 samples".into()));
        }
        let audio: Vec<f32> = payload.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        let transcript = |text: String, latency: f64, used: Vec<&str>| {
            json!({"text": text, "language": language, "engine_id": self.a.engine_id, "latency_s": latency,
                   "words": null, "hints_used": used})
        };
        if audio.is_empty() {
            return Ok(transcript(String::new(), 0.0, vec![]));
        }
        // Hints() default is "clean", as in the MLX host.
        let style = match header["hints"]["transcript_mode"].as_str().unwrap_or("clean") {
            "verbatim" => TranscriptStyle::Verbatim,
            _ => TranscriptStyle::Clean,
        };
        let opts = RunOptions {
            language: language.map(String::from),
            transcript_style: style,
            timestamps: TimestampKind::None,
            ..Default::default()
        };
        let t = Instant::now();
        let out = self.session.run(&audio, &opts).map_err(|e| EngineError("RuntimeError", e.to_string()))?;
        Ok(transcript(out.text.trim().to_string(), t.elapsed().as_secs_f64(), vec!["transcript_mode"]))
    }

    fn handle(&mut self, header: &Value, payload: &[u8]) -> Value {
        let result = match header["op"].as_str() {
            Some("info") => Ok(json!({"info": self.info()})),
            Some("transcribe") => self.transcribe(header, payload).map(|t| json!({"transcript": t})),
            op => Err(EngineError("ValueError", format!("unknown op {op:?}"))),
        };
        match result {
            Ok(mut r) => {
                r["ok"] = json!(true);
                r
            }
            Err(EngineError(kind, message)) => json!({"ok": false, "error": {"type": kind, "message": message}}),
        }
    }
}

/// Serves one client at a time until a shutdown request.
fn serve(engine: &mut Engine, listener: &Listener) -> Result<()> {
    loop {
        let (mut conn, _) = listener.accept()?;
        loop {
            let Ok((header, payload)) = recv(&mut conn) else { break }; // client went away
            if header["op"] == "shutdown" {
                let _ = send(&mut conn, json!({"ok": true}));
                return Ok(());
            }
            if send(&mut conn, engine.handle(&header, &payload)).is_err() {
                break;
            }
        }
        // shortcut: Windows has no cheap parent-death check in std, so there the host exits when its client
        // disconnects (the desktop app keeps one connection for the host's lifetime).
        #[cfg(windows)]
        return Ok(());
    }
}

fn main() -> Result<()> {
    let a = args()?;
    // Exit when the parent dies without shutting us down: we get reparented, so the parent id changes.
    #[cfg(unix)]
    {
        let parent = std::os::unix::process::parent_id();
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            if std::os::unix::process::parent_id() != parent {
                std::process::exit(0);
            }
        });
    }
    // A load failure exits non-zero with the error on stderr, before READY.
    let path = gguf_path(&a.model)?;
    let backend = match std::env::var("CADENCE_GGUF_BACKEND").as_deref() {
        Ok("cpu") => Backend::Cpu,
        _ => Backend::Auto,
    };
    let model = Model::load_with(&path, &ModelOptions { backend, ..Default::default() })
        .with_context(|| format!("loading {}", path.display()))?;
    let session = model.session()?;
    let listener = Listener::bind(&a.socket).with_context(|| format!("binding {}", a.socket))?;
    // stdout carries only READY; transcribe.cpp logs go to stderr.
    println!("READY");
    std::io::stdout().flush()?;
    let socket = a.socket.clone();
    let mut engine = Engine { session, backend: model.backend(), a };
    let result = serve(&mut engine, &listener);
    #[cfg(unix)]
    let _ = std::fs::remove_file(socket);
    #[cfg(windows)]
    let _ = socket;
    result
}
