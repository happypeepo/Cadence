//! File jobs use an isolated, already-installed host. No IPC, microphone or history.
//! Supports 16 kHz mono PCM16 WAV natively, raw PCM stdin (`-`), and general audio/video
//! files (`.mp3`, `.m4a`, `.mp4`, `.mov`, `.flac`, `.ogg`, `.opus`, `.webm`, `.mkv`, stereo/other WAVs)
//! via macOS `afconvert` or `ffmpeg`, with segment-level timestamps for `.srt`, `.vtt`, `.md`, and `.json`.
use crate::{config_dir, engine::EngineHost, paths, runnable_engines, segment, Speech};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

pub const DEFAULT_MAX_CUE_CHARS: usize = 84;
pub const DEFAULT_MAX_CUE_DUR_S: f64 = 5.0;

const VAD_ONSET: f32 = 0.5;
const VAD_OFFSET: f32 = 0.35;
const VAD_MERGE_GAP_SAMPLES: usize = (300 * segment::SR) / 1000;
const VAD_PAD_SAMPLES: usize = (100 * segment::SR) / 1000;
const VAD_MAX_SPAN_SAMPLES: usize = 7 * segment::SR;
const ENERGY_WIN_SAMPLES: usize = (20 * segment::SR) / 1000;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TimedSegment {
    pub start_s: f64,
    pub end_s: f64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FileTranscript {
    pub text: String,
    pub segments: Vec<TimedSegment>,
    #[serde(default)]
    pub timing_mode: String,
}

fn split_long_span_by_energy(pcm: &[f32], start: usize, end: usize, out: &mut Vec<(usize, usize)>) {
    let len = end.saturating_sub(start);
    if len <= VAD_MAX_SPAN_SAMPLES || len <= ENERGY_WIN_SAMPLES * 2 {
        if end > start {
            out.push((start, end));
        }
        return;
    }
    let mid = start + len / 2;
    let half_search = (len / 4).max(ENERGY_WIN_SAMPLES);
    let search_lo = mid.saturating_sub(half_search).max(start + ENERGY_WIN_SAMPLES);
    let search_hi = (mid + half_search)
        .min(end.saturating_sub(ENERGY_WIN_SAMPLES))
        .max(search_lo);

    let mut best_pos = mid;
    let mut best_energy = f64::INFINITY;
    let mut best_dist = usize::MAX;
    let mut pos = search_lo;
    while pos + ENERGY_WIN_SAMPLES <= end && pos <= search_hi {
        let energy: f64 = pcm[pos..pos + ENERGY_WIN_SAMPLES]
            .iter()
            .map(|&v| (v as f64) * (v as f64))
            .sum();
        let center = pos + ENERGY_WIN_SAMPLES / 2;
        let dist = center.abs_diff(mid);
        if energy < best_energy || (energy == best_energy && dist < best_dist) {
            best_energy = energy;
            best_dist = dist;
            best_pos = center;
        }
        pos += ENERGY_WIN_SAMPLES;
    }
    let cut = best_pos.clamp(start + 1, end - 1);
    split_long_span_by_energy(pcm, start, cut, out);
    split_long_span_by_energy(pcm, cut, end, out);
}

/// Converts per-frame VAD probabilities into speech spans `(start_sample, end_sample)`.
/// Applies hysteresis (`onset >= 0.5`, `offset < 0.35`), merges gaps `< 300 ms`, pads `±100 ms`,
/// splits spans `> 7 s` at the lowest-energy 20 ms frame near the midpoint, and drops silence.
pub(crate) fn speech_spans_from_probs(
    pcm: &[f32],
    probs: &[f32],
    frame_samples: usize,
) -> Vec<(usize, usize)> {
    if pcm.is_empty() || probs.is_empty() || frame_samples == 0 {
        return Vec::new();
    }

    let mut raw = Vec::new();
    let mut active_start: Option<usize> = None;
    for (i, &p) in probs.iter().enumerate() {
        let frame_start = (i * frame_samples).min(pcm.len());
        match active_start {
            None if p >= VAD_ONSET => active_start = Some(frame_start),
            Some(s) if p < VAD_OFFSET => {
                if frame_start > s {
                    raw.push((s, frame_start));
                }
                active_start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = active_start {
        let e = (probs.len() * frame_samples).min(pcm.len());
        if e > s {
            raw.push((s, e));
        }
    }

    // Merge gaps shorter than 300 ms.
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(raw.len());
    for (s, e) in raw {
        if let Some(last) = merged.last_mut() {
            if s.saturating_sub(last.1) < VAD_MERGE_GAP_SAMPLES {
                last.1 = last.1.max(e);
                continue;
            }
        }
        merged.push((s, e));
    }

    // Pad by ±100 ms clamped to [0, pcm.len()] and coalesce overlapping neighbors.
    let mut padded: Vec<(usize, usize)> = Vec::with_capacity(merged.len());
    for (s, e) in merged {
        let ps = s.saturating_sub(VAD_PAD_SAMPLES);
        let pe = (e + VAD_PAD_SAMPLES).min(pcm.len());
        if let Some(last) = padded.last_mut() {
            if ps <= last.1 {
                last.1 = last.1.max(pe);
                continue;
            }
        }
        padded.push((ps, pe));
    }

    // Split spans longer than 7 s at the quietest 20 ms frame near the midpoint, then drop silence.
    let mut out = Vec::new();
    for (s, e) in padded {
        let mut parts = Vec::new();
        split_long_span_by_energy(pcm, s, e, &mut parts);
        for (ps, pe) in parts {
            if pe > ps && pcm[ps..pe].iter().any(|&v| v != 0.0) {
                out.push((ps, pe));
            }
        }
    }
    out
}

/// Detects speech-aligned sample spans in 16 kHz mono PCM using Silero VAD.
pub fn vad_speech_spans(pcm: &[f32], vad: &mut crate::vad::SileroVad) -> Vec<(usize, usize)> {
    const FRAME: usize = crate::vad::FRAME_SAMPLES;
    if pcm.is_empty() {
        return Vec::new();
    }
    vad.reset();
    let mut probs = Vec::with_capacity(pcm.len().div_ceil(FRAME));
    let mut tail = [0.0f32; FRAME];
    for chunk in pcm.chunks(FRAME) {
        let frame = if chunk.len() == FRAME {
            chunk
        } else {
            tail.fill(0.0);
            tail[..chunk.len()].copy_from_slice(chunk);
            &tail[..]
        };
        let p = vad.process_frame(frame).unwrap_or(0.0);
        probs.push(p);
    }
    speech_spans_from_probs(pcm, &probs, FRAME)
}

fn is_sentence_end_word(word: &str) -> bool {
    word.chars()
        .rev()
        .find(|c| !matches!(c, '"' | '\'' | ')' | ']' | '」' | '»'))
        .is_some_and(|c| matches!(c, '.' | '!' | '?' | '。' | '！' | '？'))
}

/// Splits a timed span into subtitle cues at sentence/word boundaries with strictly monotonic
/// character-weighted timestamps. Never splits mid-word.
pub fn split_cue_by_words(
    span_start_s: f64,
    span_end_s: f64,
    text: &str,
    max_chars: usize,
    max_dur_s: f64,
    speaker: Option<&str>,
) -> Vec<TimedSegment> {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let start_s = span_start_s.max(0.0);
    let end_s = span_end_s.max(start_s);
    let total_dur = end_s - start_s;
    let total_text_len: usize =
        words.iter().map(|w| w.chars().count()).sum::<usize>() + words.len().saturating_sub(1);

    let max_c = if max_chars == 0 { usize::MAX } else { max_chars };
    let dur_chunks = if max_dur_s.is_finite() && max_dur_s > 0.0 && total_dur > max_dur_s {
        (total_dur / max_dur_s).ceil() as usize
    } else {
        1
    };
    let char_limit = if dur_chunks > 1 {
        let by_dur = total_text_len.div_ceil(dur_chunks).max(1);
        max_c.min(by_dur).max(1)
    } else {
        max_c.max(1)
    };

    let mut chunks: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < words.len() {
        let mut cur_end = i + 1;
        let mut cur_len = words[i].chars().count();
        while cur_end < words.len() {
            let next_len = cur_len + 1 + words[cur_end].chars().count();
            if next_len > char_limit {
                break;
            }
            cur_len = next_len;
            cur_end += 1;
        }
        // Prefer breaking at a sentence boundary in the second half of the chunk if more words remain.
        if cur_end < words.len() && cur_end - i >= 2 {
            let half = i + (cur_end - i) / 2;
            if let Some(sent_idx) = (half..cur_end).rev().find(|&k| is_sentence_end_word(words[k])) {
                cur_end = sent_idx + 1;
            }
        }
        chunks.push(words[i..cur_end].join(" "));
        i = cur_end;
    }

    let weights: Vec<usize> = chunks.iter().map(|c| c.chars().count().max(1)).collect();
    let total_weight: f64 = weights.iter().sum::<usize>() as f64;
    let spk = speaker.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);

    let mut out = Vec::with_capacity(chunks.len());
    let mut used = 0usize;
    let mut prev_end = start_s;
    let last_idx = chunks.len() - 1;
    for (idx, (chunk_text, w)) in chunks.into_iter().zip(weights).enumerate() {
        let seg_start = if idx == 0 { start_s } else { prev_end };
        used += w;
        let mut seg_end = if idx == last_idx {
            end_s
        } else {
            start_s + total_dur * (used as f64 / total_weight)
        };
        if seg_end <= seg_start && total_dur > 0.0 && idx < last_idx {
            seg_end = (seg_start + 1e-3).min(end_s);
        } else if seg_end < seg_start {
            seg_end = seg_start;
        }
        prev_end = seg_end;
        out.push(TimedSegment {
            start_s: seg_start,
            end_s: seg_end,
            text: chunk_text,
            speaker: spk.clone(),
        });
    }
    out
}

/// Formats `seconds` as `HH:MM:SS,mmm` (SRT) or `HH:MM:SS.mmm` (WebVTT).
fn format_ts(seconds: f64, decimal: char) -> String {
    let total_ms = (seconds.max(0.0) * 1000.0).round() as u64;
    let ms = total_ms % 1000;
    let total_s = total_ms / 1000;
    let s = total_s % 60;
    let m = (total_s / 60) % 60;
    let h = total_s / 3600;
    format!("{h:02}:{m:02}:{s:02}{decimal}{ms:03}")
}

const MAX_FFMPEG_STDERR_BYTES: u64 = 8 * 1024;

fn normalize_cue_lines(text: &str) -> String {
    text.trim()
        .split(['\n', '\r'])
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Sanitizes cue text for SubRip (`.srt`): normalizes line endings, collapses blank lines,
/// and replaces `-->` so cue blocks cannot split or spoof timing lines.
/// Keeps `<`, `>`, and `&` literal because SRT players do not consistently decode HTML entities.
pub fn escape_srt_text(text: &str) -> String {
    let mut out = normalize_cue_lines(text);
    while out.contains("-->") {
        out = out.replace("-->", "->");
    }
    out
}

/// Sanitizes cue text for WebVTT (`.vtt`): normalizes lines, neutralizes `-->`,
/// and escapes `&`, `<`, and `>` per the WebVTT specification.
pub fn escape_vtt_text(text: &str) -> String {
    escape_srt_text(text)
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// SubRip (`.srt`) subtitle export from timed transcript segments.
pub fn format_srt(segments: &[TimedSegment]) -> String {
    let mut out = String::new();
    let mut idx = 1usize;
    for seg in segments {
        let body = escape_srt_text(&seg.text);
        if body.is_empty() {
            continue;
        }
        let text = match seg.speaker.as_deref().map(escape_srt_text).filter(|s| !s.is_empty()) {
            Some(spk) => format!("{spk}: {body}"),
            None => body,
        };
        out.push_str(&format!(
            "{idx}\n{} --> {}\n{text}\n\n",
            format_ts(seg.start_s, ','),
            format_ts(seg.end_s.max(seg.start_s + 0.05), ','),
        ));
        idx += 1;
    }
    out
}

/// WebVTT (`.vtt`) subtitle export from timed transcript segments.
pub fn format_vtt(segments: &[TimedSegment]) -> String {
    let mut out = String::from("WEBVTT\n\n");
    for seg in segments {
        let body = escape_vtt_text(&seg.text);
        if body.is_empty() {
            continue;
        }
        let text = match seg.speaker.as_deref().map(escape_vtt_text).filter(|s| !s.is_empty()) {
            Some(spk) => format!("<v {spk}>{body}</v>"),
            None => body,
        };
        out.push_str(&format!(
            "{} --> {}\n{text}\n\n",
            format_ts(seg.start_s, '.'),
            format_ts(seg.end_s.max(seg.start_s + 0.05), '.'),
        ));
    }
    out
}

/// Timestamped Markdown export for file transcriptions.
pub fn format_markdown(transcript: &FileTranscript, title: &str) -> String {
    let mut out = format!("# {title}\n\n");
    if transcript.segments.is_empty() {
        if !transcript.text.trim().is_empty() {
            out.push_str(transcript.text.trim());
            out.push('\n');
        }
        return out;
    }
    for seg in &transcript.segments {
        let text = seg.text.trim();
        if text.is_empty() {
            continue;
        }
        let m = (seg.start_s.max(0.0) as u64) / 60;
        let s = (seg.start_s.max(0.0) as u64) % 60;
        match seg.speaker.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(spk) => out.push_str(&format!("- **[{m:02}:{s:02}] {spk}:** {text}\n")),
            None => out.push_str(&format!("- **[{m:02}:{s:02}]** {text}\n")),
        }
    }
    out
}

struct TempWavReader {
    inner: std::io::Take<std::fs::File>,
    path: PathBuf,
}

impl Read for TempWavReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
}

impl Drop for TempWavReader {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

struct FfmpegStreamReader {
    child: Option<Child>,
    stdout: ChildStdout,
    stderr_thread: Option<std::thread::JoinHandle<String>>,
}

impl Read for FfmpegStreamReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.stdout.read(buf)?;
        if n == 0 {
            if let Some(mut child) = self.child.take() {
                let status = child.wait()?;
                let stderr_msg = self
                    .stderr_thread
                    .take()
                    .and_then(|h| h.join().ok())
                    .unwrap_or_default();
                if !status.success() {
                    let detail = stderr_msg.trim();
                    let msg = if detail.is_empty() {
                        format!("ffmpeg failed ({status})")
                    } else {
                        format!("ffmpeg failed ({status}): {detail}")
                    };
                    return Err(std::io::Error::other(msg));
                }
            }
        }
        Ok(n)
    }
}

impl Drop for FfmpegStreamReader {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(handle) = self.stderr_thread.take() {
            let _ = handle.join();
        }
    }
}

fn wav<R: Read + Seek>(mut file: R) -> Result<std::io::Take<R>> {
    let len = file.seek(SeekFrom::End(0))?;
    file.rewind()?;
    let mut header = [0; 12];
    file.read_exact(&mut header)?;
    ensure!(
        &header[..4] == b"RIFF"
            && &header[8..] == b"WAVE"
            && u32::from_le_bytes(header[4..8].try_into()?) as u64 + 8 == len,
        "Invalid WAV header or length"
    );
    let mut fmt = false;
    loop {
        let mut chunk = [0; 8];
        file.read_exact(&mut chunk).context("Missing WAV audio")?;
        let size = u32::from_le_bytes(chunk[4..].try_into()?) as u64;
        let end = file.stream_position()? + size + size % 2;
        ensure!(end <= len, "Truncated WAV chunk");
        match &chunk[..4] {
            b"fmt " => {
                ensure!(!fmt && size >= 16, "Invalid WAV format");
                let mut spec = [0; 16];
                file.read_exact(&mut spec)?;
                ensure!(
                    spec == [1, 0, 1, 0, 128, 62, 0, 0, 0, 125, 0, 0, 2, 0, 16, 0],
                    "Expected mono 16 kHz signed 16-bit PCM"
                );
                fmt = true;
            }
            b"data" => {
                ensure!(fmt && size > 0 && size % 2 == 0, "Invalid WAV audio");
                return Ok(file.take(size));
            }
            _ => {}
        }
        file.seek(SeekFrom::Start(end))?;
    }
}

/// Extensions that macOS's built-in `afconvert` decodes reliably without ffmpeg.
#[cfg(target_os = "macos")]
fn afconvert_supported(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase()).as_deref(),
        Some("wav" | "m4a" | "mp3" | "aac" | "aif" | "aiff" | "caf")
    )
}

#[cfg(target_os = "macos")]
fn decode_with_afconvert(path: &Path) -> Result<Box<dyn Read>> {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = std::env::temp_dir().join(format!("cadence-afconvert-{}-{seq}.wav", std::process::id()));
    let status = Command::new("/usr/bin/afconvert")
        .args(["-f", "WAVE", "-d", "LEI16@16000", "-c", "1"])
        .arg(path)
        .arg(&tmp)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .context("Failed to run macOS afconvert")?;
    if !status.success() {
        let _ = std::fs::remove_file(&tmp);
        bail!("afconvert could not decode {}", path.display());
    }
    let file = std::fs::File::open(&tmp)?;
    match wav(file) {
        Ok(inner) => Ok(Box::new(TempWavReader { inner, path: tmp })),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

fn ffmpeg_install_message() -> &'static str {
    if cfg!(target_os = "macos") {
        "Install ffmpeg (e.g. `brew install ffmpeg`) to transcribe non-16kHz WAV or audio/video files (.mp3, .m4a, .mp4, .mov, .flac, .ogg, .webm, .mkv)"
    } else if cfg!(target_os = "windows") {
        "Install ffmpeg (e.g. `winget install Gyan.FFmpeg`) to transcribe non-16kHz WAV or audio/video files (.mp3, .m4a, .mp4, .mov, .flac, .ogg, .webm, .mkv)"
    } else {
        "Install ffmpeg (e.g. `sudo apt install ffmpeg` on Ubuntu/Debian) to transcribe non-16kHz WAV or audio/video files (.mp3, .m4a, .mp4, .mov, .flac, .ogg, .webm, .mkv)"
    }
}

fn spawn_ffmpeg_command(mut cmd: Command) -> Result<FfmpegStreamReader> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            let ctx = if e.kind() == std::io::ErrorKind::NotFound {
                ffmpeg_install_message()
            } else {
                "Failed to run ffmpeg"
            };
            anyhow::Error::new(e).context(ctx)
        })?;
    let stdout = child.stdout.take().context("ffmpeg stdout unavailable")?;
    let stderr_thread = child.stderr.take().map(|mut stderr| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr.by_ref().take(MAX_FFMPEG_STDERR_BYTES).read_to_end(&mut buf);
            // Keep draining past the cap so ffmpeg cannot block on a full stderr pipe.
            let _ = std::io::copy(&mut stderr, &mut std::io::sink());
            String::from_utf8_lossy(&buf).into_owned()
        })
    });
    Ok(FfmpegStreamReader { child: Some(child), stdout, stderr_thread })
}

fn decode_with_ffmpeg(path: &Path) -> Result<Box<dyn Read>> {
    // An app opened from Finder gets PATH=/usr/bin:/bin:/usr/sbin:/sbin, which misses Homebrew.
    let ffmpeg = ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"]
        .into_iter()
        .find(|p| cfg!(target_os = "macos") && Path::new(p).is_file())
        .unwrap_or("ffmpeg");
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-vn", "-ac", "1", "-ar", "16000", "-f", "s16le", "-"]);
    Ok(Box::new(spawn_ffmpeg_command(cmd)?))
}

/// Opens a local audio/video file as a 16 kHz mono signed 16-bit PCM stream.
pub(crate) fn open_media(path: &Path) -> Result<Box<dyn Read>> {
    let file = std::fs::File::open(path)?;
    ensure!(file.metadata()?.is_file(), "Expected a local audio or video file");
    // Fast zero-subprocess path for standard 16 kHz mono PCM16 WAV.
    if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("wav")) {
        if let Ok(reader) = wav(file) {
            return Ok(Box::new(reader));
        }
    }
    #[cfg(target_os = "macos")]
    if afconvert_supported(path) {
        if let Ok(reader) = decode_with_afconvert(path) {
            return Ok(reader);
        }
    }
    decode_with_ffmpeg(path)
}

fn stream(mut input: impl Read, mut consume: impl FnMut(&[f32]) -> Result<()>) -> Result<()> {
    let mut seg = segment::Segmenter::new();
    let mut audio = Vec::new();
    let mut base = 0;
    let mut bytes = [0; 8192];
    let mut odd = 0;
    loop {
        let n = input.read(&mut bytes[odd..])?;
        if n == 0 {
            break;
        }
        let end = n + odd;
        let old = audio.len();
        audio.extend(
            bytes[..end]
                .chunks_exact(2)
                .map(|x| i16::from_le_bytes([x[0], x[1]]) as f32 / 32768.),
        );
        odd = end % 2;
        if odd != 0 {
            bytes[0] = bytes[end - 1];
        }
        for cut in seg.push(&audio[old..]) {
            let count = cut - base;
            consume(&audio[..count])?;
            audio.drain(..count);
            base = cut;
        }
    }
    ensure!(odd == 0, "Incomplete PCM sample");
    ensure!(base > 0 || !audio.is_empty(), "Empty audio");
    if !audio.is_empty() {
        consume(&audio)?;
    }
    Ok(())
}

fn read_all_pcm(mut input: impl Read) -> Result<Vec<f32>> {
    // shortcut: buffers 16 kHz mono f32 in RAM (~3.8 MB/min) for VAD span alignment; chunk if multi-hour files become common.
    let mut audio = Vec::new();
    let mut bytes = [0u8; 8192];
    let mut odd = 0usize;
    loop {
        let n = input.read(&mut bytes[odd..])?;
        if n == 0 {
            break;
        }
        let end = n + odd;
        audio.extend(
            bytes[..end]
                .chunks_exact(2)
                .map(|x| i16::from_le_bytes([x[0], x[1]]) as f32 / 32768.),
        );
        odd = end % 2;
        if odd != 0 {
            bytes[0] = bytes[end - 1];
        }
    }
    ensure!(odd == 0, "Incomplete PCM sample");
    ensure!(!audio.is_empty(), "Empty audio");
    Ok(audio)
}

fn find_silero_vad_path(models_root: &Path, cfg_dir: &Path) -> Option<PathBuf> {
    [
        models_root.join("models/pipeline/silero_vad.onnx"),
        cfg_dir.join("models/pipeline/silero_vad.onnx"),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

pub fn transcribe(input: &str, engine: &str, language: Option<&str>) -> Result<String> {
    Ok(transcribe_timed(input, engine, language)?.text)
}

pub fn transcribe_timed(input: &str, engine: &str, language: Option<&str>) -> Result<FileTranscript> {
    transcribe_timed_with_options(input, engine, language, false)
}

pub fn transcribe_timed_with_options(
    input: &str,
    engine: &str,
    language: Option<&str>,
    diarize: bool,
) -> Result<FileTranscript> {
    run_timed_with_options(input, engine, language, diarize, |seconds| {
        if seconds > 0. {
            eprintln!("Processed {seconds:.1} s");
        }
        Ok(())
    })
}

pub(super) fn run_timed(
    input: &str,
    engine: &str,
    language: Option<&str>,
    progress: impl FnMut(f64) -> Result<()>,
) -> Result<FileTranscript> {
    run_timed_with_options(input, engine, language, false, progress)
}

pub(super) fn run_timed_with_options(
    input: &str,
    engine: &str,
    language: Option<&str>,
    diarize: bool,
    mut progress: impl FnMut(f64) -> Result<()>,
) -> Result<FileTranscript> {
    let p = paths();
    let cfg_dir = config_dir();
    let mut embedder = if diarize {
        let model_path = match crate::diarize::find_model_path(&p.models, &cfg_dir) {
            Some(path) => path,
            None => crate::engine::ensure_diarize_model(&cfg_dir, |_, _| {}).map_err(|e| {
                anyhow::anyhow!("{} ({e:#})", crate::diarize::model_install_message(&cfg_dir))
            })?,
        };
        Some(crate::diarize::SpeakerEmbedder::load(&model_path)?)
    } else {
        None
    };

    let reader: Box<dyn Read> = if input == "-" {
        Box::new(std::io::stdin().lock())
    } else {
        open_media(Path::new(input))?
    };
    let entry = runnable_engines()
        .iter()
        .find(|e| e.id == engine && matches!(e.runtime.as_str(), "rust" | "gguf"))
        .context("Choose an available local Nano engine")?;
    let root = if entry.model_path(&p.models).is_dir() {
        p.models.clone()
    } else {
        cfg_dir.clone()
    };
    entry
        .verify_cached(&root)
        .context("Install or repair this model in Cadence first")?;
    progress(0.)?;
    let mut host = EngineHost::start(entry, &root, &p.hosts, Duration::from_secs(60))?;
    Speech::from_info(&host.info()?)
        .check(language)
        .map_err(anyhow::Error::msg)?;

    struct RawSpan {
        start_s: f64,
        end_s: f64,
        text: String,
        embedding: Option<Vec<f32>>,
    }

    let mut raw_spans: Vec<RawSpan> = Vec::new();
    let vad_opt = find_silero_vad_path(&p.models, &cfg_dir)
        .and_then(|vp| crate::vad::SileroVad::load(&vp).ok());

    let timing_mode = if let Some(mut vad) = vad_opt {
        let pcm = read_all_pcm(reader)?;
        let spans = vad_speech_spans(&pcm, &mut vad);
        for (s, e) in spans {
            let start_s = s as f64 / segment::SR as f64;
            let end_s = e as f64 / segment::SR as f64;
            progress(start_s)?;
            let slice = &pcm[s..e];
            let reply = host.transcribe(slice, language)?;
            let Some(text) = reply["text"].as_str() else {
                bail!("Missing host text")
            };
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                let embedding = match embedder.as_mut() {
                    Some(emb) => Some(emb.embed(slice)?),
                    None => None,
                };
                raw_spans.push(RawSpan {
                    start_s,
                    end_s,
                    text: trimmed.to_owned(),
                    embedding,
                });
            }
            progress(end_s)?;
        }
        "vad".to_owned()
    } else {
        let mut samples = 0usize;
        stream(reader, |pcm| {
            let start_s = samples as f64 / segment::SR as f64;
            progress(start_s)?;
            samples += pcm.len();
            let end_s = samples as f64 / segment::SR as f64;
            if pcm.iter().any(|v| *v != 0.) {
                let reply = host.transcribe(pcm, language)?;
                let Some(text) = reply["text"].as_str() else {
                    bail!("Missing host text")
                };
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    let embedding = match embedder.as_mut() {
                        Some(emb) => Some(emb.embed(pcm)?),
                        None => None,
                    };
                    raw_spans.push(RawSpan {
                        start_s,
                        end_s,
                        text: trimmed.to_owned(),
                        embedding,
                    });
                }
            }
            progress(end_s)
        })?;
        "segmenter".to_owned()
    };

    let speaker_labels: Option<Vec<usize>> = if diarize && !raw_spans.is_empty() {
        let embs: Vec<Vec<f32>> = raw_spans
            .iter()
            .map(|r| r.embedding.clone().unwrap_or_default())
            .collect();
        let durs: Vec<f64> = raw_spans.iter().map(|r| (r.end_s - r.start_s).max(0.0)).collect();
        Some(crate::diarize::cluster_speakers(
            &embs,
            &durs,
            crate::diarize::DEFAULT_COSINE_THRESHOLD,
            crate::diarize::DEFAULT_MAX_SPEAKERS,
        ))
    } else {
        None
    };

    let mut parts = Vec::with_capacity(raw_spans.len());
    let mut segments = Vec::with_capacity(raw_spans.len());
    for (idx, span) in raw_spans.into_iter().enumerate() {
        parts.push(span.text.clone());
        let spk = speaker_labels
            .as_ref()
            .map(|labels| format!("Speaker {}", labels[idx] + 1));
        segments.extend(split_cue_by_words(
            span.start_s,
            span.end_s,
            &span.text,
            DEFAULT_MAX_CUE_CHARS,
            DEFAULT_MAX_CUE_DUR_S,
            spk.as_deref(),
        ));
    }

    let text = segment::join_segments(parts.iter().map(String::as_str), language);
    Ok(FileTranscript { text, segments, timing_mode })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_and_lossless() {
        let frames = segment::SR * 75 + 13;
        let data: Vec<u8> = (0..frames).flat_map(|n| (n as i16).to_le_bytes()).collect();
        let mut offset = 0;
        stream(std::io::BufReader::with_capacity(13, &data[..]), |pcm| {
            assert!(pcm.len() <= segment::MAX_SEGMENT);
            for v in pcm {
                assert_eq!(*v, (offset as i16) as f32 / 32768.);
                offset += 1;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(offset, frames);
        assert!(stream(&[1u8][..], |_| Ok(())).is_err());
        assert!(stream(&[][..], |_| Ok(())).is_err());
    }

    #[test]
    fn wav_metadata_and_truncation() {
        let mut bytes = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\x04\0\0\0\x01\0\x02\0".to_vec();
        let mut samples = Vec::new();
        wav(std::io::Cursor::new(&bytes))
            .unwrap()
            .read_to_end(&mut samples)
            .unwrap();
        assert_eq!(samples, [1, 0, 2, 0]);
        bytes[22] = 2;
        assert!(wav(std::io::Cursor::new(&bytes)).is_err());
        bytes.pop();
        assert!(wav(std::io::Cursor::new(bytes)).is_err());
    }

    #[test]
    fn srt_vtt_and_markdown_exports() {
        let segs = vec![
            TimedSegment { start_s: 0.0, end_s: 3.25, text: "Hello world.".into(), speaker: None },
            TimedSegment { start_s: 65.5, end_s: 70.0, text: "Second line.".into(), speaker: None },
            TimedSegment { start_s: 71.0, end_s: 72.0, text: "   ".into(), speaker: None },
        ];
        let srt = format_srt(&segs);
        assert!(srt.contains("1\n00:00:00,000 --> 00:00:03,250\nHello world.\n\n"));
        assert!(srt.contains("2\n00:01:05,500 --> 00:01:10,000\nSecond line.\n\n"));
        assert!(!srt.contains("\n3\n"));

        let vtt = format_vtt(&segs);
        assert!(vtt.starts_with("WEBVTT\n\n"));
        assert!(vtt.contains("00:00:00.000 --> 00:00:03.250\nHello world.\n\n"));
        assert!(vtt.contains("00:01:05.500 --> 00:01:10.000\nSecond line.\n\n"));

        let md = format_markdown(
            &FileTranscript {
                text: "Hello world. Second line.".into(),
                segments: segs,
                timing_mode: "segmenter".into(),
            },
            "demo",
        );
        assert!(md.contains("# demo\n\n- **[00:00]** Hello world.\n- **[01:05]** Second line.\n"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn open_media_decodes_stereo_44k_wav_via_afconvert() {
        // Build a valid 44.1 kHz stereo PCM16 WAV (100 frames = 400 data bytes) and verify open_media resamples to 16k mono.
        let n_frames = 4410u32; // 0.1 s
        let data_bytes = n_frames * 4;
        let mut wav_buf = Vec::with_capacity(44 + data_bytes as usize);
        wav_buf.extend_from_slice(b"RIFF");
        wav_buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        wav_buf.extend_from_slice(b"WAVEfmt ");
        wav_buf.extend_from_slice(&16u32.to_le_bytes());
        wav_buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav_buf.extend_from_slice(&2u16.to_le_bytes()); // stereo
        wav_buf.extend_from_slice(&44100u32.to_le_bytes());
        wav_buf.extend_from_slice(&(44100u32 * 4).to_le_bytes());
        wav_buf.extend_from_slice(&4u16.to_le_bytes());
        wav_buf.extend_from_slice(&16u16.to_le_bytes());
        wav_buf.extend_from_slice(b"data");
        wav_buf.extend_from_slice(&data_bytes.to_le_bytes());
        wav_buf.resize(44 + data_bytes as usize, 0);

        let path = std::env::temp_dir().join(format!("cadence-44k-stereo-{}.wav", std::process::id()));
        std::fs::write(&path, &wav_buf).unwrap();
        let mut pcm = Vec::new();
        open_media(&path).unwrap().read_to_end(&mut pcm).unwrap();
        let _ = std::fs::remove_file(&path);
        // 0.1 s at 16 kHz mono s16le ≈ 3200 bytes.
        assert!(pcm.len() >= 2800 && pcm.len() <= 3600, "unexpected decoded byte len {}", pcm.len());
    }

    #[test]
    fn ffmpeg_nonzero_exit_propagates_error_instead_of_partial_success() {
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            r#"printf '\x00\x00\x00\x00'; echo "truncated moov atom" >&2; exit 1"#,
        ]);
        let reader = spawn_ffmpeg_command(cmd).unwrap();
        let err = stream(reader, |_| Ok(())).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("truncated moov atom"), "missing stderr in error: {msg}");
        assert!(msg.contains("ffmpeg failed"), "missing status context in error: {msg}");
    }

    #[test]
    fn missing_ffmpeg_returns_actionable_install_error() {
        let cmd = Command::new("/nonexistent/cadence-missing-ffmpeg-binary");
        let err = spawn_ffmpeg_command(cmd).err().expect("missing binary must fail");
        let msg = format!("{err:#}");
        assert!(msg.contains("Install ffmpeg"), "missing install guidance: {msg}");
        assert!(!msg.contains("Empty audio"), "must not report Empty audio: {msg}");
        #[cfg(target_os = "macos")]
        assert!(msg.contains("brew install ffmpeg"), "missing macOS install hint: {msg}");
        #[cfg(target_os = "linux")]
        assert!(msg.contains("sudo apt install ffmpeg"), "missing Linux install hint: {msg}");
    }

    #[test]
    fn format_srt_and_vtt_escape_special_sequences() {
        let raw = "Line 1 <tag> & a --> b\r\n\r\nLine 2\n\nLine 3 ---> end";
        assert_eq!(
            escape_srt_text(raw),
            "Line 1 <tag> & a -> b\nLine 2\nLine 3 -> end"
        );
        assert_eq!(
            escape_vtt_text(raw),
            "Line 1 &lt;tag&gt; &amp; a -&gt; b\nLine 2\nLine 3 -&gt; end"
        );

        let segs = vec![
            TimedSegment { start_s: 0.0, end_s: 2.0, text: raw.into(), speaker: None },
            TimedSegment { start_s: 2.0, end_s: 3.0, text: " \r\n\n ".into(), speaker: None },
        ];
        let srt = format_srt(&segs);
        let srt_body = srt.split_once('\n').unwrap().1.split_once('\n').unwrap().1;
        assert!(srt_body.contains("Line 1 <tag> & a -> b\nLine 2\nLine 3 -> end\n\n"));
        assert!(!srt_body.contains("-->"));
        assert!(!srt_body.contains("\n\nLine"));
        assert!(!srt.contains("\n2\n"));

        let vtt = format_vtt(&segs);
        assert!(vtt.starts_with("WEBVTT\n\n"));
        let vtt_body = vtt.split_once("00:00:00.000 --> 00:00:02.000\n").unwrap().1;
        assert!(vtt_body.contains("Line 1 &lt;tag&gt; &amp; a -&gt; b\nLine 2\nLine 3 -&gt; end\n\n"));
        assert!(!vtt_body.contains("-->"));
        assert!(!vtt_body.contains('<'));
        assert!(!vtt_body.contains(" & "));
        assert!(!vtt_body.contains("\n\nLine"));
        assert!(!vtt.contains("00:00:02.000 --> 00:00:03.000"));
    }

    #[test]
    fn speech_aligned_spans_trim_leading_and_trailing_silence() {
        let frame = crate::vad::FRAME_SAMPLES;
        let total_frames = 400; // 12.8 s
        let mut pcm = vec![0.0f32; total_frames * frame];
        let mut probs = vec![0.05f32; total_frames];

        // Leading silence (frames 0..50 = 1.6 s), speech (50..90), short 200 ms dip (90..96 -> merged),
        // speech (96..130), hysteresis stay-alive (0.4 between 0.35 and 0.5), trailing silence (130..400).
        for i in 50..90 {
            probs[i] = 0.9;
        }
        for i in 90..96 {
            probs[i] = 0.1;
        }
        for i in 96..120 {
            probs[i] = 0.85;
        }
        for i in 120..130 {
            probs[i] = 0.4; // remains active under offset=0.35 hysteresis
        }
        for s in &mut pcm[45 * frame..135 * frame] {
            *s = 0.2;
        }

        let spans = speech_spans_from_probs(&pcm, &probs, frame);
        assert_eq!(spans.len(), 1, "expected merged single span, got {spans:?}");
        let (start, end) = spans[0];
        let expected_start = 50 * frame - VAD_PAD_SAMPLES;
        let expected_end = 130 * frame + VAD_PAD_SAMPLES;
        assert_eq!(start, expected_start);
        assert_eq!(end, expected_end);

        // Span longer than 7 s must split near the lowest-energy midpoint window.
        let long_frames = 280; // 8.96 s
        let mut long_pcm = vec![0.25f32; long_frames * frame];
        let quiet_mid = 140 * frame;
        long_pcm[quiet_mid..quiet_mid + ENERGY_WIN_SAMPLES * 2].fill(0.0);
        let long_probs = vec![0.95f32; long_frames];
        let long_spans = speech_spans_from_probs(&long_pcm, &long_probs, frame);
        assert_eq!(long_spans.len(), 2, "expected >7s span to split: {long_spans:?}");
        assert!(long_spans[0].1 >= quiet_mid && long_spans[0].1 <= quiet_mid + ENERGY_WIN_SAMPLES * 2);
        assert_eq!(long_spans[0].1, long_spans[1].0);

        // Pure silence inside a high-prob span is dropped.
        let silent_pcm = vec![0.0f32; 40 * frame];
        let silent_probs = vec![0.9f32; 40];
        assert!(speech_spans_from_probs(&silent_pcm, &silent_probs, frame).is_empty());

        // Optional real-ONNX Silero VAD smoke test when model is installed locally.
        if let Some(vad_path) = find_silero_vad_path(&paths().models, &config_dir()) {
            let mut vad = crate::vad::SileroVad::load(&vad_path).expect("load silero vad");
            let silence = vec![0.0f32; segment::SR];
            assert!(vad_speech_spans(&silence, &mut vad).is_empty());
        }
    }

    #[test]
    fn split_cue_by_words_respects_max_chars_and_monotonic_timestamps() {
        let text = "We shipped the new local subtitle alignment pipeline today. It trims leading and trailing silence cleanly without splitting any words in half.";
        let cues = split_cue_by_words(1.0, 13.0, text, 84, 5.0, Some("Speaker 1"));
        assert!(cues.len() >= 3, "expected >=3 cues for 12s span with max_dur=5s, got {}", cues.len());
        assert_eq!(cues.first().unwrap().start_s, 1.0);
        assert_eq!(cues.last().unwrap().end_s, 13.0);

        let mut prev_end = 1.0;
        let mut rejoined = Vec::new();
        for (i, cue) in cues.iter().enumerate() {
            assert!(cue.text.chars().count() <= 84, "cue exceeded max_chars: {}", cue.text);
            assert_eq!(cue.speaker.as_deref(), Some("Speaker 1"));
            assert!(cue.end_s > cue.start_s, "cue {i} must have positive duration: {cue:?}");
            assert!(cue.end_s - cue.start_s <= 5.0 + 1e-6, "cue {i} exceeded max_dur_s: {cue:?}");
            if i > 0 {
                assert_eq!(cue.start_s, prev_end, "timestamps must be contiguous & monotonic");
            }
            prev_end = cue.end_s;
            rejoined.push(cue.text.as_str());
        }
        assert_eq!(rejoined.join(" "), text);

        // Single huge word longer than max_chars is never split mid-word.
        let single = split_cue_by_words(0.0, 2.0, "supercalifragilisticexpialidocious", 10, 5.0, None);
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].text, "supercalifragilisticexpialidocious");
    }

    #[test]
    fn format_srt_and_vtt_include_speaker_prefix_when_present() {
        let segs = vec![
            TimedSegment {
                start_s: 0.0,
                end_s: 2.0,
                text: "Hello & welcome".into(),
                speaker: Some("Speaker 1".into()),
            },
            TimedSegment {
                start_s: 2.0,
                end_s: 4.0,
                text: "No speaker tag".into(),
                speaker: None,
            },
        ];
        let srt = format_srt(&segs);
        assert!(srt.contains("1\n00:00:00,000 --> 00:00:02,000\nSpeaker 1: Hello & welcome\n\n"));
        assert!(srt.contains("2\n00:00:02,000 --> 00:00:04,000\nNo speaker tag\n\n"));

        let vtt = format_vtt(&segs);
        assert!(vtt.contains("00:00:00.000 --> 00:00:02.000\n<v Speaker 1>Hello &amp; welcome</v>\n\n"));
        assert!(vtt.contains("00:00:02.000 --> 00:00:04.000\nNo speaker tag\n\n"));

        let md = format_markdown(
            &FileTranscript {
                text: "Hello & welcome No speaker tag".into(),
                segments: segs,
                timing_mode: "vad".into(),
            },
            "meeting",
        );
        assert!(md.contains("- **[00:00] Speaker 1:** Hello & welcome\n"));
        assert!(md.contains("- **[00:02]** No speaker tag\n"));

        // JSON omits speaker when None and defaults timing_mode for older payloads.
        let legacy: FileTranscript =
            serde_json::from_str(r#"{"text":"hi","segments":[{"start_s":0.0,"end_s":1.0,"text":"hi"}]}"#).unwrap();
        assert_eq!(legacy.timing_mode, "");
        assert_eq!(legacy.segments[0].speaker, None);
        let serialized = serde_json::to_string(&legacy.segments[0]).unwrap();
        assert!(!serialized.contains("speaker"));
    }
}
