//! Local dictation history stored as JSONL with optional 16 kHz mono WAV audio clips.
//!
//! Entries live in `<dir>/history.jsonl` (oldest-to-newest on disk, newest-first in memory)
//! and optional PCM clips live in `<dir>/clips/<id>.wav`.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, ensure, Context, Result};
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
    pub delivery: Option<String>,
    pub clip_file: Option<String>,
    pub captured_samples: Option<usize>,
    pub retained_samples: Option<usize>,
    pub capture_gap: bool,
    pub clip_expires_at_ms: Option<u64>,
    pub revision: Option<Revision>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Revision {
    pub raw_text: String,
    pub text: String,
    pub engine: String,
    pub language: Option<String>,
}

impl HistoryEntry {
    /// Legacy entries lack sample counts. Do not infer completeness from rounded seconds.
    pub fn clip_complete(&self) -> bool {
        self.clip_file.is_some()
            && !self.capture_gap
            && self
                .captured_samples
                .is_some_and(|n| n > 0 && self.retained_samples == Some(n))
    }

    pub fn effective_text(&self) -> &str {
        self.revision.as_ref().map_or(&self.text, |v| &v.text)
    }

    pub fn effective_raw_text(&self) -> &str {
        self.revision.as_ref().map_or(&self.raw_text, |v| &v.raw_text)
    }

    pub fn effective_engine(&self) -> &str {
        self.revision.as_ref().map_or(&self.engine, |v| &v.engine)
    }

    pub fn effective_language(&self) -> Option<&str> {
        self.revision
            .as_ref()
            .map_or(self.language.as_deref(), |v| v.language.as_deref())
    }

    pub fn learn_candidates(
        &self,
        edited: &str,
        existing: &[crate::dictionary::ReplacementRule],
    ) -> Vec<crate::learn::LearnCandidate> {
        crate::learn::extract_candidates(self.effective_text(), edited, existing)
    }

    fn detach_clip(&mut self) {
        self.clip_file = None;
        self.retained_samples = None;
        self.clip_expires_at_ms = None;
    }
}

pub struct HistoryStore {
    dir: PathBuf,
    entries: Vec<HistoryEntry>,
    next_seq: u64,
    clip_generation: u64,
}

impl HistoryStore {
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        let clips = dir.join("clips");
        fs::create_dir_all(&clips)?;
        ensure!(!clips.is_symlink(), "history clips directory cannot be a symlink");
        // Neither type of temporary file is authoritative after an interrupted write.
        remove_if_present(&dir.join("history.jsonl.tmp"))?;
        for item in fs::read_dir(&clips)? {
            let path = item?.path();
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".wav.tmp"))
            {
                remove_if_present(&path)?;
            }
        }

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
                    Err(_) => {
                        eprintln!("history: skipping corrupt line {}", idx + 1);
                    }
                }
            }
        }
        // Disk is chronological (oldest-first); keep newest-first in memory.
        entries.reverse();
        let next_seq = entries.len() as u64 + 1;

        Ok(Self {
            dir,
            entries,
            next_seq,
            clip_generation: 0,
        })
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
        if max_entries == 0 {
            return Ok(());
        }
        if entry.id.is_empty() {
            entry.id = self.next_entry_id(entry.created_at_ms);
        }
        ensure!(
            !self.entries.iter().any(|e| e.id == entry.id),
            "duplicate history entry"
        );
        let id = entry.id.clone();
        entry.detach_clip();
        entry.clip_expires_at_ms = expiry(entry.created_at_ms, retention);
        let mut next = self.entries.clone();
        next.insert(0, entry);
        let evicted = next.split_off(next.len().min(max_entries));
        self.commit(next)?;
        for old in evicted {
            self.remove_entry_clip(&old)?;
            self.remove_entry_attachments(&old)?;
        }
        if let Some(pcm) = samples.filter(|p| !p.is_empty() && retention != AudioRetention::Off) {
            self.save_clip(&id, self.clip_generation, pcm)?;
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
                    || e.revision
                        .as_ref()
                        .is_some_and(|v| v.text.to_lowercase().contains(&q) || v.raw_text.to_lowercase().contains(&q))
                    || e.text.to_lowercase().contains(&q)
                    || e.raw_text.to_lowercase().contains(&q)
            })
            .take(limit)
            .collect()
    }

    pub fn load_retry_samples(&self, id: &str) -> Result<Vec<f32>> {
        let entry = self
            .entries
            .iter()
            .find(|e| e.id == id)
            .context("History entry unavailable")?;
        ensure!(entry.clip_complete(), "Incomplete or unverified recording");
        let clip = entry.clip_file.as_deref().context("Missing clip")?;
        let samples = self.load_clip_samples(clip)?;
        ensure!(
            Some(samples.len()) == entry.captured_samples,
            "Recording length changed"
        );
        Ok(samples)
    }

    /// Accepting a preview changes only the displayed revision. Restoring the original
    /// must still work after audio expiry or deletion.
    pub fn set_revision(&mut self, id: &str, revision: Option<Revision>) -> Result<bool> {
        let Some(pos) = self.entries.iter().position(|e| e.id == id) else {
            return Ok(false);
        };
        if let Some(v) = &revision {
            ensure!(!v.text.trim().is_empty(), "Empty retry result");
            self.load_retry_samples(id)?;
        }
        let mut next = self.entries.clone();
        next[pos].revision = revision;
        self.commit(next)?;
        Ok(true)
    }

    pub fn next_entry_id(&mut self, created_at_ms: u64) -> String {
        let id = format!("{created_at_ms}-{}", self.next_seq);
        self.next_seq += 1;
        id
    }

    pub fn clip_generation(&self) -> u64 {
        self.clip_generation
    }

    pub fn invalidate_clip_writes(&mut self) {
        self.clip_generation += 1;
    }

    /// The caller holds the history lock from generation check through WAV promotion
    /// and association. Clear, revocation and deletion cannot race between those steps.
    pub fn save_clip(&mut self, id: &str, generation: u64, pcm: &[f32]) -> Result<bool> {
        if generation != self.clip_generation || pcm.is_empty() {
            return Ok(false);
        }
        let Some(pos) = self.entries.iter().position(|e| e.id == id) else {
            return Ok(false);
        };
        let entry = &self.entries[pos];
        if entry.clip_expires_at_ms.is_none() || entry.clip_file.is_some() {
            return Ok(false);
        }
        let rel = format!("clips/{}.wav", sanitize_id(id));
        let path = resolve_clip_path_in(&self.dir, &rel)?;
        ensure!(!path.try_exists()?, "A recording for this entry already exists");
        write_wav_16k_mono(&path, pcm)?;
        let mut next = self.entries.clone();
        next[pos].clip_file = Some(rel);
        next[pos].retained_samples = Some(pcm.len());
        if let Err(err) = self.commit(next) {
            remove_if_present(&path).context("Failed to remove unsaved clip")?;
            return Err(err);
        }
        Ok(true)
    }

    pub fn delete(&mut self, id: &str) -> Result<bool> {
        let Some(pos) = self.entries.iter().position(|e| e.id == id) else {
            return Ok(false);
        };
        let mut next = self.entries.clone();
        let removed = next.remove(pos);
        self.commit(next)?;
        self.remove_entry_clip(&removed)?;
        self.remove_entry_attachments(&removed)?;
        Ok(true)
    }

    pub fn clear_all(&mut self) -> Result<()> {
        self.invalidate_clip_writes();
        self.commit(Vec::new())?;
        remove_all_wavs(&self.clips_dir())?;
        remove_all_captures(&self.captures_dir())?;
        Ok(())
    }

    pub fn clear_clips(&mut self) -> Result<usize> {
        self.invalidate_clip_writes();
        let mut next = self.entries.clone();
        for entry in &mut next {
            entry.detach_clip();
        }
        self.commit(next)?;
        remove_all_wavs(&self.clips_dir())
    }

    pub fn try_prune_expired_audio(&mut self, retention: AudioRetention, now_ms: u64) -> Result<usize> {
        ensure!(!self.clips_dir().is_symlink(), "Invalid recordings directory");
        let mut next = self.entries.clone();
        let mut expired = Vec::new();
        let mut active = HashSet::new();
        let mut changed = false;
        for entry in &mut next {
            let Some(rel) = entry.clip_file.as_deref() else {
                continue;
            };
            let path = resolve_clip_path_in(&self.dir, rel)?;
            // Never extend an existing deadline. Off preserves it. Leave unknown
            // legacy ages alone until the user picks a duration or clears clips.
            if entry.created_at_ms > 0 {
                if let Some(deadline) = expiry(entry.created_at_ms, retention) {
                    if entry.clip_expires_at_ms.is_none_or(|old| deadline < old) {
                        entry.clip_expires_at_ms = Some(deadline);
                        changed = true;
                    }
                }
            }
            if entry.clip_expires_at_ms.is_some_and(|end| now_ms >= end) {
                expired.push(path);
                entry.detach_clip();
                changed = true;
            } else {
                active.insert(path);
            }
        }
        if changed {
            self.commit(next)?;
        }
        let mut removed = 0;
        for path in expired {
            if !active.contains(&path) && remove_if_present(&path)? {
                removed += 1;
            }
        }
        if retention != AudioRetention::Off {
            for item in fs::read_dir(self.clips_dir())? {
                let item = item?;
                let path = item.path();
                if path.extension().is_none_or(|ext| ext != "wav") || active.contains(&path) {
                    continue;
                }
                let Ok(modified) = item.metadata()?.modified()?.duration_since(UNIX_EPOCH) else {
                    continue;
                };
                if expiry(modified.as_millis() as u64, retention).is_some_and(|end| now_ms >= end)
                    && remove_if_present(&path)?
                {
                    removed += 1;
                }
            }
        }
        Ok(removed)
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

    fn captures_dir(&self) -> PathBuf {
        self.dir.join("captures")
    }

    pub fn save_attachments(&mut self, id: &str, pngs: &[Vec<u8>]) -> Result<Vec<String>> {
        if pngs.is_empty() {
            return Ok(Vec::new());
        }
        let Some(pos) = self.entries.iter().position(|e| e.id == id) else {
            return Ok(Vec::new());
        };
        let mut rels = Vec::with_capacity(pngs.len());
        for (idx, png) in pngs.iter().enumerate() {
            let rel = format!("captures/{}-{}.png", sanitize_id(id), idx + 1);
            let path = resolve_capture_path_in(&self.dir, &rel)?;
            crate::screen::save_png_private(&path, png)?;
            rels.push(rel);
        }
        let mut next = self.entries.clone();
        next[pos].attachments = rels.clone();
        self.commit(next)?;
        Ok(rels)
    }

    pub fn attachment_path(&self, rel: &str) -> Result<PathBuf> {
        resolve_capture_path_in(&self.dir, rel)
    }

    fn remove_entry_clip(&self, entry: &HistoryEntry) -> Result<()> {
        if let Some(rel) = &entry.clip_file {
            remove_if_present(&resolve_clip_path_in(&self.dir, rel)?)?;
        }
        Ok(())
    }

    fn remove_entry_attachments(&self, entry: &HistoryEntry) -> Result<()> {
        for rel in &entry.attachments {
            if let Ok(path) = resolve_capture_path_in(&self.dir, rel) {
                let _ = remove_if_present(&path);
            }
        }
        Ok(())
    }

    /// Publish a change in memory only after the full JSONL snapshot is on disk.
    fn commit(&mut self, entries: Vec<HistoryEntry>) -> Result<()> {
        let mut data = Vec::new();
        for entry in entries.iter().rev() {
            serde_json::to_writer(&mut data, entry)?;
            data.push(b'\n');
        }
        write_atomic(&self.dir.join("history.jsonl"), &data)?;
        self.entries = entries;
        Ok(())
    }
}

fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    let result = (|| -> std::io::Result<()> {
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        remove_if_present(Path::new(&tmp))?;
    }
    Ok(result?)
}

fn expiry(created_at_ms: u64, retention: AudioRetention) -> Option<u64> {
    Some(created_at_ms.saturating_add(retention.duration()?.as_millis() as u64))
}

fn resolve_clip_path_in(dir: &Path, clip_file: &str) -> Result<PathBuf> {
    let rel = Path::new(clip_file);
    let name = rel.strip_prefix("clips").unwrap_or(rel);
    ensure!(
        matches!(name.components().next(), Some(Component::Normal(_)))
            && name.components().count() == 1
            && name.extension().is_some_and(|ext| ext == "wav"),
        "Invalid history clip path"
    );
    let clips = dir.join("clips");
    let path = clips.join(name);
    ensure!(!clips.is_symlink() && !path.is_symlink(), "Invalid recording link");
    Ok(path)
}

fn resolve_capture_path_in(dir: &Path, rel_file: &str) -> Result<PathBuf> {
    let rel = Path::new(rel_file);
    let name = rel.strip_prefix("captures").unwrap_or(rel);
    ensure!(
        matches!(name.components().next(), Some(Component::Normal(_)))
            && name.components().count() == 1
            && name.extension().is_some_and(|ext| ext == "png"),
        "Invalid history capture path"
    );
    let captures = dir.join("captures");
    if captures.exists() {
        ensure!(!captures.is_symlink(), "Invalid captures link");
    }
    let path = captures.join(name);
    if path.exists() {
        ensure!(!path.is_symlink(), "Invalid capture link");
    }
    Ok(path)
}

fn remove_all_captures(captures_dir: &Path) -> Result<()> {
    if !captures_dir.exists() {
        return Ok(());
    }
    ensure!(!captures_dir.is_symlink(), "Invalid captures directory");
    for item in fs::read_dir(captures_dir)? {
        let path = item?.path();
        if path.extension().is_some_and(|ext| ext == "png") {
            let _ = remove_if_present(&path);
        }
    }
    Ok(())
}

fn remove_if_present(path: &Path) -> Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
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

fn remove_all_wavs(clips_dir: &Path) -> Result<usize> {
    ensure!(!clips_dir.is_symlink(), "Invalid recordings directory");
    let mut removed = 0;
    for item in fs::read_dir(clips_dir)? {
        let path = item?.path();
        if path.extension().is_some_and(|ext| ext == "wav") && remove_if_present(&path)? {
            removed += 1;
        }
    }
    Ok(removed)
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
    let riff_size = 36u32.checked_add(data_bytes).context("WAV RIFF size overflow")?;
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

    write_atomic(path, &out)
}

pub fn read_wav_16k_mono(path: &Path) -> Result<Vec<f32>> {
    let bytes = fs::read(path)?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        bail!("invalid WAV header: {}", path.display());
    }

    ensure!(
        u32::from_le_bytes(bytes[4..8].try_into()?) as usize == bytes.len() - 8,
        "Invalid WAV length"
    );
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
            ..Default::default()
        }
    }

    fn revision() -> Revision {
        Revision {
            raw_text: "revised".into(),
            text: "Revised".into(),
            engine: "apple-speech".into(),
            language: Some("fr".into()),
        }
    }

    #[test]
    fn retention_durations_labels_and_serde() {
        assert_eq!(AudioRetention::default(), AudioRetention::OneWeek);
        assert_eq!(AudioRetention::Off.duration(), None);
        assert_eq!(
            AudioRetention::OneWeek.duration(),
            Some(Duration::from_secs(7 * 86_400))
        );
        assert_eq!(
            AudioRetention::OneMonth.duration(),
            Some(Duration::from_secs(30 * 86_400))
        );
        assert_eq!(
            AudioRetention::ThreeMonths.duration(),
            Some(Duration::from_secs(90 * 86_400))
        );
        assert_eq!(
            AudioRetention::SixMonths.duration(),
            Some(Duration::from_secs(180 * 86_400))
        );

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
            .append(
                make_entry("e1", 1000, "hello world"),
                Some(&[0.1, -0.1]),
                AudioRetention::OneWeek,
                3,
            )
            .unwrap();
        store
            .append(make_entry("e2", 2000, "rust dictation"), None, AudioRetention::Off, 3)
            .unwrap();
        store
            .append(
                HistoryEntry {
                    captured_samples: Some(2),
                    ..make_entry("e3", 3000, "cadence notes")
                },
                Some(&[0.2, 0.3]),
                AudioRetention::OneWeek,
                3,
            )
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

        // A retry is a reversible revision, never a rewrite of the original.
        assert!(store.set_revision("e3", Some(revision())).unwrap());
        assert_eq!(store.search("revised", 10).len(), 1);

        // Appending e4 with max_entries=3 evicts e1 and removes e1's WAV.
        store
            .append(
                make_entry("e4", 4000, "fourth"),
                Some(&[0.5]),
                AudioRetention::OneWeek,
                3,
            )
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
        assert_eq!(reopened.entries()[1].effective_text(), "Revised");
        assert_eq!(reopened.entries()[1].effective_engine(), "apple-speech");
        assert_eq!(reopened.entries()[1].effective_language(), Some("fr"));
        assert_eq!(reopened.entries()[1].text, "cadence notes");
        assert_eq!(reopened.entries()[1].engine, "nano-q4");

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
            .append(
                make_entry("c1", 1000, "keep text"),
                Some(&[0.1, 0.2]),
                AudioRetention::OneWeek,
                10,
            )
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
                .append(
                    make_entry("fresh", fresh_ts, "fresh transcript"),
                    Some(&[0.2]),
                    retention,
                    10,
                )
                .unwrap();

            // Disabling future writes preserves earlier deadlines.
            assert_eq!(store.try_prune_expired_audio(AudioRetention::Off, now_ms).unwrap(), 1);
            assert_eq!(store.try_prune_expired_audio(retention, now_ms).unwrap(), 0);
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
            store
                .try_prune_expired_audio(AudioRetention::OneWeek, now_ms + 2 * day_ms)
                .unwrap(),
            0
        );
        assert!(orphan_wav.exists());

        // Past 7-day window: deleted.
        assert_eq!(
            store
                .try_prune_expired_audio(AudioRetention::OneWeek, now_ms + 8 * day_ms)
                .unwrap(),
            1
        );
        assert!(!orphan_wav.exists());

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn retry_requires_exact_sample_count_even_at_retention_boundary() {
        let cap = 300 * 16_000;
        let dir = temp_dir("retention-cap");
        let mut store = HistoryStore::open(&dir).unwrap();
        let samples = vec![0.01f32; cap];
        for count in [299 * 16_000, cap - 1, cap, cap + 1, 301 * 16_000, 360 * 16_000] {
            let id = count.to_string();
            let entry = HistoryEntry {
                captured_samples: Some(count),
                audio_s: count as f64 / 16_000.0,
                ..make_entry(&id, 1000, "begin ... closing phrase")
            };
            store
                .append(entry, Some(&samples[..count.min(cap)]), AudioRetention::OneWeek, 1)
                .unwrap();
            assert_eq!(store.entries()[0].clip_complete(), count <= cap);
            assert_eq!(store.load_retry_samples(&id).is_ok(), count <= cap);
            assert_eq!(store.set_revision(&id, Some(revision())).is_ok(), count <= cap);
            let reopened = HistoryStore::open(&dir).unwrap();
            let saved = &reopened.entries()[0];
            assert_eq!(saved.revision.is_some(), count <= cap);
            assert_eq!(saved.text, "begin ... closing phrase");
            assert_eq!(saved.raw_text, "begin ... closing phrase");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn legacy_interrupted_and_damaged_audio_cannot_replace_text() {
        let dir = temp_dir("legacy");
        fs::create_dir_all(dir.join("clips")).unwrap();
        fs::write(
            dir.join("history.jsonl"),
            r#"{"id":"legacy","text":"old","clip_file":"legacy.wav"}"#,
        )
        .unwrap();
        fs::write(dir.join("history.jsonl.tmp"), b"incomplete").unwrap();
        fs::write(dir.join("clips/incomplete.wav.tmp"), b"incomplete").unwrap();
        write_wav_16k_mono(&dir.join("clips/legacy.wav"), &[0.1]).unwrap();
        let mut store = HistoryStore::open(&dir).unwrap();
        assert!(!dir.join("history.jsonl.tmp").exists());
        assert!(!dir.join("clips/incomplete.wav.tmp").exists());
        assert_eq!(store.load_clip_samples("legacy.wav").unwrap().len(), 1);
        assert!(store.load_retry_samples("legacy").is_err());
        assert!(store.set_revision("legacy", Some(revision())).is_err());
        assert!(store.load_clip_samples("../legacy.wav").is_err());
        assert!(store.load_clip_samples("clips/../history.jsonl").is_err());
        assert!(store.load_clip_samples("history.jsonl").is_err());

        for (id, capture_gap) in [("gap", true), ("damaged", false)] {
            let row = HistoryEntry {
                captured_samples: Some(2),
                capture_gap,
                ..make_entry(id, 2000, "original")
            };
            store
                .append(row, Some(&[0.1, 0.2]), AudioRetention::OneWeek, 10)
                .unwrap();
        }
        assert!(store.load_retry_samples("gap").is_err());
        let path = dir.join("clips/damaged.wav");
        write_wav_16k_mono(&path, &[0.1]).unwrap();
        assert!(store.load_retry_samples("damaged").is_err());
        fs::write(&path, b"fragment").unwrap();
        assert!(store.set_revision("damaged", Some(revision())).is_err());
        assert_eq!(store.entries()[0].text, "original");
        assert!(store.entries()[0].revision.is_none());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn delayed_writer_cannot_resurrect_a_clip_or_override_revocation() {
        let dir = temp_dir("late-save");
        let mut store = HistoryStore::open(&dir).unwrap();
        for id in ["clips", "revoke", "delete", "all"] {
            store
                .append(make_entry(id, 123, id), None, AudioRetention::OneWeek, 10)
                .unwrap();
            let generation = store.clip_generation();
            match id {
                "clips" => {
                    store.clear_clips().unwrap();
                }
                "revoke" => store.invalidate_clip_writes(),
                "delete" => {
                    store.delete(id).unwrap();
                }
                _ => store.clear_all().unwrap(),
            }
            assert!(!store.save_clip(id, generation, &[0.1]).unwrap());
            assert_eq!(store.clip_disk_usage(), (0, 0));
            assert!(HistoryStore::open(&dir)
                .unwrap()
                .entries()
                .iter()
                .all(|e| e.clip_file.is_none()));
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn write_failure_does_not_change_memory_or_disk_and_restore_survives_expiry() {
        let dir = temp_dir("revision");
        let mut store = HistoryStore::open(&dir).unwrap();
        let row = HistoryEntry {
            captured_samples: Some(1),
            ..make_entry("id", 500, "original")
        };
        store.append(row, None, AudioRetention::OneWeek, 10).unwrap();
        let before = fs::read(dir.join("history.jsonl")).unwrap();
        let blocker = dir.join("history.jsonl.tmp");
        fs::create_dir(&blocker).unwrap();
        assert!(store.save_clip("id", store.clip_generation(), &[0.2]).is_err());
        assert_eq!(store.clip_disk_usage(), (0, 0));
        assert_eq!(fs::read(dir.join("history.jsonl")).unwrap(), before);
        fs::remove_dir(&blocker).unwrap();
        assert!(store.save_clip("id", store.clip_generation(), &[0.2]).unwrap());

        let before = fs::read(dir.join("history.jsonl")).unwrap();
        fs::create_dir(&blocker).unwrap();
        assert!(store.set_revision("id", Some(revision())).is_err());
        assert!(store.delete("id").is_err());
        assert!(store.clear_all().is_err());
        assert!(store
            .append(make_entry("new", 501, "new"), None, AudioRetention::Off, 1)
            .is_err());
        assert_eq!(store.clip_disk_usage().0, 1);
        assert_eq!(store.entries()[0].effective_text(), "original");
        assert_eq!(fs::read(dir.join("history.jsonl")).unwrap(), before);
        fs::remove_dir(&blocker).unwrap();

        assert!(store.set_revision("id", Some(revision())).unwrap());
        assert_eq!(
            store
                .try_prune_expired_audio(AudioRetention::Off, 500 + 7 * 86_400_000)
                .unwrap(),
            1
        );
        let mut reopened = HistoryStore::open(&dir).unwrap();
        assert_eq!(reopened.entries()[0].effective_text(), "Revised");
        assert!(reopened.set_revision("id", None).unwrap());
        assert_eq!(
            HistoryStore::open(&dir).unwrap().entries()[0].effective_text(),
            "original"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn known_expiry_can_be_shortened_but_never_extended() {
        let dir = temp_dir("expiry");
        let mut store = HistoryStore::open(&dir).unwrap();
        let day = 86_400_000;
        store
            .append(
                make_entry("clip", day, "text"),
                Some(&[0.1]),
                AudioRetention::OneMonth,
                10,
            )
            .unwrap();
        assert_eq!(
            store.try_prune_expired_audio(AudioRetention::OneWeek, 3 * day).unwrap(),
            0
        );
        let mut reopened = HistoryStore::open(&dir).unwrap();
        assert_eq!(reopened.entries()[0].clip_expires_at_ms, Some(8 * day));
        assert_eq!(
            reopened
                .try_prune_expired_audio(AudioRetention::SixMonths, 8 * day)
                .unwrap(),
            1
        );
        assert_eq!(reopened.entries()[0].text, "text");
        fs::remove_dir_all(&dir).unwrap();
    }
}
