//! Engine host for Nano in Rust: the same Unix-socket protocol as `python -m cadence.host.server`
//! (cadence/host/protocol.py), so EngineManager can launch and hot-swap it like the Python host.
//!
//! cadence-engine-host --socket PATH --engine-id ID --model DIR [--license SPDX]
//!
//! Wire format: 4-byte big-endian header length, UTF-8 JSON header, then header["payload_bytes"] bytes.
//! Ops: info, transcribe (payload: little-endian f32 PCM, 16 kHz mono), shutdown.

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::Instant;

use anyhow::{bail, Context, Result};
use cadence_nano::model::{Nano, LANGUAGES};
use serde_json::{json, Value};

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

fn recv(conn: &mut UnixStream) -> std::io::Result<(Value, Vec<u8>)> {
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

fn send(conn: &mut UnixStream, mut header: Value) -> std::io::Result<()> {
    header["payload_bytes"] = json!(0);
    let raw = serde_json::to_vec(&header)?;
    conn.write_all(&(raw.len() as u32).to_be_bytes())?;
    conn.write_all(&raw)
}

/// An engine error, reported with the Python exception name the client expects.
struct EngineError(&'static str, String);

struct Engine {
    nano: Nano,
    a: Args,
}

impl Engine {
    fn info(&self) -> Value {
        let mut langs = LANGUAGES.to_vec();
        langs.sort();
        json!({"id": self.a.engine_id, "family": "cohere", "model": self.a.model, "license": self.a.license,
               "disk_bytes": null,
               "capabilities": {"languages": langs, "auto_language": true, "hotwords": false,
                                "streaming": false, "word_timestamps": false}})
    }

    /// Mirrors CohereEngine.transcribe in cadence/asr/adapters.py.
    fn transcribe(&self, header: &Value, payload: &[u8]) -> Result<Value, EngineError> {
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
        let mode = header["hints"]["transcript_mode"].as_str().unwrap_or("clean"); // Hints() default
        let t = Instant::now();
        let out = self.nano.transcribe(&audio, language, mode).map_err(|e| EngineError("RuntimeError", format!("{e:#}")))?;
        Ok(transcript(out.text.trim().to_string(), t.elapsed().as_secs_f64(), vec!["transcript_mode"]))
    }

    fn handle(&self, header: &Value, payload: &[u8]) -> Value {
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
fn serve(engine: &Engine, listener: &UnixListener) -> Result<()> {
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
    }
}

fn main() -> Result<()> {
    let a = args()?;
    // Exit when the parent dies without shutting us down (crash, SIGKILL, `tauri dev` restarts): we get
    // reparented, so the parent id changes. Otherwise the model's memory stays held by an orphan.
    let parent = std::os::unix::process::parent_id();
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
        if std::os::unix::process::parent_id() != parent {
            std::process::exit(0);
        }
    });
    // Bundled macOS .app stores mlx.metallib in Contents/Resources/ (Contents/MacOS/ may only hold Mach-O binaries).
    if let Ok(exe) = std::env::current_exe() {
        if let Some(metallib) = exe.parent().map(|d| d.join("../Resources/mlx.metallib")).filter(|p| p.exists()) {
            if let Some(s) = metallib.to_str() {
                let _ = mlx_rs::metal::set_metallib_path(s);
            }
        }
    }
    // A load failure exits non-zero with the error on stderr, before READY.
    let nano = Nano::load(&a.model).with_context(|| format!("loading {}", a.model))?;
    let listener = UnixListener::bind(&a.socket).with_context(|| format!("binding {}", a.socket))?;
    // shortcut: nothing else here writes to stdout, so unlike the Python host we don't redirect fd 1 after READY;
    // do it if a dependency ever starts printing there (the parent stops reading the pipe).
    println!("READY");
    std::io::stdout().flush()?;
    let socket = a.socket.clone();
    let engine = Engine { nano, a };
    let result = serve(&engine, &listener);
    let _ = std::fs::remove_file(socket);
    result
}
