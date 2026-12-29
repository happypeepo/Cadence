//! Engine host for GGUF models (Cohere Transcribe 2 Nano, Whisper, Parakeet) on transcribe.cpp (ggml):
//! the same protocol as `cadence-engine-host` (crates/cadence-nano) and `python -m cadence.host.server`
//! (cadence/host/protocol.py), building and running on macOS, Windows, and Linux.
//!
//! cadence-gguf-host --socket ADDR --engine-id ID --model PATH [--license SPDX]
//!
//! ADDR is a Unix socket path, except on Windows, where it is a loopback TCP address (127.0.0.1:PORT):
//! Rust's std has no Unix sockets there. PATH is a .gguf file or a directory holding exactly one.
//! CADENCE_GGUF_BACKEND selects the ggml backend (auto, cpu, metal, vulkan, cuda, rocm).
//!
//! Wire format: 4-byte big-endian header length, UTF-8 JSON header, then header["payload_bytes"] bytes.
//! Ops: info, warm, transcribe (payload: little-endian f32 PCM, 16 kHz mono), shutdown.

use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use transcribe_cpp::{
    backend_available, Backend, Feature, KvType, Model, ModelOptions, RunOptions, Session, SessionOptions,
    TimestampKind, TranscriptStyle,
};

#[cfg(unix)]
use std::os::unix::net::{UnixListener as Listener, UnixStream as Stream};
#[cfg(windows)]
use std::net::{TcpListener as Listener, TcpStream as Stream};

/// Fallback language list for Cohere Transcribe 2 Nano (same 14 languages as crates/cadence-nano).
const COHERE_LANGUAGES: [&str; 14] = [
    "ar", "de", "el", "en", "es", "fr", "it", "ja", "ko", "nl", "pl", "pt", "vi", "zh",
];
const MAX_HEADER: usize = 1 << 20;
const MAX_PAYLOAD: usize = 64 << 20;
const MIN_SAMPLES: usize = 320;
const DEFAULT_IDLE_SESSION_DROP_SECS: u64 = 30;
const MAX_VOCAB_TERMS: usize = 64;
const MAX_VOCAB_TERM_CHARS: usize = 48;
const MAX_PHRASE_WORDS: usize = 4;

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

/// Parses `CADENCE_GGUF_BACKEND` (`auto`, `cpu`, `metal`, `vulkan`, `cuda`, `rocm`).
fn parse_backend_request(raw: Option<&str>) -> Result<Backend> {
    match raw.map(str::trim).filter(|s| !s.is_empty()).map(str::to_ascii_lowercase).as_deref() {
        None | Some("auto") => Ok(Backend::Auto),
        Some("cpu") => Ok(Backend::Cpu),
        Some("metal") => Ok(Backend::Metal),
        Some("vulkan") => Ok(Backend::Vulkan),
        Some("cuda") => Ok(Backend::Cuda),
        Some("rocm") => Ok(Backend::Rocm),
        Some(other) => bail!("unknown CADENCE_GGUF_BACKEND {other:?} (expected auto, cpu, metal, vulkan, cuda, rocm)"),
    }
}

/// Backends compiled into this host binary in priority order.
fn compiled_backends() -> Vec<&'static str> {
    let mut out = Vec::new();
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        out.push("metal");
    }
    if cfg!(feature = "cuda") {
        out.push("cuda");
    }
    if cfg!(feature = "vulkan") {
        out.push("vulkan");
    }
    out.push("cpu");
    out
}

/// Normalizes transcribe.cpp device kind / ggml backend name into canonical lowercase (`metal`, `vulkan`, `cuda`, `rocm`, `cpu`).
fn normalize_backend(device_kind: Option<&str>, raw_backend: &str) -> &'static str {
    for candidate in [device_kind.unwrap_or(""), raw_backend] {
        let lower = candidate.trim().to_ascii_lowercase();
        if lower == "metal" || lower.starts_with("mtl") || lower.starts_with("metal") {
            return "metal";
        }
        if lower == "vulkan" || lower.starts_with("vulkan") {
            return "vulkan";
        }
        if lower == "cuda" || lower.starts_with("cuda") {
            return "cuda";
        }
        if lower == "rocm" || lower.starts_with("rocm") || lower.starts_with("hip") {
            return "rocm";
        }
    }
    "cpu"
}

fn normalize_family(arch: &str) -> String {
    match arch.trim().to_ascii_lowercase().as_str() {
        "" | "cohere" | "cohere_v2" => "cohere".into(),
        "whisper" => "whisper".into(),
        "parakeet" => "parakeet".into(),
        other => other.into(),
    }
}

#[derive(Clone, Debug)]
struct EngineMeta {
    family: String,
    languages: Vec<String>,
    auto_language: bool,
    supports_vocabulary: bool,
    supports_transcript_style: bool,
    backend: &'static str,
    device: Option<String>,
}

impl EngineMeta {
    fn from_model(model: &Model) -> Self {
        let family = normalize_family(&model.arch());
        let caps = model.capabilities().ok();
        let mut languages = caps
            .as_ref()
            .map(|c| c.languages.clone())
            .filter(|l| !l.is_empty())
            .unwrap_or_else(|| {
                if family == "cohere" {
                    COHERE_LANGUAGES.iter().map(|s| (*s).to_string()).collect()
                } else {
                    Vec::new()
                }
            });
        languages.sort();
        languages.dedup();
        let auto_language = caps.as_ref().map(|c| c.supports_language_detect).unwrap_or(false) || family == "cohere";
        let device = model.device().ok();
        let backend = normalize_backend(device.as_ref().map(|d| d.kind.as_str()), &model.backend());
        let device_desc = device.map(|d| d.description).filter(|s| !s.is_empty());
        Self {
            family,
            languages,
            auto_language,
            supports_vocabulary: model.supports(Feature::Vocabulary),
            supports_transcript_style: model.supports(Feature::TranscriptStyle),
            backend,
            device: device_desc,
        }
    }

    fn info_json(&self, a: &Args) -> Value {
        json!({
            "id": a.engine_id,
            "family": self.family,
            "model": a.model,
            "license": a.license,
            "disk_bytes": null,
            "backend": self.backend,
            "capabilities": {
                "languages": self.languages,
                "auto_language": self.auto_language,
                "hotwords": self.supports_vocabulary,
                "vocabulary": self.supports_vocabulary,
                "vocabulary_mode": if self.supports_vocabulary { "native" } else { "post_decode" },
                "streaming": false,
                "word_timestamps": false,
                "backend": self.backend,
                "gpu_backend": self.backend,
                "gpu": self.backend != "cpu",
                "compiled_backends": compiled_backends(),
                "device": self.device,
            }
        })
    }

    fn session_options(&self) -> SessionOptions {
        SessionOptions {
            kv_type: KvType::F16,
            n_ctx: if self.family == "cohere" { 1024 } else { 0 },
            n_threads: perf_cores(),
        }
    }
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

/// Extracts sanitized vocabulary hints (matching `cadence-nano`'s bounds: <= 64 terms, <= 48 chars).
/// Accepts both `hints.vocabulary` (desktop wire field) and `hints.hotwords` (Python protocol field).
fn parse_vocabulary_hints(header: &Value) -> Vec<String> {
    let raw = header["hints"]["vocabulary"]
        .as_array()
        .or_else(|| header["hints"]["hotwords"].as_array());
    let Some(arr) = raw else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = Vec::new();
    for v in arr {
        let Some(s) = v.as_str().map(str::trim) else {
            continue;
        };
        if s.is_empty() || s.chars().count() > MAX_VOCAB_TERM_CHARS || s.chars().any(char::is_control) {
            continue;
        }
        let lower = s.to_lowercase();
        if seen.contains(&lower) {
            continue;
        }
        seen.push(lower);
        out.push(s.to_string());
        if out.len() >= MAX_VOCAB_TERMS {
            break;
        }
    }
    out
}

fn is_edge_punct(c: char) -> bool {
    matches!(
        c,
        '"' | '\''
            | '`'
            | '('
            | ')'
            | '['
            | ']'
            | '{'
            | '}'
            | ','
            | '.'
            | '!'
            | '?'
            | ':'
            | ';'
            | '“'
            | '”'
            | '‘'
            | '’'
            | '…'
    )
}

fn split_edge_punct(s: &str) -> (&str, &str, &str) {
    let start = s
        .char_indices()
        .find(|&(_, c)| !is_edge_punct(c))
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    let rest = &s[start..];
    let end = rest
        .char_indices()
        .rev()
        .find(|&(_, c)| !is_edge_punct(c))
        .map(|(i, c)| i + c.len_utf8())
        .unwrap_or(0);
    (&s[..start], &rest[..end], &rest[end..])
}

fn compact_alnum(s: &str) -> Vec<char> {
    s.chars().flat_map(char::to_lowercase).filter(|c| c.is_alphanumeric()).collect()
}

/// Simplified ASCII phonetic skeleton for conservative near-homophone matching (e.g. `cubernetes` <-> `kubernetes`).
fn phonetic_key(chars: &[char]) -> String {
    if chars.is_empty() {
        return String::new();
    }
    let mut mapped = Vec::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if c == 'p' && next == Some('h') {
            mapped.push('f');
            i += 2;
            continue;
        }
        if c == 's' && next == Some('h') {
            mapped.push('s');
            i += 2;
            continue;
        }
        if c == 'c' && next == Some('h') {
            mapped.push('k');
            i += 2;
            continue;
        }
        let norm = match c {
            'c' | 'q' => 'k',
            'z' => 's',
            'v' => 'f',
            'y' => 'i',
            other => other,
        };
        mapped.push(norm);
        i += 1;
    }
    let mut out = String::with_capacity(mapped.len());
    for (idx, c) in mapped.into_iter().enumerate() {
        let is_vowel = matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'h' | 'w');
        if idx > 0 && is_vowel {
            continue;
        }
        if !out.ends_with(c) {
            out.push(c);
        }
    }
    out
}

/// Optimal string alignment (Damerau-Levenshtein) distance on bounded char slices.
fn damerau_levenshtein(a: &[char], b: &[char]) -> usize {
    let (m, n) = (a.len(), b.len());
    let mut prev2 = vec![0usize; n + 1];
    let mut prev1: Vec<usize> = (0..=n).collect();
    let mut cur = vec![0usize; n + 1];
    for i in 1..=m {
        cur[0] = i;
        for j in 1..=n {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (prev1[j] + 1).min(cur[j - 1] + 1).min(prev1[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(prev2[j - 2] + 1);
            }
            cur[j] = best;
        }
        std::mem::swap(&mut prev2, &mut prev1);
        std::mem::swap(&mut prev1, &mut cur);
    }
    prev1[n]
}

fn vocab_match_score(core: &str, core_words: usize, term: &str) -> Option<u8> {
    if core.is_empty() || core == term {
        return None;
    }
    if core.to_lowercase() == term.to_lowercase() {
        return Some(0);
    }
    let term_words = term.split_whitespace().count().max(1);
    if core_words > term_words + 1 || term_words > core_words + 1 {
        return None;
    }
    let a = compact_alnum(core);
    let b = compact_alnum(term);
    if a.is_empty() || b.is_empty() {
        return None;
    }
    if a == b {
        // Matches split/joined compounds or missing separators (e.g. "kuber netes" -> "Kubernetes", "cadence dev" -> "cadence.dev").
        return (b.len() >= 4).then_some(0);
    }
    if b.len() < 5 || a.len().abs_diff(b.len()) > 2 {
        return None;
    }
    let dist = damerau_levenshtein(&a, &b);
    let same_first = a[0] == b[0];
    let phonetic_eq = phonetic_key(&a) == phonetic_key(&b);
    if dist == 1 && (b.len() >= 6 || same_first || phonetic_eq) {
        return Some(1);
    }
    if dist == 2 && ((b.len() >= 7 && phonetic_eq) || (b.len() >= 8 && same_first)) {
        return Some(2);
    }
    None
}

fn crosses_interior_punct(text: &str, spans: &[(usize, usize)], i: usize, w: usize) -> bool {
    if w <= 1 {
        return false;
    }
    for (s, e) in &spans[i..i + w - 1] {
        if text[*s..*e].chars().last().is_some_and(is_edge_punct) {
            return true;
        }
    }
    for (s, e) in &spans[i + 1..i + w] {
        if text[*s..*e].chars().next().is_some_and(is_edge_punct) {
            return true;
        }
    }
    false
}

/// Conservative bounded post-decode vocabulary correction for models whose transcribe.cpp architecture
/// lacks native `Feature::Vocabulary` (specifically `cohere_v2` in transcribe-cpp 0.6.0).
/// Returns `(corrected_text, applied)` where `applied` is true ONLY when at least one span changed.
fn apply_post_decode_vocabulary(text: &str, vocab: &[String]) -> (String, bool) {
    if text.is_empty() || vocab.is_empty() {
        return (text.to_string(), false);
    }
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut in_word = false;
    let mut start = 0usize;
    for (idx, ch) in text.char_indices() {
        if ch.is_whitespace() {
            if in_word {
                spans.push((start, idx));
                in_word = false;
            }
        } else if !in_word {
            start = idx;
            in_word = true;
        }
    }
    if in_word {
        spans.push((start, text.len()));
    }
    if spans.is_empty() {
        return (text.to_string(), false);
    }

    let mut out = String::with_capacity(text.len() + 16);
    let mut cursor = 0usize;
    let mut i = 0usize;
    let mut changed = false;

    while i < spans.len() {
        let max_w = MAX_PHRASE_WORDS.min(spans.len() - i);

        // Lock longest verbatim vocab span first so shorter terms cannot corrupt an already-exact phrase.
        let mut verbatim_w = None;
        for w in (1..=max_w).rev() {
            let slice = &text[spans[i].0..spans[i + w - 1].1];
            let (_, core, _) = split_edge_punct(slice);
            if !core.is_empty() && vocab.iter().any(|t| t == core) {
                verbatim_w = Some(w);
                break;
            }
        }
        if let Some(w) = verbatim_w {
            let end = spans[i + w - 1].1;
            out.push_str(&text[cursor..end]);
            cursor = end;
            i += w;
            continue;
        }

        let mut best: Option<(u8, usize, &str, &str, &str)> = None;
        for w in (1..=max_w).rev() {
            if crosses_interior_punct(text, &spans, i, w) {
                continue;
            }
            let span_start = spans[i].0;
            let span_end = spans[i + w - 1].1;
            let slice = &text[span_start..span_end];
            let (lead, core, trail) = split_edge_punct(slice);
            if core.is_empty() {
                continue;
            }
            for term in vocab {
                if let Some(score) = vocab_match_score(core, w, term) {
                    let better = match best {
                        None => true,
                        Some((best_score, best_w, _, best_term, _)) => {
                            score < best_score
                                || (score == best_score && (w > best_w || (w == best_w && term.len() > best_term.len())))
                        }
                    };
                    if better {
                        best = Some((score, w, lead, term.as_str(), trail));
                    }
                }
            }
        }

        if let Some((_, w, lead, replacement, trail)) = best {
            out.push_str(&text[cursor..spans[i].0]);
            out.push_str(lead);
            out.push_str(replacement);
            out.push_str(trail);
            cursor = spans[i + w - 1].1;
            changed = true;
            i += w;
        } else {
            out.push_str(&text[cursor..spans[i].1]);
            cursor = spans[i].1;
            i += 1;
        }
    }
    out.push_str(&text[cursor..]);
    (out, changed)
}

/// An engine error, reported with the Python exception name the client expects.
#[derive(Debug, PartialEq, Eq)]
struct EngineError(&'static str, String);

fn transcribe_with(
    engine_id: &str,
    meta: &EngineMeta,
    header: &Value,
    payload: &[u8],
    run: impl FnOnce(&[f32], &RunOptions) -> std::result::Result<String, String>,
) -> std::result::Result<Value, EngineError> {
    let language = header["language"].as_str();
    if let Some(l) = language {
        if !meta.languages.is_empty() && !meta.languages.iter().any(|lang| lang == l) {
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
    let style = if meta.supports_transcript_style {
        // Hints() default is "clean", as in the MLX host.
        match header["hints"]["transcript_mode"].as_str().unwrap_or("clean") {
            "verbatim" => TranscriptStyle::Verbatim,
            _ => TranscriptStyle::Clean,
        }
    } else {
        TranscriptStyle::Default
    };
    let vocab = parse_vocabulary_hints(header);
    // Whisper & Parakeet TDT support native Feature::Vocabulary in transcribe-cpp 0.6.0
    // (Whisper initial-prompt slot / Parakeet TDT phrase-boost automaton).
    // Cohere v2 omits TRANSCRIBE_FEATURE_VOCABULARY and has no logit callback in transcribe-cpp 0.6.0,
    // so for Cohere v2 we apply bounded conservative post-decode vocabulary correction instead and only
    // report "vocabulary" in hints_used when a correction actually takes effect.
    let native_vocab = meta.supports_vocabulary && !vocab.is_empty();
    let opts = RunOptions {
        language: language.map(String::from),
        transcript_style: style,
        timestamps: TimestampKind::None,
        vocabulary: if native_vocab { vocab.clone() } else { Vec::new() },
        ..Default::default()
    };
    let t = Instant::now();
    let raw_text = run(&audio, &opts).map_err(|e| EngineError("RuntimeError", e))?;
    let trimmed = raw_text.trim();
    let (final_text, post_vocab_applied) = if !meta.supports_vocabulary && !vocab.is_empty() {
        apply_post_decode_vocabulary(trimmed, &vocab)
    } else {
        (trimmed.to_string(), false)
    };
    let mut used = Vec::new();
    if meta.supports_transcript_style {
        used.push("transcript_mode");
    }
    if native_vocab || post_vocab_applied {
        used.push("vocabulary");
    }
    Ok(transcript(final_text, t.elapsed().as_secs_f64(), used))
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
    meta: EngineMeta,
    a: Args,
}

impl Engine {
    fn info(&self) -> Value {
        self.meta.info_json(&self.a)
    }

    fn ensure_session(&mut self) -> Result<&mut Session> {
        if self.session.is_none() {
            let sess = self.model.session_with(&self.meta.session_options())?;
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
        let meta = self.meta.clone();
        if payload.len() < MIN_SAMPLES * 4 {
            return transcribe_with(&engine_id, &meta, header, payload, |_, _| unreachable!());
        }
        let session = self
            .ensure_session()
            .map_err(|e| EngineError("RuntimeError", format!("{e:#}")))?;
        transcribe_with(&engine_id, &meta, header, payload, |audio, opts| {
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
    let env_backend = std::env::var("CADENCE_GGUF_BACKEND").ok();
    let backend = parse_backend_request(env_backend.as_deref())?;
    if !matches!(backend, Backend::Auto | Backend::Cpu) && !backend_available(backend) {
        bail!(
            "requested backend {:?} is not available (compiled backends: {})",
            backend,
            compiled_backends().join(", ")
        );
    }
    let model = Model::load_with(&path, &ModelOptions { backend, ..Default::default() })
        .with_context(|| format!("loading {}", path.display()))?;
    let meta = EngineMeta::from_model(&model);
    let session = Some(model.session_with(&meta.session_options())?);
    let listener = Listener::bind(&a.socket).with_context(|| format!("binding {}", a.socket))?;
    // stdout carries only READY; transcribe.cpp logs go to stderr.
    println!("READY");
    std::io::stdout().flush()?;
    let socket = a.socket.clone();
    let mut engine = Engine { model, session, model_path: path, meta, a };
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

    fn cohere_meta(backend: &'static str) -> EngineMeta {
        EngineMeta {
            family: "cohere".into(),
            languages: COHERE_LANGUAGES.iter().map(|s| (*s).to_string()).collect(),
            auto_language: true,
            supports_vocabulary: false,
            supports_transcript_style: true,
            backend,
            device: (backend != "cpu").then(|| "Test GPU".into()),
        }
    }

    fn native_vocab_meta(family: &str, backend: &'static str) -> EngineMeta {
        EngineMeta {
            family: family.into(),
            languages: vec!["de".into(), "en".into(), "fr".into()],
            auto_language: true,
            supports_vocabulary: true,
            supports_transcript_style: false,
            backend,
            device: Some("Test GPU".into()),
        }
    }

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
    fn backend_parsing_and_normalization_cover_gpu_and_cpu() {
        assert_eq!(parse_backend_request(None).unwrap(), Backend::Auto);
        assert_eq!(parse_backend_request(Some("")).unwrap(), Backend::Auto);
        assert_eq!(parse_backend_request(Some("AUTO")).unwrap(), Backend::Auto);
        assert_eq!(parse_backend_request(Some("cpu")).unwrap(), Backend::Cpu);
        assert_eq!(parse_backend_request(Some("metal")).unwrap(), Backend::Metal);
        assert_eq!(parse_backend_request(Some("Vulkan")).unwrap(), Backend::Vulkan);
        assert_eq!(parse_backend_request(Some("CUDA")).unwrap(), Backend::Cuda);
        assert_eq!(parse_backend_request(Some("rocm")).unwrap(), Backend::Rocm);
        assert!(parse_backend_request(Some("tpu")).is_err());

        assert_eq!(normalize_backend(Some("metal"), "MTL0"), "metal");
        assert_eq!(normalize_backend(None, "MTL0"), "metal");
        assert_eq!(normalize_backend(Some("vulkan"), "Vulkan0"), "vulkan");
        assert_eq!(normalize_backend(None, "Vulkan0"), "vulkan");
        assert_eq!(normalize_backend(Some("cuda"), "CUDA0"), "cuda");
        assert_eq!(normalize_backend(None, "CUDA0"), "cuda");
        assert_eq!(normalize_backend(Some("rocm"), "ROCm0"), "rocm");
        assert_eq!(normalize_backend(Some("cpu"), "CPU"), "cpu");
        assert_eq!(normalize_backend(Some("accel"), "BLAS"), "cpu");
        assert_eq!(normalize_backend(None, ""), "cpu");
        assert!(compiled_backends().contains(&"cpu"));
    }

    #[test]
    fn info_json_reports_active_gpu_backend_and_capabilities() {
        let args = Args {
            socket: "/tmp/s.sock".into(),
            engine_id: "whisper-large-v3-turbo-gguf".into(),
            model: "models/whisper-large-v3-turbo-gguf".into(),
            license: "MIT".into(),
        };
        let info = native_vocab_meta("whisper", "vulkan").info_json(&args);
        assert_eq!(info["family"], "whisper");
        assert_eq!(info["backend"], "vulkan");
        assert_eq!(info["capabilities"]["backend"], "vulkan");
        assert_eq!(info["capabilities"]["gpu_backend"], "vulkan");
        assert_eq!(info["capabilities"]["gpu"], true);
        assert_eq!(info["capabilities"]["hotwords"], true);
        assert_eq!(info["capabilities"]["vocabulary"], true);
        assert_eq!(info["capabilities"]["vocabulary_mode"], "native");

        let cpu_info = cohere_meta("cpu").info_json(&args);
        assert_eq!(cpu_info["backend"], "cpu");
        assert_eq!(cpu_info["capabilities"]["gpu_backend"], "cpu");
        assert_eq!(cpu_info["capabilities"]["gpu"], false);
        assert_eq!(cpu_info["capabilities"]["hotwords"], false);
        assert_eq!(cpu_info["capabilities"]["vocabulary_mode"], "post_decode");
    }

    #[test]
    fn short_audio_and_digital_silence_skip_inference_but_quiet_audio_passes() {
        let meta = cohere_meta("cpu");
        let header = json!({"op": "transcribe", "language": "en"});
        for n_samples in [0usize, 1, 319, 320, 4000, 8000, 24000] {
            let payload = vec![0u8; n_samples * 4];
            let res = transcribe_with("gguf-test", &meta, &header, &payload, |_, _| {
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
        let res = transcribe_with("gguf-test", &meta, &header, &payload_320, |audio, opts| {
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
    fn native_vocabulary_passed_to_run_options_for_whisper_and_parakeet() {
        let meta = native_vocab_meta("parakeet", "cuda");
        let header = json!({
            "op": "transcribe",
            "language": "en",
            "hints": {"transcript_mode": "clean", "vocabulary": ["  Siobhan ", "cadence.dev", "bad\nctrl", ""]}
        });
        let payload = 0.001_f32.to_le_bytes().repeat(320);
        let res = transcribe_with("parakeet-v3-gguf", &meta, &header, &payload, |_, opts| {
            assert_eq!(opts.transcript_style, TranscriptStyle::Default);
            assert_eq!(opts.vocabulary, vec!["Siobhan", "cadence.dev"]);
            Ok("Siobhan at cadence.dev".into())
        })
        .unwrap();
        assert_eq!(res["text"], "Siobhan at cadence.dev");
        assert_eq!(res["hints_used"], json!(["vocabulary"]));
    }

    #[test]
    fn cohere_post_decode_vocabulary_is_truthful_and_conservative() {
        let meta = cohere_meta("metal");
        let payload = 0.001_f32.to_le_bytes().repeat(320);

        // When output already matches verbatim or contains no near-miss, hints_used does NOT claim vocabulary.
        let exact_header = json!({
            "op": "transcribe",
            "language": "en",
            "hints": {"transcript_mode": "clean", "vocabulary": ["Siobhan", "cadence.dev"]}
        });
        let res = transcribe_with("nano-q4-gguf", &meta, &exact_header, &payload, |_, opts| {
            assert!(opts.vocabulary.is_empty());
            Ok("Siobhan".into())
        })
        .unwrap();
        assert_eq!(res["text"], "Siobhan");
        assert_eq!(res["hints_used"], json!(["transcript_mode"]));

        // When a conservative near-miss correction fires, text is fixed AND hints_used truthfully reports vocabulary.
        let fix_header = json!({
            "op": "transcribe",
            "language": "en",
            "hints": {"transcript_mode": "clean", "vocabulary": ["Siobhan", "Kubernetes", "cadence.dev", "GitHub"]}
        });
        let fixed = transcribe_with("nano-q4-gguf", &meta, &fix_header, &payload, |_, opts| {
            assert!(opts.vocabulary.is_empty());
            Ok("Ask sioban about cubernetes on github at cadance.dev!".into())
        })
        .unwrap();
        assert_eq!(fixed["text"], "Ask Siobhan about Kubernetes on GitHub at cadence.dev!");
        assert_eq!(fixed["hints_used"], json!(["transcript_mode", "vocabulary"]));
    }

    #[test]
    fn post_decode_vocabulary_avoids_false_positives_and_handles_split_compounds() {
        let vocab: Vec<String> = ["cable", "service", "Kubernetes", "Anthropic", "mlx-rs"]
            .into_iter()
            .map(String::from)
            .collect();

        // Ordinary words must not be mangled into unrelated terms.
        let (unchanged, applied) = apply_post_decode_vocabulary("Put it on the table by the server.", &vocab);
        assert_eq!(unchanged, "Put it on the table by the server.");
        assert!(!applied);

        // Split words and transpositions match cleanly while preserving punctuation.
        let (fixed, applied) = apply_post_decode_vocabulary("Using kuber netes, anhtropic, and (mlx rs).", &vocab);
        assert_eq!(fixed, "Using Kubernetes, Anthropic, and (mlx-rs).");
        assert!(applied);

        // Verbatim multi-word vocab terms must not be corrupted by a competing single-word term.
        let multi: Vec<String> = ["Google Cloud", "Googler"].into_iter().map(String::from).collect();
        let (locked, applied) = apply_post_decode_vocabulary("Deploy on Google Cloud today.", &multi);
        assert_eq!(locked, "Deploy on Google Cloud today.");
        assert!(!applied);

        // Multi-word windows must not merge across sentence or clause punctuation boundaries.
        let punct_vocab: Vec<String> = ["cadence.dev", "Hello world"].into_iter().map(String::from).collect();
        let (sent, applied) = apply_post_decode_vocabulary("Use cadence. Dev mode is on.", &punct_vocab);
        assert_eq!(sent, "Use cadence. Dev mode is on.");
        assert!(!applied);

        let (comma, applied) = apply_post_decode_vocabulary("Hello, world.", &punct_vocab);
        assert_eq!(comma, "Hello, world.");
        assert!(!applied);
    }

    #[test]
    fn parse_vocabulary_hints_sanitizes_dedupes_and_caps() {
        let mut many: Vec<Value> = (0..80).map(|i| json!(format!("Term{i:02}"))).collect();
        many.insert(0, json!("  "));
        many.insert(1, json!("bad\tterm"));
        many.insert(2, json!("x".repeat(MAX_VOCAB_TERM_CHARS + 1)));
        many.insert(3, json!("term00")); // case-insensitive duplicate
        let hdr = json!({"hints": {"vocabulary": many}});
        let parsed = parse_vocabulary_hints(&hdr);
        assert_eq!(parsed.len(), MAX_VOCAB_TERMS);
        assert_eq!(parsed[0], "term00");
        assert_eq!(parsed[1], "Term01");

        // Fallback to Python protocol "hotwords" key.
        let hot = parse_vocabulary_hints(&json!({"hints": {"hotwords": ["Parakeet", "Whisper"]}}));
        assert_eq!(hot, vec!["Parakeet", "Whisper"]);
    }

    #[test]
    fn unsupported_language_and_bad_payload_return_expected_errors() {
        let meta = cohere_meta("cpu");
        let bad_lang = json!({"op": "transcribe", "language": "xx"});
        let err = transcribe_with("gguf-test", &meta, &bad_lang, &[], |_, _| unreachable!()).unwrap_err();
        assert_eq!(err.0, "UnsupportedLanguage");

        let ok_lang = json!({"op": "transcribe", "language": "en"});
        let err = transcribe_with("gguf-test", &meta, &ok_lang, &[1, 2, 3], |_, _| unreachable!()).unwrap_err();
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
