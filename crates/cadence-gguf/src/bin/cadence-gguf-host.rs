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
//! Ops: info, warm, transcribe (payload: little-endian f32 PCM, 16 kHz mono), shutdown.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use transcribe_cpp::{
    Backend, KvType, Model, ModelOptions, RunOptions, Session, SessionOptions, TimestampKind, TranscriptStyle,
};

#[cfg(unix)]
use std::os::unix::net::UnixListener as Listener;
#[cfg(windows)]
use std::net::TcpListener as Listener;

/// The model's 14 languages (the same list as crates/cadence-nano).
const LANGUAGES: [&str; 14] = ["ar", "de", "el", "en", "es", "fr", "it", "ja", "ko", "nl", "pl", "pt", "vi", "zh"];
const MAX_HEADER: usize = 1 << 20;
const MAX_PAYLOAD: usize = 64 << 20;
const MIN_SAMPLES: usize = 320;

/// Physical performance-core count on macOS (avoiding E-core stragglers), or logical CPU count elsewhere.
fn perf_cores() -> i32 {
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn sysctlbyname(
                name: *const std::ffi::c_char,
                oldp: *mut std::ffi::c_void,
                oldlenp: *mut usize,
                newp: *const std::ffi::c_void,
                newlen: usize,
            ) -> std::ffi::c_int;
        }
        let mut n: i32 = 0;
        let mut len = std::mem::size_of::<i32>();
        let ok = unsafe {
            sysctlbyname(
                b"hw.perflevel0.logicalcpu\0".as_ptr().cast(),
                (&raw mut n).cast(),
                &raw mut len,
                std::ptr::null(),
                0,
            )
        };
        if ok == 0 && n > 0 {
            return n;
        }
    }
    std::thread::available_parallelism().map(|n| n.get() as i32).unwrap_or(4).max(1)
}

#[derive(Debug, PartialEq, Eq)]
struct Args {
    socket: String,
    engine_id: String,
    model: String,
    license: String,
}

fn args() -> Result<Args> {
    parse_args(std::env::args().skip(1))
}

fn parse_args(mut a: impl Iterator<Item = String>) -> Result<Args> {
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
    let payload_bytes = match header.get("payload_bytes") {
        None | Some(Value::Null) => 0,
        Some(v) => v.as_u64().ok_or_else(|| std::io::Error::other("invalid payload_bytes"))?,
    };
    if payload_bytes > MAX_PAYLOAD as u64 {
        return Err(std::io::Error::other("payload too large"));
    }
    let mut payload = vec![0u8; payload_bytes as usize];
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
#[derive(Debug, PartialEq, Eq)]
struct EngineError(&'static str, String);

fn transcribe_with(
    engine_id: &str,
    header: &Value,
    payload: &[u8],
    run: impl FnOnce(&[f32], &RunOptions) -> std::result::Result<String, String>,
) -> std::result::Result<Value, EngineError> {
    let language = header["language"].as_str();
    if let Some(l) = language {
        if !LANGUAGES.contains(&l) {
            return Err(EngineError("UnsupportedLanguage", format!("{engine_id} does not support {l:?}")));
        }
    }
    if payload.len() % 4 != 0 {
        return Err(EngineError("ValueError", "audio payload is not whole float32 samples".into()));
    }
    let transcript = |text: String, latency: f64, used: Vec<&str>| {
        json!({"text": text, "language": language, "engine_id": engine_id, "latency_s": latency,
               "words": null, "hints_used": used})
    };
    // transcribe.cpp rejects < 2 * fe_hop_length (320 samples / 20 ms) with TRANSCRIBE_ERR_INVALID_ARG.
    if payload.len() < MIN_SAMPLES * 4 {
        return Ok(transcript(String::new(), 0.0, vec![]));
    }
    let audio: Vec<f32> = payload.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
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
    let text = run(&audio, &opts).map_err(|e| EngineError("RuntimeError", e))?;
    Ok(transcript(text.trim().to_string(), t.elapsed().as_secs_f64(), vec!["transcript_mode"]))
}

fn handle_with(
    info: impl FnOnce() -> Value,
    transcribe: impl FnOnce(&Value, &[u8]) -> std::result::Result<Value, EngineError>,
    header: &Value,
    payload: &[u8],
) -> Value {
    let result = match header["op"].as_str() {
        Some("info") => Ok(json!({"info": info()})),
        Some("warm") => Ok(json!({"warmed": false, "latency_s": 0.0})),
        Some("transcribe") => transcribe(header, payload).map(|t| json!({"transcript": t})),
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
    fn transcribe(&mut self, header: &Value, payload: &[u8]) -> std::result::Result<Value, EngineError> {
        let session = &mut self.session;
        transcribe_with(&self.a.engine_id, header, payload, |audio, opts| {
            session.run(audio, opts).map(|out| out.text).map_err(|e| e.to_string())
        })
    }

    fn handle(&mut self, header: &Value, payload: &[u8]) -> Value {
        let info = self.info();
        handle_with(|| info, |h, p| self.transcribe(h, p), header, payload)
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
    let session = model.session_with(&SessionOptions {
        kv_type: KvType::F16,
        n_ctx: 1024,
        n_threads: perf_cores(),
    })?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn frame(header: &Value, payload: &[u8]) -> Vec<u8> {
        let raw = serde_json::to_vec(header).unwrap();
        let mut buf = (raw.len() as u32).to_be_bytes().to_vec();
        buf.extend_from_slice(&raw);
        buf.extend_from_slice(payload);
        buf
    }

    #[test]
    fn perf_cores_returns_positive_count() {
        let cores = perf_cores();
        assert!(cores >= 1);
        let logical = std::thread::available_parallelism().map(|n| n.get() as i32).unwrap_or(cores);
        assert!(cores <= logical);
    }

    #[test]
    fn short_audio_guard_skips_session_below_320_samples() {
        let header = json!({"op": "transcribe", "language": "en"});
        for n_samples in [0usize, 1, 319] {
            let payload = vec![0u8; n_samples * 4];
            let res = transcribe_with("gguf-test", &header, &payload, |_, _| {
                panic!("session should not run for {n_samples} samples");
            })
            .unwrap();
            assert_eq!(res["text"], "");
            assert_eq!(res["language"], "en");
            assert_eq!(res["latency_s"], 0.0);
            assert_eq!(res["hints_used"], json!([]));
        }

        let payload_320 = vec![0u8; 320 * 4];
        let mut called = false;
        let res = transcribe_with("gguf-test", &header, &payload_320, |audio, opts| {
            called = true;
            assert_eq!(audio.len(), 320);
            assert_eq!(opts.language.as_deref(), Some("en"));
            Ok(" hello ".into())
        })
        .unwrap();
        assert!(called);
        assert_eq!(res["text"], "hello");
        assert_eq!(res["hints_used"], json!(["transcript_mode"]));
    }

    #[test]
    fn unsupported_language_and_bad_payload_return_expected_errors() {
        let bad_lang = json!({"op": "transcribe", "language": "xx"});
        let err = transcribe_with("gguf-test", &bad_lang, &[], |_, _| unreachable!()).unwrap_err();
        assert_eq!(err.0, "UnsupportedLanguage");

        let ok_lang = json!({"op": "transcribe", "language": "en"});
        let err = transcribe_with("gguf-test", &ok_lang, &[1, 2, 3], |_, _| unreachable!()).unwrap_err();
        assert_eq!(err.0, "ValueError");
    }

    #[test]
    fn warm_rpc_and_framing_roundtrip() {
        let resp = handle_with(
            || unreachable!(),
            |_, _| unreachable!(),
            &json!({"op": "warm", "payload_bytes": 0}),
            &[],
        );
        let mut wire = Vec::new();
        send(&mut wire, resp).unwrap();
        let (decoded, payload) = recv(&mut Cursor::new(wire)).unwrap();
        assert!(payload.is_empty());
        assert_eq!(decoded["ok"], true);
        assert_eq!(decoded["warmed"], false);
        assert_eq!(decoded["latency_s"], 0.0);
        assert_eq!(decoded["payload_bytes"], 0);
    }

    #[test]
    fn recv_rejects_oversized_header_and_payload() {
        let too_big_header = ((MAX_HEADER as u32) + 1).to_be_bytes();
        let err = recv(&mut Cursor::new(too_big_header)).unwrap_err();
        assert!(err.to_string().contains("header too large"));

        let huge_payload = frame(&json!({"op": "transcribe", "payload_bytes": MAX_PAYLOAD + 1}), &[]);
        let err = recv(&mut Cursor::new(huge_payload)).unwrap_err();
        assert!(err.to_string().contains("payload too large"));

        let negative_payload = frame(&json!({"op": "transcribe", "payload_bytes": -1}), &[]);
        let err = recv(&mut Cursor::new(negative_payload)).unwrap_err();
        assert!(err.to_string().contains("invalid payload_bytes"));
    }

    #[test]
    fn parse_args_and_gguf_path_behavior() {
        let parsed = parse_args(
            ["--socket", "/tmp/s.sock", "--engine-id", "cohere-gguf", "--model", "m.gguf", "--license", "MIT"]
                .into_iter()
                .map(String::from),
        )
        .unwrap();
        assert_eq!(
            parsed,
            Args {
                socket: "/tmp/s.sock".into(),
                engine_id: "cohere-gguf".into(),
                model: "m.gguf".into(),
                license: "MIT".into(),
            }
        );

        assert!(parse_args(["--socket", "/tmp/s"].into_iter().map(String::from)).is_err());
        assert!(parse_args(["--unknown", "1"].into_iter().map(String::from)).is_err());
        assert!(parse_args(["--socket"].into_iter().map(String::from)).is_err());

        let dir = std::env::temp_dir().join(format!("cadence-gguf-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(gguf_path(dir.to_str().unwrap()).is_err());
        let file = dir.join("model.gguf");
        std::fs::write(&file, b"gguf").unwrap();
        assert_eq!(gguf_path(dir.to_str().unwrap()).unwrap(), file);
        std::fs::write(dir.join("other.gguf"), b"gguf").unwrap();
        assert!(gguf_path(dir.to_str().unwrap()).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
