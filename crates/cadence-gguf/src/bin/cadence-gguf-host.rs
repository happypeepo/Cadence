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

use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use transcribe_cpp::{
    Backend, KvType, Model, ModelOptions, RunOptions, Session, SessionOptions, TimestampKind, TranscriptStyle,
};

#[cfg(unix)]
use std::os::unix::net::{UnixListener as Listener, UnixStream as Stream};
#[cfg(windows)]
use std::net::{TcpListener as Listener, TcpStream as Stream};

/// The model's 14 languages (the same list as crates/cadence-nano).
const LANGUAGES: [&str; 14] = ["ar", "de", "el", "en", "es", "fr", "it", "ja", "ko", "nl", "pl", "pt", "vi", "zh"];
const MAX_HEADER: usize = 1 << 20;
const MAX_PAYLOAD: usize = 64 << 20;
const MIN_SAMPLES: usize = 320;
const DEFAULT_IDLE_SESSION_DROP_SECS: u64 = 30;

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
                c"hw.perflevel0.logicalcpu".as_ptr(),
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

fn recv_rest(conn: &mut impl Read, first_byte: u8) -> std::io::Result<(Value, Vec<u8>)> {
    let mut n = [first_byte, 0, 0, 0];
    conn.read_exact(&mut n[1..])?;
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

#[cfg(test)]
fn recv(conn: &mut impl Read) -> std::io::Result<(Value, Vec<u8>)> {
    let mut first = [0u8; 1];
    conn.read_exact(&mut first)?;
    recv_rest(conn, first[0])
}

#[derive(Debug)]
enum RecvStatus {
    Frame(Value, Vec<u8>),
    IdleTimeout,
    Eof,
}

fn recv_with_idle(conn: &mut Stream, timeout: Option<Duration>) -> std::io::Result<RecvStatus> {
    conn.set_read_timeout(timeout)?;
    let mut first = [0u8; 1];
    loop {
        match conn.read(&mut first) {
            Ok(0) => return Ok(RecvStatus::Eof),
            Ok(_) => {
                conn.set_read_timeout(None)?;
                let (h, p) = recv_rest(conn, first[0])?;
                return Ok(RecvStatus::Frame(h, p));
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return Ok(RecvStatus::IdleTimeout);
            }
            Err(e) => return Err(e),
        }
    }
}

fn idle_drop_timeout() -> Option<Duration> {
    let secs = std::env::var("CADENCE_GGUF_IDLE_DROP_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(DEFAULT_IDLE_SESSION_DROP_SECS);
    (secs > 0).then(|| Duration::from_secs(secs))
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
    if !payload.len().is_multiple_of(4) {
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
    if audio.iter().all(|x| *x == 0.0) {
        return Ok(transcript(String::new(), 0.0, vec![]));
    }
    // Hints() default is "clean", as in the MLX host.
    // hints.vocabulary is accepted on the wire for protocol parity, but transcribe-cpp 0.6.0
    // does not support it for cohere_v2: arch/cohere_v2/capabilities.cpp:21-23 omits
    // TRANSCRIBE_FEATURE_VOCABULARY and arch/cohere_v2/model.cpp:1049-1060 reads dg.argmax
    // directly with no logit/bias callback. Keep hints_used strictly honest.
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
    warm: impl FnOnce() -> std::result::Result<(bool, f64), EngineError>,
    transcribe: impl FnOnce(&Value, &[u8]) -> std::result::Result<Value, EngineError>,
    header: &Value,
    payload: &[u8],
) -> Value {
    let result = match header["op"].as_str() {
        Some("info") => Ok(json!({"info": info()})),
        Some("warm") => warm().map(|(warmed, latency_s)| json!({"warmed": warmed, "latency_s": latency_s})),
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
    model: Model,
    session: Option<Session>,
    model_path: PathBuf,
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

    fn ensure_session(&mut self) -> Result<&mut Session> {
        if self.session.is_none() {
            let sess = self.model.session_with(&SessionOptions {
                kv_type: KvType::F16,
                n_ctx: 1024,
                n_threads: perf_cores(),
            })?;
            self.session = Some(sess);
        }
        Ok(self.session.as_mut().expect("session initialized"))
    }

    fn drop_idle_session(&mut self) {
        if self.session.take().is_some() {
            #[cfg(target_os = "linux")]
            {
                use std::os::unix::io::AsRawFd;
                if let Ok(file) = std::fs::File::open(&self.model_path) {
                    unsafe {
                        libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED);
                    }
                }
            }
            #[cfg(not(target_os = "linux"))]
            let _ = &self.model_path;
        }
    }

    fn warm(&mut self) -> std::result::Result<(bool, f64), EngineError> {
        if self.session.is_some() {
            return Ok((false, 0.0));
        }
        let t = Instant::now();
        self.ensure_session()
            .map_err(|e| EngineError("RuntimeError", format!("{e:#}")))?;
        Ok((true, t.elapsed().as_secs_f64()))
    }

    /// Mirrors the MLX host (crates/cadence-nano/src/bin/cadence-engine-host.rs).
    fn transcribe(&mut self, header: &Value, payload: &[u8]) -> std::result::Result<Value, EngineError> {
        let engine_id = self.a.engine_id.clone();
        if payload.len() < MIN_SAMPLES * 4 {
            return transcribe_with(&engine_id, header, payload, |_, _| unreachable!());
        }
        let session = self
            .ensure_session()
            .map_err(|e| EngineError("RuntimeError", format!("{e:#}")))?;
        transcribe_with(&engine_id, header, payload, |audio, opts| {
            session.run(audio, opts).map(|out| out.text).map_err(|e| e.to_string())
        })
    }

    fn handle(&mut self, header: &Value, payload: &[u8]) -> Value {
        let info = self.info();
        match header["op"].as_str() {
            Some("info") => handle_with(|| info, || unreachable!(), |_, _| unreachable!(), header, payload),
            Some("warm") => {
                let res = self.warm();
                handle_with(|| info, || res, |_, _| unreachable!(), header, payload)
            }
            _ => {
                let res = self.transcribe(header, payload);
                handle_with(|| info, || unreachable!(), |_, _| res, header, payload)
            }
        }
    }
}

/// Serves one client at a time until a shutdown request, dropping idle compute session buffers.
fn serve(engine: &mut Engine, listener: &Listener, idle_timeout: Option<Duration>) -> Result<()> {
    loop {
        let (mut conn, _) = listener.accept()?;
        loop {
            match recv_with_idle(&mut conn, idle_timeout) {
                Ok(RecvStatus::Frame(header, payload)) => {
                    if header["op"] == "shutdown" {
                        let _ = send(&mut conn, json!({"ok": true}));
                        return Ok(());
                    }
                    if send(&mut conn, engine.handle(&header, &payload)).is_err() {
                        break;
                    }
                }
                Ok(RecvStatus::IdleTimeout) => {
                    engine.drop_idle_session();
                }
                Ok(RecvStatus::Eof) | Err(_) => break,
            }
        }
        engine.drop_idle_session();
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
    // shortcut: on Apple Silicon macOS builds, transcribe-cpp compiles the metal feature so Model::load_with
    // initializes embedded Metal shaders even when CADENCE_GGUF_BACKEND=cpu; Windows/Linux builds omit Metal.
    let backend = match std::env::var("CADENCE_GGUF_BACKEND").as_deref() {
        Ok("cpu") => Backend::Cpu,
        _ => Backend::Auto,
    };
    let model = Model::load_with(&path, &ModelOptions { backend, ..Default::default() })
        .with_context(|| format!("loading {}", path.display()))?;
    let session = Some(model.session_with(&SessionOptions {
        kv_type: KvType::F16,
        n_ctx: 1024,
        n_threads: perf_cores(),
    })?);
    let listener = Listener::bind(&a.socket).with_context(|| format!("binding {}", a.socket))?;
    // stdout carries only READY; transcribe.cpp logs go to stderr.
    println!("READY");
    std::io::stdout().flush()?;
    let socket = a.socket.clone();
    let backend = model.backend();
    let mut engine = Engine { model, session, model_path: path, backend, a };
    let result = serve(&mut engine, &listener, idle_drop_timeout());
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
    fn short_audio_and_digital_silence_skip_inference_but_quiet_audio_passes() {
        let header = json!({"op": "transcribe", "language": "en"});
        for n_samples in [0usize, 1, 319, 320, 4000, 8000, 24000] {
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

        let payload_320 = 0.00001_f32.to_le_bytes().repeat(320);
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
    fn vocabulary_hints_accepted_without_claiming_support() {
        let header = json!({
            "op": "transcribe",
            "language": "en",
            "hints": {"transcript_mode": "clean", "vocabulary": ["Siobhan", "cadence.dev"]}
        });
        let payload = 0.001_f32.to_le_bytes().repeat(320);
        let res = transcribe_with("gguf-test", &header, &payload, |_, _| Ok("Siobhan".into())).unwrap();
        assert_eq!(res["text"], "Siobhan");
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
            || Ok((false, 0.0)),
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

    #[cfg(unix)]
    #[test]
    fn recv_with_idle_times_out_and_recovers_for_next_frame() {
        let (client, mut server) = Stream::pair().unwrap();
        assert!(matches!(
            recv_with_idle(&mut server, Some(Duration::from_millis(25))).unwrap(),
            RecvStatus::IdleTimeout
        ));
        let wire = frame(&json!({"op": "warm", "payload_bytes": 0}), &[]);
        (&client).write_all(&wire).unwrap();
        match recv_with_idle(&mut server, Some(Duration::from_millis(200))).unwrap() {
            RecvStatus::Frame(hdr, payload) => {
                assert_eq!(hdr["op"], "warm");
                assert!(payload.is_empty());
            }
            other => panic!("expected Frame, got {other:?}"),
        }
    }
}
