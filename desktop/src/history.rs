//! Local dictation history stored as JSONL with optional 16 kHz mono WAV audio clips.
//!
//! Entries live in `<dir>/history.jsonl` (oldest-to-newest on disk, newest-first in memory)
//! and optional PCM clips live in `<dir>/clips/<id>.wav`.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

const WAV_SAMPLE_RATE: u32 = 16_000;
const WAV_CHANNELS: u16 = 1;
const WAV_BITS_PER_SAMPLE: u16 = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioRetention {
    Off,
    #[default]
    OneWeek,
    OneMonth,
    ThreeMonths,
    SixMonths,
}

impl AudioRetention {
    pub const ALL: [Self; 5] = [
        Self::Off,
        Self::OneWeek,
        Self::OneMonth,
        Self::ThreeMonths,
        Self::SixMonths,
    ];

    pub fn duration(&self) -> Option<Duration> {
        let days = match self {
            Self::Off => return None,
            Self::OneWeek => 7,
            Self::OneMonth => 30,
            Self::ThreeMonths => 90,
            Self::SixMonths => 180,
        };
        Some(Duration::from_secs(days * 86_400))
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::OneWeek => "1 week",
            Self::OneMonth => "1 month",
            Self::ThreeMonths => "3 months",
            Self::SixMonths => "6 months",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UtteranceSource {
    #[default]
    Hotkey,
    WakeWord,
    Cli,
    Mcp,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryEntry {
    pub id: String,
    pub created_at_ms: u64,
    pub raw_text: String,
    pub text: String,
    pub engine: String,
    pub language: Option<String>,
    pub audio_s: f64,
    pub engine_ms: f64,
    pub stop_to_text_ms: f64,
    pub source: UtteranceSource,
    pub is_command: bool,
    pub paste_failed: bool,
    pub clip_file: Option<String>,
}

pub struct HistoryStore {
    dir: PathBuf,
    entries: Vec<HistoryEntry>,
    next_seq: u64,
}

impl HistoryStore {
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(dir.join("clips"))?;

        let mut entries = Vec::new();
        let jsonl_path = dir.join("history.jsonl");
        if jsonl_path.exists() {
            let content = fs::read_to_string(&jsonl_path)?;
            for (idx, line) in content.lines().enumerate() {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                match serde_json::from_str::<HistoryEntry>(trimmed) {
                    Ok(entry) => entries.push(entry),
                    Err(err) => {
                        eprintln!("history: skipping corrupt line {}: {err}", idx + 1);
                    }
                }
            }
        }
        // Disk is chronological (oldest-first); keep newest-first in memory.
        entries.reverse();
        let next_seq = entries.len() as u64 + 1;

        Ok(Self { dir, entries, next_seq })
    }

    pub fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn entries(&self) -> &[HistoryEntry] {
        &self.entries
    }

    pub fn append(
        &mut self,
        mut entry: HistoryEntry,
        samples: Option<&[f32]>,
        retention: AudioRetention,
        max_entries: usize,
    ) -> Result<()> {
        if entry.id.is_empty() {
            entry.id = format!("{}-{}", entry.created_at_ms, self.next_seq);
        }
        self.next_seq += 1;

        if retention == AudioRetention::Off {
            entry.clip_file = None;
        } else if let Some(pcm) = samples.filter(|s| !s.is_empty()) {
            let safe_id = sanitize_id(&entry.id);
            let rel = format!("clips/{safe_id}.wav");
            let abs = self.dir.join(&rel);
            write_wav_16k_mono(&abs, pcm)?;
            entry.clip_file = Some(rel);
        }

        if max_entries == 0 {
            if let Some(rel) = entry.clip_file.take() {
                self.remove_clip_file(&rel);
            }
            if !self.entries.is_empty() {
                for old in self.entries.drain(..) {
                    if let Some(rel) = old.clip_file {
                        remove_clip_file_in(&self.dir, &rel);
                    }
                }
                self.rewrite_jsonl()?;
            }
            return Ok(());
        }

        self.entries.insert(0, entry);
        if self.entries.len() > max_entries {
            for evicted in self.entries.drain(max_entries..) {
                if let Some(rel) = evicted.clip_file {
                    remove_clip_file_in(&self.dir, &rel);
                }
            }
            self.rewrite_jsonl()?;
        } else {
            self.append_jsonl_line(&self.entries[0])?;
        }
        Ok(())
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<&HistoryEntry> {
        if limit == 0 {
            return Vec::new();
        }
        let q = query.trim().to_lowercase();
        self.entries
            .iter()
            .filter(|e| {
                q.is_empty()
                    || e.text.to_lowercase().contains(&q)
                    || e.raw_text.to_lowercase().contains(&q)
            })
            .take(limit)
            .collect()
    }

    pub fn update_retranscribed(
        &mut self,
        id: &str,
        raw_text: String,
        text: String,
        engine: String,
        language: Option<String>,
    ) -> Result<bool> {
        let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) else {
            return Ok(false);
        };
        entry.raw_text = raw_text;
        entry.text = text;
        entry.engine = engine;
        entry.language = language;
        self.rewrite_jsonl()?;
        Ok(true)
    }

    pub fn next_entry_id(&mut self, created_at_ms: u64) -> String {
        let id = format!("{created_at_ms}-{}", self.next_seq);
        self.next_seq += 1;
        id
    }

    pub fn clip_path_for_id(&self, id: &str) -> (String, PathBuf) {
        let safe_id = sanitize_id(id);
        let rel = format!("clips/{safe_id}.wav");
        let abs = self.dir.join(&rel);
        (rel, abs)
    }

    pub fn set_clip_file(&mut self, id: &str, clip_file: String) -> Result<bool> {
        let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) else {
            self.remove_clip_file(&clip_file);
            return Ok(false);
        };
        entry.clip_file = Some(clip_file);
        self.rewrite_jsonl()?;
        Ok(true)
    }

    pub fn delete(&mut self, id: &str) -> Result<bool> {
        let Some(pos) = self.entries.iter().position(|e| e.id == id) else {
            return Ok(false);
        };
        let removed = self.entries.remove(pos);
        if let Some(rel) = removed.clip_file {
            self.remove_clip_file(&rel);
        }
        self.rewrite_jsonl()?;
        Ok(true)
    }

    pub fn clear_all(&mut self) -> Result<()> {
        for entry in self.entries.drain(..) {
            if let Some(rel) = entry.clip_file {
                remove_clip_file_in(&self.dir, &rel);
            }
        }
        let _ = remove_all_wavs(&self.clips_dir());
        self.rewrite_jsonl()
    }

    pub fn clear_clips(&mut self) -> Result<usize> {
        let mut removed = 0usize;
        let mut changed = false;
        for entry in &mut self.entries {
            if let Some(rel) = entry.clip_file.take() {
                changed = true;
                if remove_clip_file_in(&self.dir, &rel) {
                    removed += 1;
                }
            }
        }
        removed += remove_all_wavs(&self.clips_dir());
        if changed {
            self.rewrite_jsonl()?;
        }
        Ok(removed)
    }

    pub fn prune_expired_audio(&mut self, retention: AudioRetention, now_ms: u64) -> usize {
        let Some(max_age) = retention.duration() else {
            // AudioRetention::Off stops saving new clips without wiping existing ones.
            return 0;
        };
        let max_age_ms = max_age.as_millis() as u64;
        let mut removed = 0usize;
        let mut changed = false;
        let mut active_clips = HashSet::new();

        for entry in &mut self.entries {
            let Some(rel) = entry.clip_file.as_deref() else {
                continue;
            };
            if now_ms.saturating_sub(entry.created_at_ms) > max_age_ms {
                let rel_owned = entry.clip_file.take().unwrap();
                changed = true;
                if remove_clip_file_in(&self.dir, &rel_owned) {
                    removed += 1;
                }
            } else if let Ok(abs) = resolve_clip_path_in(&self.dir, rel) {
                active_clips.insert(abs);
            }
        }

        if let Ok(read_dir) = fs::read_dir(self.clips_dir()) {
            for item in read_dir.flatten() {
                let path = item.path();
                if path.extension().and_then(|e| e.to_str()) != Some("wav") {
                    continue;
                }
                if active_clips.contains(&path) {
                    continue;
                }
                let mtime_ms = item
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(now_ms);
                if now_ms.saturating_sub(mtime_ms) > max_age_ms && fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
            }
        }

        if changed {
            if let Err(err) = self.rewrite_jsonl() {
                eprintln!("history: failed to rewrite jsonl after pruning: {err}");
            }
        }
        removed
    }

    pub fn clip_disk_usage(&self) -> (usize, u64) {
        let Ok(read_dir) = fs::read_dir(self.clips_dir()) else {
            return (0, 0);
        };
        let mut count = 0usize;
        let mut bytes = 0u64;
        for item in read_dir.flatten() {
            let path = item.path();
            if path.extension().and_then(|e| e.to_str()) != Some("wav") {
                continue;
            }
            if let Ok(meta) = item.metadata() {
                if meta.is_file() {
                    count += 1;
                    bytes += meta.len();
                }
            }
        }
        (count, bytes)
    }

    pub fn load_clip_samples(&self, clip_file: &str) -> Result<Vec<f32>> {
        let path = resolve_clip_path_in(&self.dir, clip_file)?;
        read_wav_16k_mono(&path)
    }

    fn clips_dir(&self) -> PathBuf {
        self.dir.join("clips")
    }

    fn remove_clip_file(&self, clip_file: &str) -> bool {
        remove_clip_file_in(&self.dir, clip_file)
    }

    fn append_jsonl_line(&self, entry: &HistoryEntry) -> Result<()> {
        let path = self.dir.join("history.jsonl");
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        let line = serde_json::to_string(entry)?;
        writeln!(file, "{line}")?;
        Ok(())
    }

    fn rewrite_jsonl(&self) -> Result<()> {
        let path = self.dir.join("history.jsonl");
        let tmp = self.dir.join("history.jsonl.tmp");
        let mut buf = String::new();
        for entry in self.entries.iter().rev() {
            buf.push_str(&serde_json::to_string(entry)?);
            buf.push('\n');
        }
        fs::write(&tmp, buf)?;
        fs::rename(tmp, path)?;
        Ok(())
    }
}

fn resolve_clip_path_in(dir: &Path, clip_file: &str) -> Result<PathBuf> {
    let rel = Path::new(clip_file);
    if rel.is_absolute()
        || rel
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
    {
        bail!("invalid clip path: {clip_file}");
    }
    let direct = dir.join(rel);
    if direct.exists() || rel.components().count() > 1 {
        Ok(direct)
    } else {
        Ok(dir.join("clips").join(rel))
    }
}

fn remove_clip_file_in(dir: &Path, clip_file: &str) -> bool {
    let Ok(path) = resolve_clip_path_in(dir, clip_file) else {
        return false;
    };
    fs::remove_file(path).is_ok()
}

fn sanitize_id(id: &str) -> String {
    let cleaned: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        "clip".to_string()
    } else {
        trimmed.to_string()
    }
}

fn remove_all_wavs(clips_dir: &Path) -> usize {
    let Ok(read_dir) = fs::read_dir(clips_dir) else {
        return 0;
    };
    let mut removed = 0usize;
    for item in read_dir.flatten() {
        let path = item.path();
        if path.extension().and_then(|e| e.to_str()) == Some("wav") && fs::remove_file(path).is_ok() {
            removed += 1;
        }
    }
    removed
}

pub fn write_wav_16k_mono(path: &Path, samples: &[f32]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let data_bytes = samples
        .len()
        .checked_mul(2)
        .and_then(|n| u32::try_from(n).ok())
        .context("WAV audio too large")?;
    let riff_size = 36u32
        .checked_add(data_bytes)
        .context("WAV RIFF size overflow")?;
    let byte_rate = WAV_SAMPLE_RATE * u32::from(WAV_CHANNELS) * u32::from(WAV_BITS_PER_SAMPLE / 8);
    let block_align = WAV_CHANNELS * (WAV_BITS_PER_SAMPLE / 8);

    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&WAV_CHANNELS.to_le_bytes());
    out.extend_from_slice(&WAV_SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&WAV_BITS_PER_SAMPLE.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());

    for &sample in samples {
        let clamped = if sample.is_nan() { 0.0 } else { sample.clamp(-1.0, 1.0) };
        let pcm = (clamped * 32767.0).round() as i16;
        out.extend_from_slice(&pcm.to_le_bytes());
    }

    let tmp = path.with_extension("wav.tmp");
    fs::write(&tmp, out)?;
    fs::rename(tmp, path)?;
    Ok(())
}

pub fn read_wav_16k_mono(path: &Path) -> Result<Vec<f32>> {
    let bytes = fs::read(path)?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        bail!("invalid WAV header: {}", path.display());
    }

    let mut pos = 12usize;
    let mut fmt_ok = false;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let chunk_id = &bytes[pos..pos + 4];
        let chunk_size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into()?) as usize;
        let payload_start = pos + 8;
        let payload_end = payload_start
            .checked_add(chunk_size)
            .filter(|&end| end <= bytes.len())
            .context("truncated WAV chunk")?;
        let payload = &bytes[payload_start..payload_end];

        if chunk_id == b"fmt " {
            if payload.len() < 16 {
                bail!("invalid WAV fmt chunk");
            }
            let audio_format = u16::from_le_bytes(payload[0..2].try_into()?);
            let channels = u16::from_le_bytes(payload[2..4].try_into()?);
            let sample_rate = u32::from_le_bytes(payload[4..8].try_into()?);
            let bits_per_sample = u16::from_le_bytes(payload[14..16].try_into()?);
            if audio_format != 1
                || channels != WAV_CHANNELS
                || sample_rate != WAV_SAMPLE_RATE
                || bits_per_sample != WAV_BITS_PER_SAMPLE
            {
                bail!(
                    "unsupported WAV format: fmt={audio_format} ch={channels} sr={sample_rate} bps={bits_per_sample}"
                );
            }
            fmt_ok = true;
        } else if chunk_id == b"data" {
            data_slice = Some(payload);
            break;
        }

        pos = payload_end + (chunk_size & 1);
    }

    if !fmt_ok {
        bail!("missing WAV fmt chunk");
    }
    let data = data_slice.context("missing WAV data chunk")?;
    if data.len() % 2 != 0 {
        bail!("odd byte count in 16-bit PCM WAV data");
    }

    let mut samples = Vec::with_capacity(data.len() / 2);
    for pair in data.chunks_exact(2) {
        let pcm = i16::from_le_bytes([pair[0], pair[1]]);
        samples.push((pcm as f32 / 32767.0).clamp(-1.0, 1.0));
    }
    Ok(samples)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cadence-hist-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn make_entry(id: &str, created_at_ms: u64, text: &str) -> HistoryEntry {
        HistoryEntry {
            id: id.into(),
            created_at_ms,
            raw_text: text.into(),
            text: text.into(),
            engine: "nano-q4".into(),
            language: Some("en".into()),
            audio_s: 1.5,
            engine_ms: 45.0,
            stop_to_text_ms: 80.0,
            source: UtteranceSource::Hotkey,
            is_command: false,
            paste_failed: false,
            clip_file: None,
        }
    }

    #[test]
    fn retention_durations_labels_and_serde() {
        assert_eq!(AudioRetention::default(), AudioRetention::OneWeek);
        assert_eq!(AudioRetention::Off.duration(), None);
        assert_eq!(AudioRetention::OneWeek.duration(), Some(Duration::from_secs(7 * 86_400)));
        assert_eq!(AudioRetention::OneMonth.duration(), Some(Duration::from_secs(30 * 86_400)));
        assert_eq!(AudioRetention::ThreeMonths.duration(), Some(Duration::from_secs(90 * 86_400)));
        assert_eq!(AudioRetention::SixMonths.duration(), Some(Duration::from_secs(180 * 86_400)));

        assert_eq!(AudioRetention::Off.label(), "off");
        assert_eq!(AudioRetention::OneWeek.label(), "1 week");
        assert_eq!(AudioRetention::OneMonth.label(), "1 month");
        assert_eq!(AudioRetention::ThreeMonths.label(), "3 months");
        assert_eq!(AudioRetention::SixMonths.label(), "6 months");

        for variant in AudioRetention::ALL {
            let json = serde_json::to_string(&variant).unwrap();
            let parsed: AudioRetention = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed, variant);
        }
    }

    #[test]
    fn wav_round_trip_writes_exact_44_byte_header() {
        let dir = temp_dir("wav");
        let wav_path = dir.join("clips/test.wav");
        let input = vec![0.0, 0.25, -0.5, 1.0, -1.0, 0.1234];
        write_wav_16k_mono(&wav_path, &input).unwrap();

        let raw = fs::read(&wav_path).unwrap();
        assert_eq!(raw.len(), 44 + input.len() * 2);
        assert_eq!(&raw[0..4], b"RIFF");
        assert_eq!(&raw[8..12], b"WAVE");
        assert_eq!(u32::from_le_bytes(raw[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u16::from_le_bytes(raw[22..24].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(raw[34..36].try_into().unwrap()), 16);

        let decoded = read_wav_16k_mono(&wav_path).unwrap();
        assert_eq!(decoded.len(), input.len());
        for (a, b) in input.iter().zip(decoded.iter()) {
            assert!((a - b).abs() < 1e-4, "expected {a}, got {b}");
        }

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn jsonl_persistence_search_retranscribe_delete_and_eviction() {
        let dir = temp_dir("jsonl");
        let mut store = HistoryStore::open(&dir).unwrap();

        store
            .append(make_entry("e1", 1000, "hello world"), Some(&[0.1, -0.1]), AudioRetention::OneWeek, 3)
            .unwrap();
        store
            .append(make_entry("e2", 2000, "rust dictation"), None, AudioRetention::Off, 3)
            .unwrap();
        store
            .append(make_entry("e3", 3000, "cadence notes"), Some(&[0.2, 0.3]), AudioRetention::OneWeek, 3)
            .unwrap();

        assert_eq!(store.entries().len(), 3);
        assert_eq!(store.entries()[0].id, "e3");
        assert!(store.entries()[0].clip_file.is_some());
        assert!(store.entries()[1].clip_file.is_none());
        assert_eq!(store.clip_disk_usage().0, 2);

        let samples = store
            .load_clip_samples(store.entries()[0].clip_file.as_deref().unwrap())
            .unwrap();
        assert_eq!(samples.len(), 2);

        // Search newest-first across text/raw_text.
        assert_eq!(store.search("dictation", 10).len(), 1);
        assert_eq!(store.search("", 2).len(), 2);

        // Update retranscribed text.
        assert!(store
            .update_retranscribed(
                "e2",
                "rusty dictation".into(),
                "Rusty dictation".into(),
                "whisper".into(),
                Some("en".into()),
            )
            .unwrap());

        // Appending e4 with max_entries=3 evicts e1 and removes e1's WAV.
        store
            .append(make_entry("e4", 4000, "fourth"), Some(&[0.5]), AudioRetention::OneWeek, 3)
            .unwrap();
        assert_eq!(store.entries().len(), 3);
        assert!(!dir.join("clips/e1.wav").exists());

        // Corrupt line in JSONL is skipped gracefully on reopen.
        OpenOptions::new()
            .append(true)
            .open(dir.join("history.jsonl"))
            .unwrap()
            .write_all(b"{corrupt json line\n")
            .unwrap();

        let mut reopened = HistoryStore::open(&dir).unwrap();
        assert_eq!(reopened.entries().len(), 3);
        assert_eq!(reopened.entries()[2].text, "Rusty dictation");
        assert_eq!(reopened.entries()[2].engine, "whisper");

        // Delete removes entry and its WAV clip.
        assert!(reopened.delete("e3").unwrap());
        assert!(!dir.join("clips/e3.wav").exists());
        assert_eq!(reopened.entries().len(), 2);

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn clear_clips_and_clear_all() {
        let dir = temp_dir("clear");
        let mut store = HistoryStore::open(&dir).unwrap();
        store
            .append(make_entry("c1", 1000, "keep text"), Some(&[0.1, 0.2]), AudioRetention::OneWeek, 10)
            .unwrap();
        assert_eq!(store.clip_disk_usage().0, 1);

        store.clear_clips().unwrap();
        assert_eq!(store.clip_disk_usage(), (0, 0));
        assert_eq!(store.entries().len(), 1);
        assert_eq!(store.entries()[0].clip_file, None);

        let reopened = HistoryStore::open(&dir).unwrap();
        assert_eq!(reopened.entries().len(), 1);
        assert_eq!(reopened.entries()[0].text, "keep text");

        let mut store2 = reopened;
        store2.clear_all().unwrap();
        assert!(store2.entries().is_empty());
        assert_eq!(HistoryStore::open(&dir).unwrap().entries().len(), 0);

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn prune_expired_audio_for_all_retention_windows_and_orphans() {
        let dir = temp_dir("prune");
        let day_ms: u64 = 86_400_000;
        let now_ms = HistoryStore::now_ms();

        let windows = [
            (AudioRetention::OneWeek, 7),
            (AudioRetention::OneMonth, 30),
            (AudioRetention::ThreeMonths, 90),
            (AudioRetention::SixMonths, 180),
        ];

        for (retention, days) in windows {
            let sub = dir.join(format!("w-{days}"));
            let mut store = HistoryStore::open(&sub).unwrap();
            let old_ts = now_ms - (days * day_ms + 1000);
            let fresh_ts = now_ms - (days * day_ms - 10_000);

            store
                .append(make_entry("old", old_ts, "old transcript"), Some(&[0.1]), retention, 10)
                .unwrap();
            store
                .append(make_entry("fresh", fresh_ts, "fresh transcript"), Some(&[0.2]), retention, 10)
                .unwrap();

            // AudioRetention::Off must NOT wipe previously saved clips.
            assert_eq!(store.prune_expired_audio(AudioRetention::Off, now_ms), 0);
            assert_eq!(store.clip_disk_usage().0, 2);

            // Prune with the retention window removes only the expired WAV while preserving text.
            assert_eq!(store.prune_expired_audio(retention, now_ms), 1);
            assert_eq!(store.entries().len(), 2);
            let old_entry = store.entries().iter().find(|e| e.id == "old").unwrap();
            let fresh_entry = store.entries().iter().find(|e| e.id == "fresh").unwrap();
            assert_eq!(old_entry.clip_file, None);
            assert_eq!(old_entry.text, "old transcript");
            assert!(fresh_entry.clip_file.is_some());
            assert_eq!(store.clip_disk_usage().0, 1);
        }

        // Orphaned WAV older than cutoff (simulating future now_ms past retention window) is deleted;
        // recent orphaned WAV inside the window is retained.
        let orphan_dir = dir.join("orphan");
        let mut store = HistoryStore::open(&orphan_dir).unwrap();
        let orphan_wav = orphan_dir.join("clips/orphan.wav");
        write_wav_16k_mono(&orphan_wav, &[0.3, -0.3]).unwrap();

        // Inside 7-day window: kept.
        assert_eq!(
            store.prune_expired_audio(AudioRetention::OneWeek, now_ms + 2 * day_ms),
            0
        );
        assert!(orphan_wav.exists());

        // Past 7-day window: deleted.
        assert_eq!(
            store.prune_expired_audio(AudioRetention::OneWeek, now_ms + 8 * day_ms),
            1
        );
        assert!(!orphan_wav.exists());

        fs::remove_dir_all(&dir).unwrap();
    }
}
