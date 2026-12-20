//! Engine host for Nano in Rust: the same Unix-socket protocol as `python -m cadence.host.server`
//! (cadence/host/protocol.py), so EngineManager can launch and hot-swap it like the Python host.
//!
//! cadence-engine-host --socket PATH --engine-id ID --model DIR [--license SPDX]
//!
//! Wire format: 4-byte big-endian header length, UTF-8 JSON header, then header["payload_bytes"] bytes.
//! Ops: info, warm, transcribe (payload: little-endian f32 PCM, 16 kHz mono), shutdown.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use cadence_nano::model::{Nano, LANGUAGES};
use mlx_rs::Dtype;
use serde_json::{json, Value};

const MAX_HEADER: usize = 1 << 20;
const MAX_PAYLOAD: usize = 64 << 20;
const MLX_CACHE_LIMIT_BYTES: usize = 32 << 20;
const IDLE_CACHE_FLUSH: Duration = Duration::from_secs(15);

#[derive(Debug, PartialEq, Eq)]
struct Args {
    socket: String,
    engine_id: String,
    model: String,
    license: String,
    fast_wake: bool,
}

fn args() -> Result<Args> {
    parse_args(std::env::args().skip(1))
}

fn parse_args(mut a: impl Iterator<Item = String>) -> Result<Args> {
    let (mut socket, mut engine_id, mut model, mut license, mut fast_wake) =
        (None, None, None, String::new(), false);
    while let Some(k) = a.next() {
        if k == "--fast-wake" {
            fast_wake = true;
            continue;
        }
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
        fast_wake,
    })
}

fn recv_rest<R: Read>(conn: &mut R, first_byte: u8) -> std::io::Result<(Value, Vec<u8>)> {
    let mut n = [first_byte, 0, 0, 0];
    conn.read_exact(&mut n[1..])?;
    let n = u32::from_be_bytes(n) as usize;
    if n > MAX_HEADER {
        return Err(std::io::Error::other("header too large"));
    }
    let mut header = vec![0u8; n];
    conn.read_exact(&mut header)?;
    let header: Value = serde_json::from_slice(&header).map_err(std::io::Error::other)?;
    let payload_len = usize::try_from(header["payload_bytes"].as_u64().unwrap_or(0))
        .map_err(|_| std::io::Error::other("payload too large"))?;
    if payload_len > MAX_PAYLOAD {
        return Err(std::io::Error::other("payload too large"));
    }
    let mut payload = vec![0u8; payload_len];
    conn.read_exact(&mut payload)?;
    Ok((header, payload))
}

#[cfg(test)]
fn recv<R: Read>(conn: &mut R) -> std::io::Result<(Value, Vec<u8>)> {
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

fn recv_with_idle(conn: &mut UnixStream, timeout: Duration) -> std::io::Result<RecvStatus> {
    conn.set_read_timeout(Some(timeout))?;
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

fn send<W: Write>(conn: &mut W, mut header: Value) -> std::io::Result<()> {
    header["payload_bytes"] = json!(0);
    let raw = serde_json::to_vec(&header)?;
    conn.write_all(&(raw.len() as u32).to_be_bytes())?;
    conn.write_all(&raw)
}

fn emit_progress_to<W: Write>(out: &mut W, pct: u8, label: &str) -> std::io::Result<()> {
    writeln!(out, "PROGRESS {pct} {label}")?;
    out.flush()
}

fn emit_progress(pct: u8, label: &str) -> std::io::Result<()> {
    emit_progress_to(&mut std::io::stdout().lock(), pct, label)
}

/// Ramps GPU clocks with the 12x [1024, 1024] matmul pass from examples/idle.rs.
fn warm_gpu(dtype: Dtype) -> Result<f64> {
    let t = Instant::now();
    let w = mlx_rs::ops::ones::<f32>(&[1024, 1024])?.as_dtype(dtype)?;
    let mut x = w.clone();
    for _ in 0..12 {
        x = x.matmul(&w)?;
        x.eval()?;
    }
    Ok(t.elapsed().as_secs_f64())
}

fn format_reply(result: std::result::Result<Value, EngineError>) -> Value {
    match result {
        Ok(mut r) => {
            r["ok"] = json!(true);
            r
        }
        Err(EngineError(kind, message)) => json!({"ok": false, "error": {"type": kind, "message": message}}),
    }
}

fn handle_warm(dtype: Dtype) -> std::result::Result<Value, EngineError> {
    warm_gpu(dtype)
        .map(|latency_s| json!({"warmed": true, "latency_s": latency_s}))
        .map_err(|e| EngineError("RuntimeError", format!("{e:#}")))
}

fn parse_vocabulary_hints(header: &Value) -> Vec<String> {
    header["hints"]["vocabulary"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.chars().count() <= 48 && !s.chars().any(char::is_control))
                .take(64)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

fn hints_used_list(vocab_used: bool) -> Vec<&'static str> {
    if vocab_used {
        vec!["transcript_mode", "vocabulary"]
    } else {
        vec!["transcript_mode"]
    }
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
        if !payload.len().is_multiple_of(4) {
            return Err(EngineError("ValueError", "audio payload is not whole float32 samples".into()));
        }
        let audio: Vec<f32> = payload.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        let transcript = |text: String, latency: f64, used: Vec<&str>| {
            json!({"text": text, "language": language, "engine_id": self.a.engine_id, "latency_s": latency,
                   "words": null, "hints_used": used})
        };
        if audio.iter().all(|x| *x == 0.0) {
            return Ok(transcript(String::new(), 0.0, vec![]));
        }
        let mode = header["hints"]["transcript_mode"].as_str().unwrap_or("clean"); // Hints() default
        let vocab = parse_vocabulary_hints(header);
        let t = Instant::now();
        let (out, vocab_used) = self
            .nano
            .transcribe_with_hints_checked(&audio, language, mode, &vocab)
            .map_err(|e| EngineError("RuntimeError", format!("{e:#}")))?;
        Ok(transcript(out.text.trim().to_string(), t.elapsed().as_secs_f64(), hints_used_list(vocab_used)))
    }

    fn handle(&self, header: &Value, payload: &[u8]) -> Value {
        let result = match header["op"].as_str() {
            Some("info") => Ok(json!({"info": self.info()})),
            Some("warm") => handle_warm(self.nano.dtype),
            Some("transcribe") => self.transcribe(header, payload).map(|t| json!({"transcript": t})),
            op => Err(EngineError("ValueError", format!("unknown op {op:?}"))),
        };
        format_reply(result)
    }
}

/// Serves one client at a time until a shutdown request, flushing MLX scratch cache when idle.
fn serve(engine: &Engine, listener: &UnixListener) -> Result<()> {
    let mut dirty_cache = false;
    loop {
        let (mut conn, _) = listener.accept()?;
        loop {
            match recv_with_idle(&mut conn, IDLE_CACHE_FLUSH) {
                Ok(RecvStatus::Frame(header, payload)) => {
                    if header["op"] == "shutdown" {
                        let _ = send(&mut conn, json!({"ok": true}));
                        return Ok(());
                    }
                    if header["op"] == "transcribe" {
                        dirty_cache = true;
                    }
                    if send(&mut conn, engine.handle(&header, &payload)).is_err() {
                        break;
                    }
                }
                Ok(RecvStatus::IdleTimeout) => {
                    if dirty_cache {
                        let _ = mlx_rs::memory::clear_cache();
                        dirty_cache = false;
                    }
                }
                Ok(RecvStatus::Eof) | Err(_) => break,
            }
        }
    }
}

fn main() -> Result<()> {
    let a = args()?;
    // Exit when the parent dies without shutting us down (crash, SIGKILL, dev restarts): we get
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
    emit_progress(15, "loading model weights")?;
    // A load failure exits non-zero with the error on stderr, before READY.
    let nano = Nano::load(&a.model).with_context(|| format!("loading {}", a.model))?;
    // Cap MLX's buffer recycling pool so long utterances don't pin 50-150 MB of scratch buffers.
    let cache_limit = nano.cache_limit_bytes.unwrap_or(MLX_CACHE_LIMIT_BYTES);
    let _ = mlx_rs::memory::set_cache_limit(cache_limit);
    emit_progress(55, "initializing metal kernels")?;
    if !a.fast_wake {
        // Warm Metal inference + matmul kernels before READY (1 s exercises T > 8 encoder kernels).
        nano.transcribe(&vec![0.0f32; 16000], Some("en"), "clean")
            .with_context(|| format!("warming {}", a.model))?;
    }
    warm_gpu(nano.dtype).context("warming gpu clocks")?;
    mlx_rs::memory::clear_cache().context("clearing warmup cache")?;
    let listener = UnixListener::bind(&a.socket).with_context(|| format!("binding {}", a.socket))?;
    emit_progress(95, "finalizing engine")?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn frame(header: &Value, payload: &[u8]) -> Vec<u8> {
        let mut h = header.clone();
        h["payload_bytes"] = json!(payload.len());
        let raw = serde_json::to_vec(&h).unwrap();
        let mut out = (raw.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(&raw);
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn wire_roundtrip_and_limits() {
        let wire = frame(&json!({"op": "warm"}), &[]);
        let (hdr, payload) = recv(&mut Cursor::new(wire)).unwrap();
        assert_eq!(hdr["op"], "warm");
        assert_eq!(hdr["payload_bytes"], 0);
        assert!(payload.is_empty());

        let mut sent = Vec::new();
        send(&mut sent, json!({"ok": true, "warmed": true, "latency_s": 0.01})).unwrap();
        let (reply, reply_payload) = recv(&mut Cursor::new(sent)).unwrap();
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["warmed"], true);
        assert_eq!(reply["payload_bytes"], 0);
        assert!(reply_payload.is_empty());

        let huge_hdr = ((MAX_HEADER as u32) + 1).to_be_bytes().to_vec();
        assert!(recv(&mut Cursor::new(huge_hdr)).is_err());

        let huge_payload = frame(&json!({"op": "transcribe"}), &[]);
        let mut bad = serde_json::from_slice::<Value>(&huge_payload[4..]).unwrap();
        bad["payload_bytes"] = json!((MAX_PAYLOAD as u64) + 1);
        let raw = serde_json::to_vec(&bad).unwrap();
        let mut bad_wire = (raw.len() as u32).to_be_bytes().to_vec();
        bad_wire.extend_from_slice(&raw);
        assert!(recv(&mut Cursor::new(bad_wire)).is_err());
    }

    #[test]
    fn warm_op_matches_contract() {
        let reply = format_reply(handle_warm(Dtype::Bfloat16));
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["warmed"], true);
        assert!(reply["latency_s"].as_f64().is_some_and(|s| s >= 0.0));

        let mut wire = Vec::new();
        send(&mut wire, reply).unwrap();
        let (parsed, _) = recv(&mut Cursor::new(wire)).unwrap();
        assert_eq!(parsed["payload_bytes"], 0);
        assert_eq!(parsed["warmed"], true);
    }

    #[test]
    fn progress_lines_format() {
        let mut buf = Vec::new();
        emit_progress_to(&mut buf, 15, "loading model weights").unwrap();
        emit_progress_to(&mut buf, 55, "initializing metal kernels").unwrap();
        emit_progress_to(&mut buf, 95, "finalizing engine").unwrap();
        assert_eq!(
            String::from_utf8(buf).unwrap(),
            "PROGRESS 15 loading model weights\nPROGRESS 55 initializing metal kernels\nPROGRESS 95 finalizing engine\n"
        );
    }

    #[test]
    fn parse_args_supports_fast_wake_flag() {
        let parsed = parse_args(
            ["--socket", "/tmp/s", "--engine-id", "nano-q4", "--fast-wake", "--model", "m", "--license", "Apache-2.0"]
                .into_iter()
                .map(String::from),
        )
        .unwrap();
        assert_eq!(
            parsed,
            Args {
                socket: "/tmp/s".into(),
                engine_id: "nano-q4".into(),
                model: "m".into(),
                license: "Apache-2.0".into(),
                fast_wake: true,
            }
        );
    }

    #[test]
    fn recv_with_idle_returns_timeout_then_reads_frame() {
        let (client, mut server) = UnixStream::pair().unwrap();
        assert!(matches!(
            recv_with_idle(&mut server, Duration::from_millis(25)).unwrap(),
            RecvStatus::IdleTimeout
        ));
        let wire = frame(&json!({"op": "warm"}), &[]);
        (&client).write_all(&wire).unwrap();
        match recv_with_idle(&mut server, Duration::from_millis(200)).unwrap() {
            RecvStatus::Frame(hdr, payload) => {
                assert_eq!(hdr["op"], "warm");
                assert!(payload.is_empty());
            }
            other => panic!("expected Frame, got {other:?}"),
        }
    }

    #[test]
    fn vocabulary_hints_parsing_and_hints_used_reporting() {
        assert!(parse_vocabulary_hints(&json!({"op": "transcribe", "hints": null})).is_empty());
        assert!(parse_vocabulary_hints(&json!({"op": "transcribe", "hints": {"vocabulary": []}})).is_empty());
        assert!(parse_vocabulary_hints(&json!({"op": "transcribe", "hints": {"vocabulary": ["  ", "\n", 42]}})).is_empty());
        assert_eq!(
            parse_vocabulary_hints(&json!({
                "op": "transcribe",
                "hints": {"vocabulary": ["  Siobhan ", "cadence.dev", "", "bad\nterm", "x".repeat(49)]}
            })),
            vec!["Siobhan", "cadence.dev"]
        );
        assert_eq!(hints_used_list(false), vec!["transcript_mode"]);
        assert_eq!(hints_used_list(true), vec!["transcript_mode", "vocabulary"]);
    }
}
