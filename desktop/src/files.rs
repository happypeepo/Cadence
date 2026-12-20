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

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TimedSegment {
    pub start_s: f64,
    pub end_s: f64,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FileTranscript {
    pub text: String,
    pub segments: Vec<TimedSegment>,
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
        let text = escape_srt_text(&seg.text);
        if text.is_empty() {
            continue;
        }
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
        let text = escape_vtt_text(&seg.text);
        if text.is_empty() {
            continue;
        }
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
        out.push_str(&format!("- **[{m:02}:{s:02}]** {text}\n"));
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

pub fn transcribe(input: &str, engine: &str, language: Option<&str>) -> Result<String> {
    Ok(transcribe_timed(input, engine, language)?.text)
}

pub fn transcribe_timed(input: &str, engine: &str, language: Option<&str>) -> Result<FileTranscript> {
    run_timed(input, engine, language, |seconds| {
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
    mut progress: impl FnMut(f64) -> Result<()>,
) -> Result<FileTranscript> {
    let reader: Box<dyn Read> = if input == "-" {
        Box::new(std::io::stdin().lock())
    } else {
        open_media(Path::new(input))?
    };
    let entry = runnable_engines()
        .iter()
        .find(|e| e.id == engine && matches!(e.runtime.as_str(), "rust" | "gguf"))
        .context("Choose an available local Nano engine")?;
    let p = paths();
    let root = if entry.model_path(&p.models).is_dir() {
        p.models.clone()
    } else {
        config_dir()
    };
    entry
        .verify_cached(&root)
        .context("Install or repair this model in Cadence first")?;
    progress(0.)?;
    let mut host = EngineHost::start(entry, &root, &p.hosts, Duration::from_secs(60))?;
    Speech::from_info(&host.info()?)
        .check(language)
        .map_err(anyhow::Error::msg)?;
    let mut parts = Vec::new();
    let mut segments = Vec::new();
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
                parts.push(trimmed.to_owned());
                segments.push(TimedSegment { start_s, end_s, text: trimmed.to_owned() });
            }
        }
        progress(end_s)
    })?;
    let text = segment::join_segments(parts.iter().map(String::as_str), language);
    Ok(FileTranscript { text, segments })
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
            TimedSegment { start_s: 0.0, end_s: 3.25, text: "Hello world.".into() },
            TimedSegment { start_s: 65.5, end_s: 70.0, text: "Second line.".into() },
            TimedSegment { start_s: 71.0, end_s: 72.0, text: "   ".into() },
        ];
        let srt = format_srt(&segs);
        assert!(srt.contains("1\n00:00:00,000 --> 00:00:03,250\nHello world.\n\n"));
        assert!(srt.contains("2\n00:01:05,500 --> 00:01:10,000\nSecond line.\n\n"));
        assert!(!srt.contains("\n3\n"));

        let vtt = format_vtt(&segs);
        assert!(vtt.starts_with("WEBVTT\n\n"));
        assert!(vtt.contains("00:00:00.000 --> 00:00:03.250\nHello world.\n\n"));
        assert!(vtt.contains("00:01:05.500 --> 00:01:10.000\nSecond line.\n\n"));

        let md = format_markdown(&FileTranscript { text: "Hello world. Second line.".into(), segments: segs }, "demo");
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
            TimedSegment { start_s: 0.0, end_s: 2.0, text: raw.into() },
            TimedSegment { start_s: 2.0, end_s: 3.0, text: " \r\n\n ".into() },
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
}
