//! Local Notetaker with automatic visual-diff screenshots, timeline alignment, and Markdown export.
//!
//! Reuses Cadence's existing audio capture (`capture::start_controlled`), `Segmenter`, and
//! `EngineManager` (`transcribe_with_restart`), pairing them with an on-demand `Condvar`-paced
//! screenshot probe worker that exits immediately when Notetaker stops.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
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

pub const MAX_NOTE_SCREENSHOTS: usize = 120;
pub const MAX_NOTES_COUNT: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Speaker {
    Me,
    Remote,
}

impl Speaker {
    pub fn label(&self) -> &'static str {
        match self {
            Speaker::Me => "Me",
            Speaker::Remote => "Remote",
        }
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

/// Safe atomic Markdown export (`create_new(true)`, `0600`, copies sibling `<stem>_assets` if shots exist).
pub fn export_markdown(note: &NoteSession, store: &NoteStore, out_path: &Path) -> Result<()> {
    ensure!(out_path.is_absolute(), "Enter an absolute output path");
    ensure!(
        out_path.extension().and_then(|x| x.to_str()) == Some("md"),
        "Choose a .md file path"
    );
    ensure!(!out_path.exists(), "Choose a new file path (existing files are never overwritten)");

    let stem = out_path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(sanitize_stem)
        .unwrap_or_else(|| "note".into());
    let assets_dir_name = format!("{stem}_assets");
    let prefix = if note.screenshots.is_empty() {
        None
    } else {
        Some(assets_dir_name.as_str())
    };
    let md = to_markdown(note, prefix);

    let mut opts = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = opts
        .create_new(true)
        .write(true)
        .open(out_path)
        .context("Choose a new file in a writable folder")?;
    file.write_all(md.as_bytes())?;
    file.sync_all()?;

    if !note.screenshots.is_empty() {
        let assets_dir = out_path
            .parent()
            .context("missing export parent")?
            .join(&assets_dir_name);
        fs::create_dir_all(&assets_dir)?;
        for shot in &note.screenshots {
            if let Ok(src) = store.shot_path(&note.id, &shot.file) {
                if let Some(name) = src.file_name() {
                    if let Ok(bytes) = fs::read(&src) {
                        let _ = save_png_private(&assets_dir.join(name), &bytes);
                    }
                }
            }
        }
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
        fs::create_dir_all(&dir)?;
        ensure!(!dir.is_symlink(), "notes directory cannot be a symlink");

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

    fn note_dir(&self, note_id: &str) -> Result<PathBuf> {
        let clean = sanitize_stem(note_id);
        ensure!(!clean.is_empty(), "invalid note id");
        let d = self.dir.join(clean);
        if d.exists() {
            ensure!(!d.is_symlink(), "note folder cannot be a symlink");
        }
        Ok(d)
    }

    pub fn save(&mut self, note: NoteSession) -> Result<()> {
        ensure!(!note.id.trim().is_empty(), "note id required");
        let ndir = self.note_dir(&note.id)?;
        fs::create_dir_all(ndir.join("shots"))?;
        let json_path = ndir.join("note.json");
        let tmp = ndir.join("note.json.tmp");
        if tmp.exists() {
            let _ = fs::remove_file(&tmp);
        }
        let body = serde_json::to_vec_pretty(&note)?;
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

        if let Some(pos) = self.notes.iter().position(|n| n.id == note.id) {
            self.notes[pos] = note;
        } else {
            self.notes.insert(0, note);
        }
        self.notes
            .sort_by(|a, b| b.created_at_ms.cmp(&a.created_at_ms));
        while self.notes.len() > MAX_NOTES_COUNT {
            if let Some(old) = self.notes.pop() {
                if let Ok(d) = self.note_dir(&old.id) {
                    let _ = fs::remove_dir_all(d);
                }
            }
        }
        Ok(())
    }

    pub fn save_shot_png(&self, note_id: &str, shot_id: &str, png: &[u8]) -> Result<String> {
        let ndir = self.note_dir(note_id)?;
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
            }),
            cvar: Condvar::new(),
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
    system_audio: bool,
    sensitivity: CaptureSensitivity,
    manager: Arc<EngineManager>,
    capturer: Arc<dyn ScreenCapturer>,
    send: Arc<dyn Fn(Msg) + Send + Sync>,
) -> NotetakerWorkers {
    let control = capture::CaptureControl::default();
    let (stop_audio, stop_rx) = channel();
    let shot_signal = Arc::new(ShotSignal::new(auto_screenshots, sensitivity));
    let privacy_paused = Arc::new(AtomicBool::new(false));
    let started_at = Instant::now();

    let ctrl_audio = control.clone();
    let send_audio = send.clone();
    let paused_audio = privacy_paused.clone();
    let audio_thread = std::thread::spawn(move || {
        let rec = match capture::start_controlled(mic.as_deref(), ctrl_audio, || {}) {
            Ok(r) => r,
            Err(e) => {
                send_audio(Msg::NoteFinished(session_id, Err(format!("microphone: {e:#}"))));
                return;
            }
        };
        send_audio(Msg::NoteOpened(session_id, rec.reader(), rec.device.clone()));
        let sys_cap = if system_audio {
            match crate::system_audio::SystemAudioCapture::start() {
                Ok(cap) => {
                    send_audio(Msg::NoteSystemAudioStatus(
                        session_id,
                        format!("Recording Mic + {} (local only — inform participants).", cap.source_name()),
                    ));
                    Some(cap)
                }
                Err(e) => {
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
fn run_notetaker_audio(
    session_id: u64,
    rec: capture::Recording,
    sys_cap: Option<crate::system_audio::SystemAudioCapture>,
    stop_rx: Receiver<()>,
    privacy_paused: Arc<AtomicBool>,
    language: Option<String>,
    started_at: Instant,
    manager: Arc<EngineManager>,
    send: &dyn Fn(Msg),
) {
    let dual = sys_cap.is_some();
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

    loop {
        match stop_rx.recv_timeout(Duration::from_millis(60)) {
            Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if rec.is_finished() {
                    break;
                }
                let schunk = sys_cap.as_ref().map(|s| s.drain_16k()).unwrap_or_default();
                let chunk = rec.drain_16k();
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

                // 1. Microphone stream (labeled `Me` when dual capture is active).
                if !chunk.is_empty() {
                    streamed.extend_from_slice(&chunk);
                    for cut in segmenter.push(&chunk) {
                        let local_cut = cut - consumed;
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
                                            speaker: dual.then_some(Speaker::Me),
                                        },
                                    ));
                                    seg_id += 1;
                                }
                            }
                            Err(e) => {
                                let _ = rec.finish();
                                if let Some(s) = sys_cap {
                                    let _ = s.finish();
                                }
                                send(Msg::NoteFinished(session_id, Err(format!("{e:#}"))));
                                return;
                            }
                        }
                    }
                }

                // 2. System / meeting audio stream (labeled `Remote`).
                if sys_cap.is_some() {
                    if !schunk.is_empty() {
                        sys_streamed.extend_from_slice(&schunk);
                        for cut in sys_segmenter.push(&schunk) {
                            let local_cut = cut - sys_consumed;
                            let seg_start_s = sys_consumed as f64 / capture::SR as f64;
                            let seg_end_s = cut as f64 / capture::SR as f64;
                            if let Ok(t) = transcribe_with_restart(
                                &manager,
                                &sys_streamed[..local_cut],
                                language.as_deref(),
                            ) {
                                let text = t["text"].as_str().unwrap_or_default().trim().to_string();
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
                                            speaker: Some(Speaker::Remote),
                                        },
                                    ));
                                    seg_id += 1;
                                }
                            } else {
                                sys_streamed.drain(..local_cut);
                                sys_consumed = cut;
                            }
                        }
                    }
                }
            }
        }
    }

    if let Some(sys) = sys_cap {
        let tail = sys.finish();
        if !sys_streamed.is_empty() || !tail.is_empty() {
            sys_streamed.extend_from_slice(&tail);
            let total_samples = sys_consumed + sys_streamed.len();
            let seg_start_s = sys_consumed as f64 / capture::SR as f64;
            let seg_end_s = total_samples as f64 / capture::SR as f64;
            if let Ok(t) = transcribe_with_restart(&manager, &sys_streamed, language.as_deref()) {
                let text = t["text"].as_str().unwrap_or_default().trim().to_string();
                if !text.is_empty() {
                    send(Msg::NoteSegmentAdded(
                        session_id,
                        NoteSegment {
                            id: seg_id,
                            offset_s: seg_start_s,
                            end_s: seg_end_s,
                            raw_text: text.clone(),
                            text,
                            speaker: Some(Speaker::Remote),
                        },
                    ));
                    seg_id += 1;
                }
            }
        }
    }

    match rec.finish() {
        Ok(tail_audio) => {
            if !streamed.is_empty() || !tail_audio.is_empty() {
                streamed.extend_from_slice(&tail_audio);
                let total_samples = consumed + streamed.len();
                let seg_start_s = consumed as f64 / capture::SR as f64;
                let seg_end_s = total_samples as f64 / capture::SR as f64;
                if let Ok(t) = transcribe_with_restart(&manager, &streamed, language.as_deref()) {
                    let text = t["text"].as_str().unwrap_or_default().trim().to_string();
                    if !text.is_empty() {
                        send(Msg::NoteSegmentAdded(
                            session_id,
                            NoteSegment {
                                id: seg_id,
                                offset_s: seg_start_s,
                                end_s: seg_end_s,
                                raw_text: text.clone(),
                                text,
                                speaker: dual.then_some(Speaker::Me),
                            },
                        ));
                    }
                }
                let _ = segment::join_segments(std::iter::empty::<&str>(), language.as_deref());
            }
            let duration_s = started_at.elapsed().as_secs_f64();
            send(Msg::NoteFinished(session_id, Ok(duration_s)));
        }
        Err(e) => {
            send(Msg::NoteFinished(session_id, Err(format!("{e:#}"))));
        }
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
    let mut detector = ChangeDetector::new(init_sens, MAX_NOTE_SCREENSHOTS);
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
                let wait_ms = if detector.is_waiting_to_settle() {
                    SETTLE_POLL_MS
                } else {
                    NORMAL_POLL_MS
                };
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
        if let DiffAction::Capture { score, .. } = detector.evaluate(probe, now_ms) {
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
}
