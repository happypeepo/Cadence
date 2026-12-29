//! Local Notetaker with automatic visual-diff screenshots, timeline alignment, and Markdown export.
//!
//! Reuses Cadence's existing audio capture (`capture::start_controlled`), `Segmenter`, and
//! `EngineManager` (`transcribe_with_restart`), pairing them with an on-demand `Condvar`-paced
//! screenshot probe worker that exits immediately when Notetaker stops.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};

use crate::capture;
use crate::engine::EngineManager;
use crate::screen::{format_offset, sanitize_stem, save_png_private, CaptureError, ScreenCapturer};
use crate::segment::{self, Segmenter};
use crate::visual_diff::{
    CaptureSensitivity, ChangeDetector, DiffAction, FrameProbe, NORMAL_POLL_MS, SETTLE_POLL_MS,
};
use crate::{transcribe_with_restart, Msg};

/// Legacy advisory screenshot threshold; auto-screenshots are no longer silently capped.
pub const MAX_NOTE_SCREENSHOTS: usize = 120;
/// Legacy advisory note count threshold; `NoteStore::save` never silently evicts notes.
pub const MAX_NOTES_COUNT: usize = 200;
/// Maximum buffered 16 kHz mono PCM samples per audio channel (60 seconds).
pub const MAX_BUFFERED_PCM_SAMPLES: usize = 60 * 16_000;

static EXPORT_NONCE: AtomicU64 = AtomicU64::new(1);

fn ensure_private_dir(path: &Path) -> Result<()> {
    if path.exists() {
        ensure!(!path.is_symlink(), "directory cannot be a symlink");
    }
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn is_empty_or_underscores(s: &str) -> bool {
    s.is_empty() || s.chars().all(|c| c == '_')
}

fn short_note_id(note_id: &str) -> String {
    let clean: String = sanitize_stem(note_id)
        .chars()
        .filter(|c| *c != '_')
        .collect();
    if !clean.is_empty() && clean.len() <= 10 {
        return clean;
    }
    // Deterministic 32-bit FNV-1a hex suffix avoids collisions on long shared-prefix IDs.
    let mut hash: u32 = 0x811c_9dc5;
    for b in note_id.as_bytes() {
        hash ^= *b as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{hash:08x}")
}

fn pick_assets_dir_name(parent: &Path, raw_stem: &str, note_id: &str) -> String {
    let sanitized = sanitize_stem(raw_stem);
    let short_id = short_note_id(note_id);
    let needs_disambig =
        is_empty_or_underscores(&sanitized) || (sanitized == "item" && raw_stem.is_empty());
    let base_stem = if is_empty_or_underscores(&sanitized) {
        "note"
    } else {
        sanitized.as_str()
    };
    let primary = if needs_disambig {
        format!("{base_stem}_{short_id}_assets")
    } else {
        format!("{base_stem}_assets")
    };
    if !parent.join(&primary).exists() {
        return primary;
    }
    let fallback = format!("{base_stem}_{short_id}_assets");
    if !parent.join(&fallback).exists() {
        return fallback;
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{base_stem}_{short_id}_{n}_assets");
        if !parent.join(&candidate).exists() {
            return candidate;
        }
        n += 1;
    }
}

/// Appends `chunk` into `buf`, dropping oldest samples past `max_samples` and advancing `consumed`
/// so stream timestamps remain accurate without unbounded memory growth.
pub(crate) fn append_bounded_pcm(
    buf: &mut Vec<f32>,
    consumed: &mut usize,
    chunk: &[f32],
    max_samples: usize,
) {
    buf.extend_from_slice(chunk);
    if buf.len() > max_samples {
        let drop_n = buf.len() - max_samples;
        buf.drain(..drop_n);
        *consumed += drop_n;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Speaker {
    Me,
    Remote,
    RemoteCluster(u8),
    Cluster(u8),
}

impl Speaker {
    pub fn label(&self) -> String {
        match self {
            Speaker::Me => "Me".into(),
            Speaker::Remote => "Remote".into(),
            Speaker::RemoteCluster(n) => format!("Remote {}", n.saturating_add(1)),
            Speaker::Cluster(n) => format!("Speaker {}", n.saturating_add(1)),
        }
    }
}

/// Assigns diarized cluster labels to `segments`.
/// When `dual` is true, `Speaker::Me` segments are preserved and others become `Speaker::RemoteCluster(n)`.
/// When `dual` is false, all labeled segments become `Speaker::Cluster(n)`.
pub fn assign_speaker_clusters(segments: &mut [NoteSegment], labels: &[usize], dual: bool) {
    for (seg, &cluster) in segments.iter_mut().zip(labels.iter()) {
        if dual && seg.speaker == Some(Speaker::Me) {
            continue;
        }
        let idx = cluster.min(u8::MAX as usize) as u8;
        seg.speaker = Some(if dual {
            Speaker::RemoteCluster(idx)
        } else {
            Speaker::Cluster(idx)
        });
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NoteSegment {
    pub id: u64,
    pub offset_s: f64,
    pub end_s: f64,
    pub text: String,
    pub raw_text: String,
    pub speaker: Option<Speaker>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShotTrigger {
    #[default]
    Auto,
    Manual,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NoteShot {
    pub id: String,
    pub offset_s: f64,
    pub file: String,
    pub width: u32,
    pub height: u32,
    pub trigger: ShotTrigger,
    pub change_score: f32,
    pub dhash: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NoteSession {
    pub id: String,
    pub title: String,
    pub created_at_ms: u64,
    pub ended_at_ms: Option<u64>,
    pub duration_s: f64,
    pub engine: String,
    pub language: Option<String>,
    pub auto_screenshots: bool,
    pub segments: Vec<NoteSegment>,
    pub screenshots: Vec<NoteShot>,
    pub my_thoughts: String,
    pub summary: Option<String>,
}

impl NoteSession {
    pub fn full_transcript(&self) -> String {
        self.segments
            .iter()
            .map(|s| s.text.trim())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn word_count(&self) -> usize {
        self.segments
            .iter()
            .map(|s| s.text.split_whitespace().count())
            .sum()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum TimelineItem<'a> {
    Segment(&'a NoteSegment, Vec<&'a NoteShot>),
    OrphanShot(&'a NoteShot),
}

/// Deterministically places every screenshot inline beneath the segment during/preceding its capture time.
pub fn align_timeline(note: &NoteSession) -> Vec<TimelineItem<'_>> {
    if note.segments.is_empty() {
        return note
            .screenshots
            .iter()
            .map(TimelineItem::OrphanShot)
            .collect();
    }

    let mut grouped: Vec<Vec<&NoteShot>> = vec![Vec::new(); note.segments.len()];
    let mut orphans: Vec<&NoteShot> = Vec::new();

    for shot in &note.screenshots {
        // Find the latest segment whose start offset <= shot.offset_s, or if inside [offset_s, end_s].
        let mut target_idx = None;
        for (i, seg) in note.segments.iter().enumerate() {
            if shot.offset_s >= seg.offset_s && shot.offset_s <= seg.end_s {
                target_idx = Some(i);
                break;
            }
            if seg.offset_s <= shot.offset_s {
                target_idx = Some(i);
            }
        }
        match target_idx {
            Some(idx) => grouped[idx].push(shot),
            None => orphans.push(shot),
        }
    }

    let mut items = Vec::with_capacity(orphans.len() + note.segments.len());
    for shot in orphans {
        items.push(TimelineItem::OrphanShot(shot));
    }
    for (seg, shots) in note.segments.iter().zip(grouped) {
        items.push(TimelineItem::Segment(seg, shots));
    }
    items
}

pub fn to_markdown(note: &NoteSession, image_prefix: Option<&str>) -> String {
    let mut out = String::new();
    let title = if note.title.trim().is_empty() {
        "Untitled note"
    } else {
        note.title.trim()
    };
    out.push_str(&format!("# {title}\n\n"));
    out.push_str(&format!(
        "- Duration: {}\n- Engine: {}\n- Screenshots: {}\n",
        format_offset(note.duration_s),
        note.engine,
        note.screenshots.len()
    ));
    if let Some(lang) = &note.language {
        out.push_str(&format!("- Language: {lang}\n"));
    }
    out.push('\n');

    if let Some(summary) = note.summary.as_deref().filter(|s| !s.trim().is_empty()) {
        out.push_str("## Summary\n\n");
        out.push_str(summary.trim());
        out.push_str("\n\n");
    }

    if !note.my_thoughts.trim().is_empty() {
        out.push_str("## My thoughts\n\n");
        out.push_str(note.my_thoughts.trim());
        out.push_str("\n\n");
    }

    out.push_str("## Transcript\n\n");
    for item in align_timeline(note) {
        match item {
            TimelineItem::OrphanShot(shot) => {
                let path = match image_prefix {
                    Some(prefix) => format!("{prefix}/{}", Path::new(&shot.file).file_name().and_then(|n| n.to_str()).unwrap_or(&shot.file)),
                    None => shot.file.clone(),
                };
                out.push_str(&format!(
                    "**[{}]** *Screenshot ({})*\n\n![Screenshot at {}]({path})\n\n",
                    format_offset(shot.offset_s),
                    match shot.trigger {
                        ShotTrigger::Auto => "auto",
                        ShotTrigger::Manual => "manual",
                    },
                    format_offset(shot.offset_s)
                ));
            }
            TimelineItem::Segment(seg, shots) => {
                match seg.speaker {
                    Some(sp) => out.push_str(&format!(
                        "**[{}] {}:** {}\n\n",
                        format_offset(seg.offset_s),
                        sp.label(),
                        seg.text.trim()
                    )),
                    None => out.push_str(&format!(
                        "**[{}]** {}\n\n",
                        format_offset(seg.offset_s),
                        seg.text.trim()
                    )),
                }
                for shot in shots {
                    let path = match image_prefix {
                        Some(prefix) => format!("{prefix}/{}", Path::new(&shot.file).file_name().and_then(|n| n.to_str()).unwrap_or(&shot.file)),
                        None => shot.file.clone(),
                    };
                    out.push_str(&format!(
                        "![Screenshot at {} ({})]({path})\n\n",
                        format_offset(shot.offset_s),
                        match shot.trigger {
                            ShotTrigger::Auto => "auto",
                            ShotTrigger::Manual => "manual",
                        }
                    ));
                }
            }
        }
    }
    out
}

/// Safe atomic Markdown export: copies all shot PNGs into a temp dir first, writes `.md` to a
/// temp file with `sync_all()`, then atomically publishes both without overwriting or leaving partials.
pub fn export_markdown(note: &NoteSession, store: &NoteStore, out_path: &Path) -> Result<()> {
    ensure!(out_path.is_absolute(), "Enter an absolute output path");
    ensure!(
        out_path.extension().and_then(|x| x.to_str()) == Some("md"),
        "Choose a .md file path"
    );
    ensure!(!out_path.exists(), "Choose a new file path (existing files are never overwritten)");

    let parent = out_path.parent().context("missing export parent")?;
    fs::create_dir_all(parent)?;

    let raw_stem = out_path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let stem_for_tmp = {
        let s = sanitize_stem(raw_stem);
        if is_empty_or_underscores(&s) { "note".to_string() } else { s }
    };
    let nonce = format!("{}-{}", std::process::id(), EXPORT_NONCE.fetch_add(1, Ordering::Relaxed));

    let assets_dir_name = pick_assets_dir_name(parent, raw_stem, &note.id);
    let prefix = if note.screenshots.is_empty() {
        None
    } else {
        Some(assets_dir_name.as_str())
    };
    let md = to_markdown(note, prefix);

    // Stage all screenshot PNGs into a private temp dir first; abort cleanly if any copy fails.
    let tmp_assets_dir = if note.screenshots.is_empty() {
        None
    } else {
        let staged = parent.join(format!(".{assets_dir_name}.{nonce}.tmp"));
        ensure_private_dir(&staged)?;
        for shot in &note.screenshots {
            let copy_res = (|| -> Result<()> {
                let src = store.shot_path(&note.id, &shot.file)?;
                let name = src.file_name().context("screenshot missing filename")?;
                let bytes = fs::read(&src)
                    .with_context(|| format!("missing screenshot {}", shot.file))?;
                save_png_private(&staged.join(name), &bytes)?;
                Ok(())
            })();
            if let Err(err) = copy_res {
                let _ = fs::remove_dir_all(&staged);
                return Err(err);
            }
        }
        Some(staged)
    };

    // Write Markdown to a temp file and fsync before publishing anything.
    let tmp_md = parent.join(format!(".{stem_for_tmp}.{nonce}.md.tmp"));
    let write_res = (|| -> Result<()> {
        let mut opts = OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .create_new(true)
            .write(true)
            .open(&tmp_md)
            .context("Choose a new file in a writable folder")?;
        file.write_all(md.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_md);
        if let Some(staged) = &tmp_assets_dir {
            let _ = fs::remove_dir_all(staged);
        }
        return Err(err);
    }

    // Atomically publish assets directory first, then the `.md` file without overwriting.
    let final_assets_dir = tmp_assets_dir.as_ref().map(|_| parent.join(&assets_dir_name));
    if let (Some(staged), Some(dest)) = (&tmp_assets_dir, &final_assets_dir) {
        if dest.exists() {
            let _ = fs::remove_file(&tmp_md);
            let _ = fs::remove_dir_all(staged);
            bail!("Assets folder already exists: {}", dest.display());
        }
        if let Err(err) = fs::rename(staged, dest) {
            let _ = fs::remove_file(&tmp_md);
            let _ = fs::remove_dir_all(staged);
            return Err(err.into());
        }
    }

    #[cfg(unix)]
    let publish_res = fs::hard_link(&tmp_md, out_path)
        .map_err(anyhow::Error::from)
        .and_then(|()| {
            let _ = fs::remove_file(&tmp_md);
            Ok(())
        });
    #[cfg(not(unix))]
    let publish_res = if out_path.exists() {
        Err(anyhow::anyhow!("Choose a new file path (existing files are never overwritten)"))
    } else {
        fs::rename(&tmp_md, out_path).map_err(anyhow::Error::from)
    };

    if let Err(err) = publish_res {
        let _ = fs::remove_file(&tmp_md);
        if let Some(dest) = &final_assets_dir {
            let _ = fs::remove_dir_all(dest);
        }
        return Err(err);
    }
    Ok(())
}

/// Persistent local store in `<config_dir>/notes/`.
pub struct NoteStore {
    dir: PathBuf,
    notes: Vec<NoteSession>,
    next_seq: u64,
}

impl NoteStore {
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        if dir.exists() {
            ensure!(!dir.is_symlink(), "notes directory cannot be a symlink");
        }
        ensure_private_dir(&dir)?;

        let mut notes = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if !path.is_dir() || path.is_symlink() {
                continue;
            }
            let json_path = path.join("note.json");
            if !json_path.is_file() {
                continue;
            }
            if let Ok(raw) = fs::read_to_string(&json_path) {
                if let Ok(note) = serde_json::from_str::<NoteSession>(&raw) {
                    notes.push(note);
                }
            }
        }
        notes.sort_by(|a, b| b.created_at_ms.cmp(&a.created_at_ms));
        let next_seq = notes.len() as u64 + 1;
        Ok(Self {
            dir,
            notes,
            next_seq,
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn notes(&self) -> &[NoteSession] {
        &self.notes
    }

    pub fn next_id(&mut self, created_at_ms: u64) -> String {
        let id = format!("note-{created_at_ms}-{}", self.next_seq);
        self.next_seq += 1;
        id
    }

    pub fn list(&self, query: &str, limit: usize) -> Vec<&NoteSession> {
        if limit == 0 {
            return Vec::new();
        }
        let q = query.trim().to_lowercase();
        self.notes
            .iter()
            .filter(|n| {
                q.is_empty()
                    || n.title.to_lowercase().contains(&q)
                    || n.my_thoughts.to_lowercase().contains(&q)
                    || n.summary.as_deref().is_some_and(|s| s.to_lowercase().contains(&q))
                    || n.segments
                        .iter()
                        .any(|seg| seg.text.to_lowercase().contains(&q))
            })
            .take(limit)
            .collect()
    }

    pub fn get(&self, id: &str) -> Option<&NoteSession> {
        self.notes.iter().find(|n| n.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut NoteSession> {
        self.notes.iter_mut().find(|n| n.id == id)
    }

    fn note_dir_in(root: &Path, note_id: &str) -> Result<PathBuf> {
        let clean = sanitize_stem(note_id);
        ensure!(!clean.is_empty(), "invalid note id");
        let d = root.join(clean);
        if d.exists() {
            ensure!(!d.is_symlink(), "note folder cannot be a symlink");
        }
        Ok(d)
    }

    fn note_dir(&self, note_id: &str) -> Result<PathBuf> {
        Self::note_dir_in(&self.dir, note_id)
    }

    /// Updates the in-memory note list immediately (zero disk I/O), sorted newest-first.
    pub fn upsert_in_memory(&mut self, note: NoteSession) {
        if let Some(pos) = self.notes.iter().position(|n| n.id == note.id) {
            self.notes[pos] = note;
        } else {
            self.notes.insert(0, note);
        }
        self.notes
            .sort_by(|a, b| b.created_at_ms.cmp(&a.created_at_ms));
    }

    /// Atomically writes `note.json` inside `<root>/<note_id>/` with `0700` dirs and `0600` file.
    pub fn write_note_file(root: &Path, note: &NoteSession) -> Result<()> {
        ensure!(!note.id.trim().is_empty(), "note id required");
        ensure_private_dir(root)?;
        let ndir = Self::note_dir_in(root, &note.id)?;
        ensure_private_dir(&ndir)?;
        ensure_private_dir(&ndir.join("shots"))?;
        let json_path = ndir.join("note.json");
        let tmp = ndir.join("note.json.tmp");
        if tmp.exists() {
            let _ = fs::remove_file(&tmp);
        }
        let body = serde_json::to_vec_pretty(note)?;
        let mut opts = OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.create_new(true).write(true).open(&tmp)?;
        file.write_all(&body)?;
        file.sync_all()?;
        drop(file);
        if let Err(err) = fs::rename(&tmp, &json_path) {
            let _ = fs::remove_file(&tmp);
            return Err(err.into());
        }
        Ok(())
    }

    pub fn save(&mut self, note: NoteSession) -> Result<()> {
        Self::write_note_file(&self.dir, &note)?;
        self.upsert_in_memory(note);
        Ok(())
    }

    pub fn save_shot_png(&self, note_id: &str, shot_id: &str, png: &[u8]) -> Result<String> {
        let ndir = self.note_dir(note_id)?;
        ensure_private_dir(&ndir)?;
        ensure_private_dir(&ndir.join("shots"))?;
        let rel = format!("shots/{}.png", sanitize_stem(shot_id));
        let path = self.resolve_rel_in(&ndir, &rel)?;
        save_png_private(&path, png)?;
        Ok(rel)
    }

    pub fn shot_path(&self, note_id: &str, rel_file: &str) -> Result<PathBuf> {
        let ndir = self.note_dir(note_id)?;
        self.resolve_rel_in(&ndir, rel_file)
    }

    fn resolve_rel_in(&self, ndir: &Path, rel: &str) -> Result<PathBuf> {
        let p = Path::new(rel);
        let mut comps = p.components();
        match (comps.next(), comps.next(), comps.next()) {
            (Some(Component::Normal(dir)), Some(Component::Normal(file)), None)
                if dir == "shots" =>
            {
                let name = file.to_str().context("non-UTF8 filename")?;
                ensure!(name.ends_with(".png"), "screenshot must be a .png");
                let shots = ndir.join("shots");
                if shots.exists() {
                    ensure!(!shots.is_symlink(), "shots folder cannot be a symlink");
                }
                let full = shots.join(file);
                if full.exists() {
                    ensure!(!full.is_symlink(), "screenshot cannot be a symlink");
                }
                Ok(full)
            }
            _ => bail!("invalid screenshot path"),
        }
    }

    pub fn remove_shot(&mut self, note_id: &str, shot_id: &str) -> Result<bool> {
        let Some(pos) = self.notes.iter().position(|n| n.id == note_id) else {
            return Ok(false);
        };
        let mut updated = self.notes[pos].clone();
        let Some(spos) = updated.screenshots.iter().position(|s| s.id == shot_id) else {
            return Ok(false);
        };
        let removed = updated.screenshots.remove(spos);
        self.save(updated)?;
        if let Ok(path) = self.shot_path(note_id, &removed.file) {
            let _ = fs::remove_file(path);
        }
        Ok(true)
    }

    pub fn delete(&mut self, id: &str) -> Result<bool> {
        let Some(pos) = self.notes.iter().position(|n| n.id == id) else {
            return Ok(false);
        };
        self.notes.remove(pos);
        if let Ok(d) = self.note_dir(id) {
            if d.exists() {
                fs::remove_dir_all(d)?;
            }
        }
        Ok(true)
    }

    pub fn clear_all(&mut self) -> Result<()> {
        let ids: Vec<String> = self.notes.iter().map(|n| n.id.clone()).collect();
        self.notes.clear();
        for id in ids {
            if let Ok(d) = self.note_dir(&id) {
                if d.exists() {
                    let _ = fs::remove_dir_all(d);
                }
            }
        }
        Ok(())
    }

    pub fn disk_usage(&self) -> (usize, usize, u64) {
        let notes = self.notes.len();
        let shots: usize = self.notes.iter().map(|n| n.screenshots.len()).sum();
        let mut bytes = 0u64;
        for note in &self.notes {
            for s in &note.screenshots {
                if let Ok(p) = self.shot_path(&note.id, &s.file) {
                    if let Ok(m) = fs::metadata(p) {
                        bytes = bytes.saturating_add(m.len());
                    }
                }
            }
        }
        (notes, shots, bytes)
    }
}

enum NoteWriteCmd {
    Write { dir: PathBuf, note: NoteSession },
    Flush(Sender<()>),
}

/// Dedicated background writer that keeps `note.json` serialization + `sync_all()` off the UI thread.
pub struct NoteWriter {
    tx: Option<Sender<NoteWriteCmd>>,
    handle: Option<JoinHandle<()>>,
}

impl Default for NoteWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl NoteWriter {
    pub fn new() -> Self {
        let (tx, rx) = channel::<NoteWriteCmd>();
        let handle = std::thread::Builder::new()
            .name("cadence-note-writer".into())
            .spawn(move || {
                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        NoteWriteCmd::Write { dir, note } => {
                            if let Err(e) = NoteStore::write_note_file(&dir, &note) {
                                eprintln!("note writer: failed to persist {}: {e:#}", note.id);
                            }
                        }
                        NoteWriteCmd::Flush(ack) => {
                            let _ = ack.send(());
                        }
                    }
                }
            })
            .ok();
        Self {
            tx: Some(tx),
            handle,
        }
    }

    pub fn enqueue(&self, dir: PathBuf, note: NoteSession) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(NoteWriteCmd::Write { dir, note });
        }
    }

    pub fn flush(&self) {
        if let Some(tx) = &self.tx {
            let (ack_tx, ack_rx) = channel();
            if tx.send(NoteWriteCmd::Flush(ack_tx)).is_ok() {
                let _ = ack_rx.recv();
            }
        }
    }
}

impl Drop for NoteWriter {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

// -----------------------------------------------------------------------------
// Live Notetaker Workers (audio segmenter + Condvar-paced auto-screenshot probe)
// -----------------------------------------------------------------------------

pub struct ShotSignal {
    state: Mutex<ShotControlState>,
    cvar: Condvar,
}

struct ShotControlState {
    stop: bool,
    auto_enabled: bool,
    privacy_paused: bool,
    sensitivity: CaptureSensitivity,
    manual_pending: bool,
    battery_throttling: bool,
}

impl ShotSignal {
    pub fn new(auto_enabled: bool, sensitivity: CaptureSensitivity) -> Self {
        Self {
            state: Mutex::new(ShotControlState {
                stop: false,
                auto_enabled,
                privacy_paused: false,
                sensitivity,
                manual_pending: false,
                battery_throttling: true,
            }),
            cvar: Condvar::new(),
        }
    }

    pub fn set_battery_throttling(&self, enabled: bool) {
        let mut st = self.state.lock().unwrap();
        if st.battery_throttling != enabled {
            st.battery_throttling = enabled;
            self.cvar.notify_all();
        }
    }

    pub fn set_privacy_paused(&self, paused: bool) {
        let mut st = self.state.lock().unwrap();
        if st.privacy_paused != paused {
            st.privacy_paused = paused;
            if paused {
                st.manual_pending = false;
            }
            self.cvar.notify_all();
        }
    }

    pub fn trigger_manual(&self) {
        let mut st = self.state.lock().unwrap();
        st.manual_pending = true;
        self.cvar.notify_all();
    }

    pub fn set_auto(&self, enabled: bool) {
        let mut st = self.state.lock().unwrap();
        st.auto_enabled = enabled;
        self.cvar.notify_all();
    }

    pub fn set_sensitivity(&self, sensitivity: CaptureSensitivity) {
        let mut st = self.state.lock().unwrap();
        st.sensitivity = sensitivity;
        self.cvar.notify_all();
    }

    pub fn stop(&self) {
        let mut st = self.state.lock().unwrap();
        st.stop = true;
        self.cvar.notify_all();
    }
}

pub struct NotetakerWorkers {
    pub control: capture::CaptureControl,
    pub stop_audio: Sender<()>,
    pub shot_signal: Arc<ShotSignal>,
    pub privacy_paused: Arc<AtomicBool>,
    audio_thread: Option<JoinHandle<()>>,
    shot_thread: Option<JoinHandle<()>>,
}

impl NotetakerWorkers {
    pub fn set_privacy_paused(&self, paused: bool) {
        self.privacy_paused.store(paused, Ordering::Release);
        self.shot_signal.set_privacy_paused(paused);
    }

    pub fn stop(&mut self) {
        self.control.stop();
        let _ = self.stop_audio.send(());
        self.shot_signal.stop();
    }

    pub fn cancel(&mut self) {
        self.control.cancel();
        let _ = self.stop_audio.send(());
        self.shot_signal.stop();
    }

    /// Signals stop and waits for worker threads so any buffered `< 30 s` audio tail flushes.
    pub fn stop_and_join(&mut self) {
        self.stop();
        if let Some(h) = self.shot_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.audio_thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for NotetakerWorkers {
    fn drop(&mut self) {
        self.shot_signal.stop();
        let _ = self.stop_audio.send(());
        if let Some(h) = self.shot_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.audio_thread.take() {
            let _ = h.join();
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn start_notetaker_workers(
    session_id: u64,
    mic: Option<String>,
    language: Option<String>,
    auto_screenshots: bool,
    audio_mode: crate::system_audio::NotetakerAudioMode,
    audio_apps: Vec<String>,
    diarize: bool,
    sensitivity: CaptureSensitivity,
    battery_throttling: bool,
    manager: Arc<EngineManager>,
    capturer: Arc<dyn ScreenCapturer>,
    send: Arc<dyn Fn(Msg) + Send + Sync>,
) -> NotetakerWorkers {
    let control = capture::CaptureControl::default();
    let (stop_audio, stop_rx) = channel();
    let shot_signal = Arc::new(ShotSignal::new(auto_screenshots, sensitivity));
    shot_signal.set_battery_throttling(battery_throttling);
    let privacy_paused = Arc::new(AtomicBool::new(false));
    let started_at = Instant::now();

    let ctrl_audio = control.clone();
    let send_audio = send.clone();
    let paused_audio = privacy_paused.clone();
    let audio_thread = std::thread::spawn(move || {
        let diarizer = if diarize {
            let p = crate::paths();
            let cfg_dir = crate::config_dir();
            let model_path = match crate::diarize::find_model_path(&p.models, &cfg_dir) {
                Some(path) => Ok(path),
                None => {
                    send_audio(Msg::NoteSystemAudioStatus(
                        session_id,
                        "Downloading speaker diarizer (26.5 MB)…".into(),
                    ));
                    crate::engine::ensure_diarize_model(&cfg_dir, |_, _| {})
                }
            };
            match model_path.and_then(|mp| crate::diarize::SpeakerEmbedder::load(&mp)) {
                Ok(embedder) => {
                    send_audio(Msg::DiarizeModelReady(Ok(cfg_dir.join("models/pipeline").join(crate::diarize::MODEL_FILENAME))));
                    Some((
                        embedder,
                        crate::diarize::OnlineDiarizer::new(
                            crate::diarize::DEFAULT_COSINE_THRESHOLD,
                            crate::diarize::DEFAULT_MAX_SPEAKERS,
                        ),
                    ))
                }
                Err(e) => {
                    send_audio(Msg::NoteSystemAudioStatus(
                        session_id,
                        format!("Speaker diarization unavailable ({e:#}); continuing without speaker clusters."),
                    ));
                    None
                }
            }
        } else {
            None
        };

        let rec = if audio_mode.uses_mic() {
            match capture::start_controlled(mic.as_deref(), ctrl_audio, || {}) {
                Ok(r) => {
                    send_audio(Msg::NoteOpened(session_id, r.reader(), r.device.clone()));
                    Some(r)
                }
                Err(e) => {
                    send_audio(Msg::NoteFinished(session_id, Err(format!("microphone: {e:#}"))));
                    return;
                }
            }
        } else {
            None
        };

        let sys_cap = if audio_mode.uses_system() {
            match crate::system_audio::SystemAudioCapture::start_for_apps(&audio_apps) {
                Ok(cap) => {
                    if !audio_mode.uses_mic() {
                        send_audio(Msg::NoteSystemOpened(
                            session_id,
                            cap.rms_bits(),
                            cap.source_name().to_string(),
                        ));
                        send_audio(Msg::NoteSystemAudioStatus(
                            session_id,
                            format!(
                                "Recording {} only (local only — inform participants if recording a call).",
                                cap.source_name()
                            ),
                        ));
                    } else {
                        send_audio(Msg::NoteSystemAudioStatus(
                            session_id,
                            format!(
                                "Recording Mic + {} (local only — inform participants).",
                                cap.source_name()
                            ),
                        ));
                    }
                    Some(cap)
                }
                Err(e) => {
                    if !audio_mode.uses_mic() {
                        send_audio(Msg::NoteFinished(
                            session_id,
                            Err(format!("device audio: {e:#}")),
                        ));
                        return;
                    }
                    send_audio(Msg::NoteSystemAudioStatus(
                        session_id,
                        format!("Recording mic only ({e:#})."),
                    ));
                    None
                }
            }
        } else {
            None
        };
        run_notetaker_audio(
            session_id,
            rec,
            sys_cap,
            diarizer,
            stop_rx,
            paused_audio,
            language,
            started_at,
            manager,
            &*send_audio,
        );
    });

    let sig_shot = shot_signal.clone();
    let shot_thread = std::thread::spawn(move || {
        run_notetaker_shots(session_id, started_at, sig_shot, capturer, &*send);
    });

    NotetakerWorkers {
        control,
        stop_audio,
        shot_signal,
        privacy_paused,
        audio_thread: Some(audio_thread),
        shot_thread: Some(shot_thread),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn flush_channel_tail(
    session_id: u64,
    streamed: &mut Vec<f32>,
    mut consumed: usize,
    tail: &[f32],
    speaker: Option<Speaker>,
    language: Option<&str>,
    seg_id: &mut u64,
    transcribe: &mut dyn FnMut(&[f32], Option<&str>) -> Result<serde_json::Value>,
    send: &dyn Fn(Msg),
) -> Result<()> {
    if streamed.is_empty() && tail.is_empty() {
        return Ok(());
    }
    append_bounded_pcm(streamed, &mut consumed, tail, MAX_BUFFERED_PCM_SAMPLES);
    let total_samples = consumed + streamed.len();
    let seg_start_s = consumed as f64 / capture::SR as f64;
    let seg_end_s = total_samples as f64 / capture::SR as f64;
    let t = transcribe(streamed, language)?;
    let text = t["text"].as_str().unwrap_or_default().trim().to_string();
    streamed.clear();
    if !text.is_empty() {
        send(Msg::NoteSegmentAdded(
            session_id,
            NoteSegment {
                id: *seg_id,
                offset_s: seg_start_s,
                end_s: seg_end_s,
                raw_text: text.clone(),
                text,
                speaker,
            },
        ));
        *seg_id += 1;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_notetaker_audio(
    session_id: u64,
    rec: Option<capture::Recording>,
    sys_cap: Option<crate::system_audio::SystemAudioCapture>,
    mut diarizer: Option<(crate::diarize::SpeakerEmbedder, crate::diarize::OnlineDiarizer)>,
    stop_rx: Receiver<()>,
    privacy_paused: Arc<AtomicBool>,
    language: Option<String>,
    started_at: Instant,
    manager: Arc<EngineManager>,
    send: &dyn Fn(Msg),
) {
    let dual = rec.is_some() && sys_cap.is_some();
    let mut segmenter = Segmenter::new();
    let mut streamed = Vec::new();
    let mut consumed = 0usize;

    let mut sys_segmenter = Segmenter::new();
    let mut sys_streamed = Vec::new();
    let mut sys_consumed = 0usize;
    // The last 30 s of system audio, so the bleed check compares the same stretch of time as a mic segment.
    let mut sys_recent: Vec<f32> = Vec::new();
    const SYS_RECENT: usize = 30 * capture::SR as usize;

    let mut seg_id = 1u64;

    let mut label_with_diarizer = |id: u64, slice: &[f32], dur_s: f64, is_remote: bool| -> Option<Speaker> {
        if let Some((embedder, online)) = diarizer.as_mut() {
            if let Ok(emb) = embedder.embed(slice) {
                let cluster = online.assign_live(id, emb, dur_s).min(u8::MAX as usize) as u8;
                return Some(if is_remote {
                    Speaker::RemoteCluster(cluster)
                } else {
                    Speaker::Cluster(cluster)
                });
            }
        }
        if is_remote {
            dual.then_some(Speaker::Remote)
        } else {
            None
        }
    };

    loop {
        match stop_rx.recv_timeout(Duration::from_millis(60)) {
            Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if rec.as_ref().is_some_and(|r| r.is_finished()) {
                    break;
                }
                let schunk = sys_cap.as_ref().map(|s| s.drain_16k()).unwrap_or_default();
                let chunk = rec.as_ref().map(|r| r.drain_16k()).unwrap_or_default();
                if privacy_paused.load(Ordering::Acquire) {
                    if !streamed.is_empty() {
                        streamed.clear();
                        segmenter = Segmenter::new();
                    }
                    if !sys_streamed.is_empty() {
                        sys_streamed.clear();
                        sys_segmenter = Segmenter::new();
                    }
                    continue;
                }
                sys_recent.extend_from_slice(&schunk);
                if sys_recent.len() > SYS_RECENT {
                    sys_recent.drain(..sys_recent.len() - SYS_RECENT);
                }

                // 1. Microphone stream (labeled `Me` when dual capture is active; diarized in mic-only mode).
                if !chunk.is_empty() {
                    append_bounded_pcm(&mut streamed, &mut consumed, &chunk, MAX_BUFFERED_PCM_SAMPLES);
                    for cut in segmenter.push(&chunk) {
                        if cut <= consumed {
                            continue;
                        }
                        let local_cut = (cut - consumed).min(streamed.len());
                        let seg_start_s = consumed as f64 / capture::SR as f64;
                        let seg_end_s = cut as f64 / capture::SR as f64;
                        let slice = &streamed[..local_cut];
                        let bleed = dual
                            && crate::system_audio::should_suppress_mic_bleed(
                                crate::system_audio::rms(slice),
                                crate::system_audio::rms(
                                    &sys_recent[sys_recent.len().saturating_sub(local_cut)..],
                                ),
                            );
                        if bleed {
                            streamed.drain(..local_cut);
                            consumed = cut;
                            continue;
                        }
                        match transcribe_with_restart(&manager, slice, language.as_deref()) {
                            Ok(t) => {
                                let text = t["text"].as_str().unwrap_or_default().trim().to_string();
                                let speaker = if dual {
                                    Some(Speaker::Me)
                                } else if !text.is_empty() {
                                    label_with_diarizer(seg_id, slice, seg_end_s - seg_start_s, false)
                                } else {
                                    None
                                };
                                streamed.drain(..local_cut);
                                consumed = cut;
                                if !text.is_empty() {
                                    send(Msg::NoteSegmentAdded(
                                        session_id,
                                        NoteSegment {
                                            id: seg_id,
                                            offset_s: seg_start_s,
                                            end_s: seg_end_s,
                                            raw_text: text.clone(),
                                            text,
                                            speaker,
                                        },
                                    ));
                                    seg_id += 1;
                                }
                            }
                            Err(e) => {
                                if let Some(r) = rec {
                                    let _ = r.finish();
                                }
                                if let Some(s) = sys_cap {
                                    let _ = s.finish();
                                }
                                send(Msg::NoteFinished(session_id, Err(format!("{e:#}"))));
                                return;
                            }
                        }
                    }
                }

                // 2. System / browser audio stream (`Remote`/`Remote N` in dual mode; `Speaker N` in device-only mode).
                if sys_cap.is_some() {
                    if !schunk.is_empty() {
                        append_bounded_pcm(
                            &mut sys_streamed,
                            &mut sys_consumed,
                            &schunk,
                            MAX_BUFFERED_PCM_SAMPLES,
                        );
                        for cut in sys_segmenter.push(&schunk) {
                            if cut <= sys_consumed {
                                continue;
                            }
                            let local_cut = (cut - sys_consumed).min(sys_streamed.len());
                            let seg_start_s = sys_consumed as f64 / capture::SR as f64;
                            let seg_end_s = cut as f64 / capture::SR as f64;
                            let slice = &sys_streamed[..local_cut];
                            match transcribe_with_restart(
                                &manager,
                                slice,
                                language.as_deref(),
                            ) {
                                Ok(t) => {
                                    let text = t["text"].as_str().unwrap_or_default().trim().to_string();
                                    let speaker = if !text.is_empty() {
                                        label_with_diarizer(seg_id, slice, seg_end_s - seg_start_s, dual)
                                    } else {
                                        None
                                    };
                                    sys_streamed.drain(..local_cut);
                                    sys_consumed = cut;
                                    if !text.is_empty() {
                                        send(Msg::NoteSegmentAdded(
                                            session_id,
                                            NoteSegment {
                                                id: seg_id,
                                                offset_s: seg_start_s,
                                                end_s: seg_end_s,
                                                raw_text: text.clone(),
                                                text,
                                                speaker,
                                            },
                                        ));
                                        seg_id += 1;
                                    }
                                }
                                Err(e) => {
                                    sys_streamed.drain(..local_cut);
                                    sys_consumed = cut;
                                    send(Msg::NoteSystemAudioStatus(
                                        session_id,
                                        format!("System audio segment skipped ({e:#}); earlier segments preserved."),
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let mut sys_tail_err = None;
    if let Some(sys) = sys_cap {
        let tail = sys.finish();
        append_bounded_pcm(&mut sys_streamed, &mut sys_consumed, &tail, MAX_BUFFERED_PCM_SAMPLES);
        let dur_s = sys_streamed.len() as f64 / capture::SR as f64;
        let tail_speaker = if !sys_streamed.is_empty() {
            label_with_diarizer(seg_id, &sys_streamed, dur_s, dual)
        } else {
            dual.then_some(Speaker::Remote)
        };
        if let Err(e) = flush_channel_tail(
            session_id,
            &mut sys_streamed,
            sys_consumed,
            &[],
            tail_speaker,
            language.as_deref(),
            &mut seg_id,
            &mut |audio, lang| transcribe_with_restart(&manager, audio, lang),
            send,
        ) {
            if rec.is_some() {
                send(Msg::NoteSystemAudioStatus(
                    session_id,
                    format!("System audio tail error ({e:#}); earlier segments preserved."),
                ));
            } else {
                sys_tail_err = Some(format!("{e:#}"));
            }
        }
    }

    let mut mic_tail_err = None;
    if let Some(rec) = rec {
        match rec.finish() {
            Ok(tail_audio) => {
                append_bounded_pcm(&mut streamed, &mut consumed, &tail_audio, MAX_BUFFERED_PCM_SAMPLES);
                let dur_s = streamed.len() as f64 / capture::SR as f64;
                let tail_speaker = if dual {
                    Some(Speaker::Me)
                } else if !streamed.is_empty() {
                    label_with_diarizer(seg_id, &streamed, dur_s, false)
                } else {
                    None
                };
                if let Err(e) = flush_channel_tail(
                    session_id,
                    &mut streamed,
                    consumed,
                    &[],
                    tail_speaker,
                    language.as_deref(),
                    &mut seg_id,
                    &mut |audio, lang| transcribe_with_restart(&manager, audio, lang),
                    send,
                ) {
                    mic_tail_err = Some(format!("{e:#}"));
                }
                let _ = segment::join_segments(std::iter::empty::<&str>(), language.as_deref());
            }
            Err(e) => {
                mic_tail_err = Some(format!("{e:#}"));
            }
        }
    }

    // Refine all live speaker labels with full-meeting agglomerative clustering before finishing.
    if let Some((_, online)) = diarizer.as_ref() {
        let refined = online.finalize_clusters();
        if !refined.is_empty() {
            let updates: Vec<(u64, Speaker)> = refined
                .into_iter()
                .map(|(id, cluster)| {
                    let idx = cluster.min(u8::MAX as usize) as u8;
                    let spk = if dual {
                        Speaker::RemoteCluster(idx)
                    } else {
                        Speaker::Cluster(idx)
                    };
                    (id, spk)
                })
                .collect();
            send(Msg::NoteSpeakersRelabeled(session_id, updates));
        }
    }

    if let Some(err) = mic_tail_err.or(sys_tail_err) {
        send(Msg::NoteFinished(session_id, Err(err)));
    } else {
        let duration_s = started_at.elapsed().as_secs_f64();
        send(Msg::NoteFinished(session_id, Ok(duration_s)));
    }
}

fn effective_shot_poll_ms(
    waiting_to_settle: bool,
    battery_throttling: bool,
    source: crate::power::PowerSource,
) -> u64 {
    if waiting_to_settle {
        SETTLE_POLL_MS
    } else if battery_throttling {
        crate::power::effective_notetaker_poll_ms(NORMAL_POLL_MS, source)
    } else {
        NORMAL_POLL_MS
    }
}

fn run_notetaker_shots(
    session_id: u64,
    started_at: Instant,
    signal: Arc<ShotSignal>,
    capturer: Arc<dyn ScreenCapturer>,
    send: &dyn Fn(Msg),
) {
    let init_sens = signal.state.lock().unwrap().sensitivity;
    let mut detector = ChangeDetector::new(init_sens, None);
    let mut shot_seq = 1u64;
    let mut permission_reported = false;

    let mut first_auto = true;

    loop {
        let (manual, auto_on, paused, sens, stop) = {
            let mut st = signal.state.lock().unwrap();
            if st.stop {
                break;
            }
            if st.privacy_paused || (!st.manual_pending && !st.auto_enabled) {
                st = signal.cvar.wait(st).unwrap();
            } else if !st.manual_pending && !(first_auto && st.auto_enabled) {
                let wait_ms = effective_shot_poll_ms(
                    detector.is_waiting_to_settle(),
                    st.battery_throttling,
                    crate::power::current_power_source(),
                );
                let (guard, _) = signal
                    .cvar
                    .wait_timeout(st, Duration::from_millis(wait_ms))
                    .unwrap();
                st = guard;
            }
            first_auto = false;
            let manual = !st.privacy_paused && std::mem::take(&mut st.manual_pending);
            (manual, st.auto_enabled, st.privacy_paused, st.sensitivity, st.stop)
        };
        if stop {
            break;
        }
        if paused {
            continue;
        }
        detector.set_sensitivity(sens);

        if manual {
            match capturer.capture_display_full() {
                Ok(img) => {
                    let probe = FrameProbe::from_rgba(&img);
                    let now_ms = started_at.elapsed().as_millis() as u64;
                    detector.record_manual(probe.clone(), now_ms);
                    if let Ok(png) = img.to_png() {
                        let shot_id = format!("shot-{shot_seq}");
                        shot_seq += 1;
                        send(Msg::NoteShotCaptured(
                            session_id,
                            NoteShot {
                                id: shot_id.clone(),
                                offset_s: started_at.elapsed().as_secs_f64(),
                                file: format!("shots/{shot_id}.png"),
                                width: img.width,
                                height: img.height,
                                trigger: ShotTrigger::Manual,
                                change_score: 1.0,
                                dhash: probe.dhash,
                            },
                            png,
                        ));
                    }
                }
                Err(CaptureError::PermissionDenied) => {
                    send(Msg::NoteShotError(
                        session_id,
                        CaptureError::PermissionDenied.to_string(),
                    ));
                }
                Err(e) => {
                    send(Msg::NoteShotError(session_id, e.to_string()));
                }
            }
            continue;
        }

        if !auto_on {
            continue;
        }

        let probe_img = match capturer.capture_display_scaled(64, 36) {
            Ok(img) => {
                permission_reported = false;
                img
            }
            Err(CaptureError::PermissionDenied) => {
                if !permission_reported {
                    permission_reported = true;
                    signal.set_auto(false);
                    send(Msg::NoteShotError(
                        session_id,
                        "Screen Recording permission is required for auto-screenshots. Audio transcript continues."
                            .into(),
                    ));
                }
                continue;
            }
            Err(e) => {
                send(Msg::NoteShotError(session_id, e.to_string()));
                continue;
            }
        };

        let probe = FrameProbe::from_rgba(&probe_img);
        let now_ms = started_at.elapsed().as_millis() as u64;
        match detector.evaluate(probe, now_ms) {
            DiffAction::Capture { score, .. } => {
                if let Ok(full) = capturer.capture_display_full() {
                    if let Ok(png) = full.to_png() {
                        let full_probe = FrameProbe::from_rgba(&full);
                        let shot_id = format!("shot-{shot_seq}");
                        shot_seq += 1;
                        send(Msg::NoteShotCaptured(
                            session_id,
                            NoteShot {
                                id: shot_id.clone(),
                                offset_s: started_at.elapsed().as_secs_f64(),
                                file: format!("shots/{shot_id}.png"),
                                width: full.width,
                                height: full.height,
                                trigger: ShotTrigger::Auto,
                                change_score: score,
                                dhash: full_probe.dhash,
                            },
                            png,
                        ));
                    }
                }
            }
            DiffAction::CapReached => {
                send(Msg::NoteShotError(
                    session_id,
                    "Auto-screenshot limit reached. Audio transcript continues.".into(),
                ));
            }
            DiffAction::Ignore | DiffAction::WaitForSettle => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::{RgbaImage, ScreenRect};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn test_note() -> NoteSession {
        NoteSession {
            id: "note-1".into(),
            title: "Growth review".into(),
            created_at_ms: 1_780_000_000_000,
            ended_at_ms: Some(1_780_000_060_000),
            duration_s: 60.0,
            engine: "nano-q3".into(),
            language: Some("en".into()),
            auto_screenshots: true,
            segments: vec![
                NoteSegment {
                    id: 1,
                    offset_s: 5.0,
                    end_s: 12.0,
                    text: "Weekly signups grew 32% in May.".into(),
                    raw_text: "Weekly signups grew 32% in May.".into(),
                    speaker: Some(Speaker::Me),
                },
                NoteSegment {
                    id: 2,
                    offset_s: 20.0,
                    end_s: 28.0,
                    text: "Next week we ship onboarding.".into(),
                    raw_text: "Next week we ship onboarding.".into(),
                    speaker: Some(Speaker::Remote),
                },
            ],
            screenshots: vec![
                NoteShot {
                    id: "shot-0".into(),
                    offset_s: 1.0,
                    file: "shots/shot-0.png".into(),
                    width: 640,
                    height: 360,
                    trigger: ShotTrigger::Auto,
                    change_score: 1.0,
                    dhash: 1,
                },
                NoteShot {
                    id: "shot-1".into(),
                    offset_s: 8.5,
                    file: "shots/shot-1.png".into(),
                    width: 640,
                    height: 360,
                    trigger: ShotTrigger::Auto,
                    change_score: 0.4,
                    dhash: 2,
                },
                NoteShot {
                    id: "shot-2".into(),
                    offset_s: 16.0,
                    file: "shots/shot-2.png".into(),
                    width: 640,
                    height: 360,
                    trigger: ShotTrigger::Manual,
                    change_score: 1.0,
                    dhash: 3,
                },
            ],
            my_thoughts: "Follow up with Mikel on Q3 chart.".into(),
            summary: Some("Signups rose 32% in May.".into()),
        }
    }

    #[test]
    fn timeline_aligns_screenshots_inline_with_segments_and_pauses() {
        let note = test_note();
        let items = align_timeline(&note);
        assert_eq!(items.len(), 3);
        assert!(matches!(items[0], TimelineItem::OrphanShot(s) if s.id == "shot-0"));
        assert!(matches!(&items[1], TimelineItem::Segment(seg, shots) if seg.id == 1 && shots.len() == 2));
        assert!(matches!(&items[2], TimelineItem::Segment(seg, shots) if seg.id == 2 && shots.is_empty()));
    }

    #[test]
    fn store_roundtrips_notes_shots_search_markdown_and_deletes_cleanly() {
        let dir = std::env::temp_dir().join(format!("cad-notestore-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut store = NoteStore::open(&dir).unwrap();
        let note = test_note();
        let png = RgbaImage::new(8, 8, [255, 207, 153, 255].repeat(64))
            .unwrap()
            .to_png()
            .unwrap();
        store.save(note.clone()).unwrap();
        for s in &note.screenshots {
            store.save_shot_png(&note.id, &s.id, &png).unwrap();
        }

        let reopened = NoteStore::open(&dir).unwrap();
        assert_eq!(reopened.list("signups", 10).len(), 1);
        assert_eq!(reopened.list("Mikel", 10).len(), 1);
        assert!(reopened.list("unrelated", 10).is_empty());
        assert_eq!(reopened.disk_usage().0, 1);
        assert_eq!(reopened.disk_usage().1, 3);

        let md_path = dir.join("exported.md");
        export_markdown(&note, &reopened, &md_path).unwrap();
        let md = fs::read_to_string(&md_path).unwrap();
        assert!(md.contains("# Growth review") && md.contains("Weekly signups grew 32%"));
        assert!(dir.join("exported_assets/shot-1.png").exists());
        assert!(export_markdown(&note, &reopened, &md_path).is_err());

        let mut store2 = NoteStore::open(&dir).unwrap();
        assert!(store2.remove_shot(&note.id, "shot-1").unwrap());
        assert!(!store2.shot_path(&note.id, "shots/shot-1.png").unwrap().exists());
        assert!(store2.delete(&note.id).unwrap());
        assert!(store2.notes().is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn store_rejects_path_traversal_on_shot_files() {
        let dir = std::env::temp_dir().join(format!("cad-notepath-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = NoteStore::open(&dir).unwrap();
        assert!(store.shot_path("note-1", "../secret.png").is_err());
        assert!(store.shot_path("note-1", "shots/../../secret.png").is_err());
        assert!(store.shot_path("note-1", "shots/bad.jpg").is_err());
        assert!(store.shot_path("note-1", "shots/shot-1.png").is_ok());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn worker_captures_auto_and_manual_shots_and_stops_cleanly() {
        struct MockScreen {
            step: AtomicUsize,
        }
        impl ScreenCapturer for MockScreen {
            fn has_permission(&self) -> bool { true }
            fn capture_region(&self, _: ScreenRect, _: Option<u32>) -> std::result::Result<RgbaImage, CaptureError> {
                unreachable!()
            }
            fn capture_display_scaled(&self, w: u32, h: u32) -> std::result::Result<RgbaImage, CaptureError> {
                let n = self.step.fetch_add(1, Ordering::Relaxed);
                let val = if n == 0 { 20 } else { 220 };
                Ok(RgbaImage::new(w, h, [val, val, val, 255].repeat((w * h) as usize)).unwrap())
            }
            fn capture_display_full(&self) -> std::result::Result<RgbaImage, CaptureError> {
                Ok(RgbaImage::new(64, 36, [200, 180, 160, 255].repeat(64 * 36)).unwrap())
            }
        }

        let (tx, rx) = channel();
        let started = Instant::now();
        let signal = Arc::new(ShotSignal::new(true, CaptureSensitivity::Balanced));
        let sig_c = signal.clone();
        let capturer = Arc::new(MockScreen { step: AtomicUsize::new(0) });
        let handle = std::thread::spawn(move || {
            run_notetaker_shots(42, started, sig_c, capturer, &|m| {
                let _ = tx.send(m);
            });
        });

        // First auto shot fires immediately; then trigger a manual shot, then stop.
        let first = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(first, Msg::NoteShotCaptured(42, ref s, _) if s.trigger == ShotTrigger::Auto));
        signal.trigger_manual();
        let second = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(second, Msg::NoteShotCaptured(42, ref s, _) if s.trigger == ShotTrigger::Manual));
        signal.stop();
        handle.join().unwrap();
    }

    #[test]
    fn shot_poll_interval_throttles_on_battery_when_enabled() {
        use crate::power::PowerSource;
        assert_eq!(
            effective_shot_poll_ms(false, true, PowerSource::Battery),
            crate::power::effective_notetaker_poll_ms(NORMAL_POLL_MS, PowerSource::Battery)
        );
        assert_eq!(
            effective_shot_poll_ms(false, false, PowerSource::Battery),
            NORMAL_POLL_MS
        );
        assert_eq!(
            effective_shot_poll_ms(true, true, PowerSource::Battery),
            SETTLE_POLL_MS
        );
    }

    #[test]
    fn pcm_buffer_is_bounded_under_continuous_audio() {
        assert_eq!(MAX_BUFFERED_PCM_SAMPLES, 60 * 16_000);
        let mut buf = Vec::new();
        let mut consumed = 0usize;
        let chunk = vec![0.25f32; 16_000];
        // Feed 90 seconds continuously without draining cuts.
        for _ in 0..90 {
            append_bounded_pcm(&mut buf, &mut consumed, &chunk, MAX_BUFFERED_PCM_SAMPLES);
        }
        assert_eq!(buf.len(), MAX_BUFFERED_PCM_SAMPLES);
        assert_eq!(consumed, 30 * 16_000);
        assert_eq!(consumed + buf.len(), 90 * 16_000);
        // Feed a single chunk larger than the cap itself.
        let huge = (0..(MAX_BUFFERED_PCM_SAMPLES + 5_000)).map(|i| i as f32).collect::<Vec<_>>();
        append_bounded_pcm(&mut buf, &mut consumed, &huge, MAX_BUFFERED_PCM_SAMPLES);
        assert_eq!(buf.len(), MAX_BUFFERED_PCM_SAMPLES);
        assert_eq!(buf[0], 5_000.0);
        assert_eq!(consumed, 30 * 16_000 + MAX_BUFFERED_PCM_SAMPLES + 5_000);
    }

    #[test]
    fn export_markdown_is_atomic_and_disambiguates_non_ascii_titles() {
        let dir = std::env::temp_dir().join(format!("cad-nt-export-atomic-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut store = NoteStore::open(dir.join("store")).unwrap();
        let png = RgbaImage::new(8, 8, [255, 207, 153, 255].repeat(64))
            .unwrap()
            .to_png()
            .unwrap();

        let mut note_a = test_note();
        note_a.id = "note-1780000000-1".into();
        note_a.title = "会議メモ".into();
        note_a.screenshots.truncate(1);
        store.save(note_a.clone()).unwrap();
        store.save_shot_png(&note_a.id, "shot-0", &png).unwrap();

        let mut note_b = test_note();
        note_b.id = "note-1780000000-2".into();
        note_b.title = "ミーティング".into();
        note_b.screenshots.truncate(1);
        store.save(note_b.clone()).unwrap();
        store.save_shot_png(&note_b.id, "shot-0", &png).unwrap();

        let out_dir = dir.join("out");
        let md_a = out_dir.join("会議メモ.md");
        let md_b = out_dir.join("ミーティング.md");
        export_markdown(&note_a, &store, &md_a).unwrap();
        export_markdown(&note_b, &store, &md_b).unwrap();

        let body_a = fs::read_to_string(&md_a).unwrap();
        let body_b = fs::read_to_string(&md_b).unwrap();
        let dir_a = body_a
            .lines()
            .find_map(|l| l.split("](").nth(1)?.split('/').next())
            .unwrap();
        let dir_b = body_b
            .lines()
            .find_map(|l| l.split("](").nth(1)?.split('/').next())
            .unwrap();
        assert_ne!(dir_a, dir_b, "non-ASCII titles must not collide on assets dir");
        assert!(out_dir.join(dir_a).join("shot-0.png").exists());
        assert!(out_dir.join(dir_b).join("shot-0.png").exists());

        // Existing assets dir collision must also be disambiguated.
        let mut note_c = test_note();
        note_c.id = "note-1780000000-3".into();
        note_c.screenshots.truncate(1);
        store.save(note_c.clone()).unwrap();
        store.save_shot_png(&note_c.id, "shot-0", &png).unwrap();
        fs::create_dir_all(out_dir.join("collision_assets")).unwrap();
        let md_c = out_dir.join("collision.md");
        export_markdown(&note_c, &store, &md_c).unwrap();
        let body_c = fs::read_to_string(&md_c).unwrap();
        let dir_c = body_c
            .lines()
            .find_map(|l| l.split("](").nth(1)?.split('/').next())
            .unwrap();
        assert_ne!(dir_c, "collision_assets");
        assert!(out_dir.join(dir_c).join("shot-0.png").exists());

        // Missing shot PNG must fail atomically with no partial .md or assets dir.
        let mut broken = test_note();
        broken.id = "note-broken".into();
        broken.screenshots.truncate(1);
        store.save(broken.clone()).unwrap();
        let fail_dir = dir.join("fail_out");
        let fail_md = fail_dir.join("broken.md");
        assert!(export_markdown(&broken, &store, &fail_md).is_err());
        assert!(!fail_md.exists(), "failed export must not leave partial .md");
        let leftovers: Vec<_> = fs::read_dir(&fail_dir)
            .map(|it| it.filter_map(|e| e.ok()).collect())
            .unwrap_or_default();
        assert!(leftovers.is_empty(), "failed export left artifacts: {leftovers:?}");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_never_silently_evicts_notes_past_200() {
        let dir = std::env::temp_dir().join(format!("cad-nt-noevict-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut store = NoteStore::open(&dir).unwrap();
        for i in 0..205u64 {
            let mut note = NoteSession {
                id: format!("note-{i}"),
                title: format!("Note {i}"),
                created_at_ms: 1_780_000_000_000 + i,
                ..Default::default()
            };
            if i == 0 {
                note.title = "Oldest kept".into();
            }
            store.save(note).unwrap();
        }
        assert_eq!(store.notes().len(), 205);
        assert!(store.get("note-0").is_some(), "oldest note must remain in memory");
        let reopened = NoteStore::open(&dir).unwrap();
        assert_eq!(reopened.notes().len(), 205, "all 205 notes must remain on disk");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn note_directories_are_0700_on_unix() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("cad-nt-perms-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();

        let mut store = NoteStore::open(&dir).unwrap();
        let root_mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(root_mode, 0o700, "store root must be 0700, got {root_mode:o}");

        let note = test_note();
        store.save(note.clone()).unwrap();
        let ndir = dir.join("note-1");
        let shots_dir = ndir.join("shots");
        assert_eq!(fs::metadata(&ndir).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(&shots_dir).unwrap().permissions().mode() & 0o777, 0o700);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mid_note_engine_error_preserves_captured_segments_and_flushes_on_quit() {
        let (tx, rx) = channel();
        let mut streamed = vec![0.1f32; 8_000];
        let tail = vec![0.2f32; 8_000];
        let mut seg_id = 2u64;
        let err = flush_channel_tail(
            99,
            &mut streamed,
            16_000,
            &tail,
            Some(Speaker::Me),
            None,
            &mut seg_id,
            &mut |_audio, _lang| anyhow::bail!("engine crashed mid-note"),
            &|m| {
                let _ = tx.send(m);
            },
        );
        assert!(err.is_err(), "engine error must propagate instead of vanishing silently");
        assert!(rx.try_recv().is_err(), "no empty placeholder segment may be emitted");

        // Healthy tail (< 30 s) must flush and emit a segment with exact timestamps.
        let mut streamed_ok = vec![0.1f32; 8_000];
        let tail_ok = vec![0.2f32; 8_000];
        let ok = flush_channel_tail(
            99,
            &mut streamed_ok,
            16_000,
            &tail_ok,
            Some(Speaker::Me),
            None,
            &mut seg_id,
            &mut |audio, _lang| {
                assert_eq!(audio.len(), 16_000);
                Ok(serde_json::json!({ "text": "final tail words" }))
            },
            &|m| {
                let _ = tx.send(m);
            },
        );
        assert!(ok.is_ok());
        match rx.recv().unwrap() {
            Msg::NoteSegmentAdded(99, seg) => {
                assert_eq!(seg.text, "final tail words");
                assert!((seg.offset_s - 1.0).abs() < 1e-6);
                assert!((seg.end_s - 2.0).abs() < 1e-6);
            }
            _ => panic!("unexpected msg"),
        }
    }

    #[test]
    fn speaker_clusters_label_and_serde_roundtrip() {
        assert_eq!(Speaker::Me.label(), "Me");
        assert_eq!(Speaker::Remote.label(), "Remote");
        assert_eq!(Speaker::RemoteCluster(0).label(), "Remote 1");
        assert_eq!(Speaker::Cluster(1).label(), "Speaker 2");

        // Legacy JSON remains backwards compatible.
        assert_eq!(serde_json::from_str::<Speaker>("\"me\"").unwrap(), Speaker::Me);
        assert_eq!(serde_json::from_str::<Speaker>("\"remote\"").unwrap(), Speaker::Remote);
        let rc_json = serde_json::to_string(&Speaker::RemoteCluster(2)).unwrap();
        assert_eq!(serde_json::from_str::<Speaker>(&rc_json).unwrap(), Speaker::RemoteCluster(2));

        let mut segs = vec![
            NoteSegment { id: 1, speaker: Some(Speaker::Me), ..Default::default() },
            NoteSegment { id: 2, speaker: Some(Speaker::Remote), ..Default::default() },
            NoteSegment { id: 3, speaker: Some(Speaker::Remote), ..Default::default() },
        ];
        assign_speaker_clusters(&mut segs, &[9, 0, 1], true);
        assert_eq!(segs[0].speaker, Some(Speaker::Me));
        assert_eq!(segs[1].speaker, Some(Speaker::RemoteCluster(0)));
        assert_eq!(segs[2].speaker, Some(Speaker::RemoteCluster(1)));

        assign_speaker_clusters(&mut segs, &[0, 1, 1], false);
        assert_eq!(segs[0].speaker, Some(Speaker::Cluster(0)));
        assert_eq!(segs[1].speaker, Some(Speaker::Cluster(1)));
        assert_eq!(segs[2].speaker, Some(Speaker::Cluster(1)));
    }

    #[test]
    fn markdown_export_renders_speaker_and_remote_clusters() {
        let mut device_note = test_note();
        device_note.segments = vec![
            NoteSegment {
                id: 1,
                offset_s: 2.0,
                end_s: 5.0,
                raw_text: "Welcome everyone.".into(),
                text: "Welcome everyone.".into(),
                speaker: Some(Speaker::Cluster(0)),
            },
            NoteSegment {
                id: 2,
                offset_s: 6.0,
                end_s: 9.0,
                raw_text: "Thanks for hosting.".into(),
                text: "Thanks for hosting.".into(),
                speaker: Some(Speaker::Cluster(1)),
            },
        ];
        let md_dev = to_markdown(&device_note, None);
        assert!(md_dev.contains("**[00:02] Speaker 1:** Welcome everyone."), "{md_dev}");
        assert!(md_dev.contains("**[00:06] Speaker 2:** Thanks for hosting."), "{md_dev}");

        let mut dual_note = test_note();
        dual_note.segments = vec![
            NoteSegment {
                id: 1,
                offset_s: 1.0,
                end_s: 3.0,
                raw_text: "Checking audio.".into(),
                text: "Checking audio.".into(),
                speaker: Some(Speaker::Me),
            },
            NoteSegment {
                id: 2,
                offset_s: 4.0,
                end_s: 7.0,
                raw_text: "Loud and clear.".into(),
                text: "Loud and clear.".into(),
                speaker: Some(Speaker::RemoteCluster(0)),
            },
            NoteSegment {
                id: 3,
                offset_s: 8.0,
                end_s: 11.0,
                raw_text: "I can hear you too.".into(),
                text: "I can hear you too.".into(),
                speaker: Some(Speaker::RemoteCluster(1)),
            },
        ];
        let md_dual = to_markdown(&dual_note, None);
        assert!(md_dual.contains("**[00:01] Me:** Checking audio."), "{md_dual}");
        assert!(md_dual.contains("**[00:04] Remote 1:** Loud and clear."), "{md_dual}");
        assert!(md_dual.contains("**[00:08] Remote 2:** I can hear you too."), "{md_dual}");
    }
}
