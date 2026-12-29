//! Cadence desktop: a menu-bar dictation app. Hold the global hotkey (or say "hey cadence" when wake word
//! is enabled) and talk; audio is resampled to 16 kHz, segmented at pauses, transcribed by the engine host
//! and made available for Copy or delivery to the original verified field.
//!
//! The UI is cpui (native, drawn on the CPU). cpui has no tray or global-shortcut support yet, so those come
//! from the standalone `tray-icon` and `global-hotkey` crates. Everything that touches them, AppKit or cpui
//! runs on the main thread in `App::update` / `App::ui`; worker threads only send a `Msg` and wake the app.

pub mod audio_out;
pub mod autostart;
pub mod capture;
mod cleanup;
pub mod draw;
pub mod draw_overlay;
mod writing;
mod tools;
mod rewrite;
pub mod commands;
pub mod diarize;
pub mod dictionary;
pub mod engine;
pub mod files;
pub mod history;
pub mod intent;
pub mod learn;
pub mod llm_modes;
pub mod insert;
pub mod ipc;
#[cfg(unix)]
pub mod signals;
pub mod hotkey;
pub mod media;
pub mod modkey;
pub mod notetaker;
pub mod power;
pub mod privacy;
pub mod repo_context;
pub mod system_audio;
pub mod screen;
pub mod segment;
pub mod updater;
pub mod vad;
pub mod visual_diff;
pub mod wakeword;
mod settings;
mod view;
mod session;
mod readiness;
use session::{Output, Session, Stage};
use readiness::Speech;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpui::{App, AppControl, Options, Ui, Waker, Window};
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use serde_json::json;
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{TrayIcon, TrayIconBuilder};

use audio_out::{AudioOut, SoundCue};
use cadence_notch::{Notch, Phase};
use commands::Command;
use dictionary::{Dictionary, ReplacementRule};
use engine::{EngineError, EngineManager, Entry};
use history::{AudioRetention, HistoryEntry, HistoryStore, UtteranceSource};
use hotkey::{Action, HotkeySpec};
use ipc::{IpcMethod, IpcResponder, IpcServer};
use media::MediaGuard;
use modkey::ModKeyWatcher;
use segment::Segmenter;
use settings::Settings;
#[cfg(unix)]
use signals::{PidFile, SignalAction, SignalWatcher};
use vad::{EndpointPipeline, SileroVad, TurnConfig, TurnEvent};
use wakeword::{WakeWordConfig, WakeWordDetector, WakeWordProfile};

pub const ENROLL_TAKES: usize = 5;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Home,
    Notes,
    History,
    Dictionary,
    Tools,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NoteSubtab {
    #[default]
    Transcript,
    Thoughts,
    Gallery,
}

#[derive(Clone, Debug)]
pub struct LightboxImage {
    pub key: String,
    pub title: String,
    pub caption: String,
    pub png: Option<Vec<u8>>,
    pub path: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct LightboxState {
    pub images: Vec<LightboxImage>,
    pub index: usize,
}

pub struct ActiveNotetaker {
    pub session_id: u64,
    pub started: Instant,
    pub stopping: bool,
    pub note: notetaker::NoteSession,
    pub workers: Option<notetaker::NotetakerWorkers>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CalibrationState {
    Idle,
    Preparing,
    Listening { phrase: String, done: usize, total: usize, hint: String },
    NegativeSpeech { remaining_s: u64, hint: String },
    Saving,
    Verifying { phrase: String, score: Option<f32>, passed: bool },
}

pub const LANGUAGES: [&str; 14] = ["ar", "de", "el", "en", "es", "fr", "it", "ja", "ko", "nl", "pl", "pt", "vi", "zh"];

pub fn pill_window() -> Window {
    Window::named("pill")
}

static ORT_ENV: OnceLock<std::result::Result<ort::environment::Environment, String>> = OnceLock::new();

/// Returns the process-wide ONNX Runtime environment (`ort` permits only one per process).
pub fn ort_env() -> anyhow::Result<&'static ort::environment::Environment> {
    match ORT_ENV.get_or_init(|| ort::init().with_name("cadence").build().map_err(|e| e.to_string())) {
        Ok(env) => Ok(env),
        Err(e) => Err(anyhow::anyhow!("onnxruntime init failed: {e}")),
    }
}

/// Where models.toml, the models and the engine hosts are.
struct Paths {
    manifest: PathBuf,
    models: PathBuf,
    hosts: PathBuf,
    resources: Option<PathBuf>,
}

/// An installed package (desktop/packager.toml) ships models.toml beside the executable (Windows), in
/// ../Resources (macOS .app) or in ../lib/<package> (Linux), and the hosts beside the executable; models
/// download into the config dir. Anything else (cargo run, target/release) uses the repo.
fn paths() -> &'static Paths {
    static PATHS: OnceLock<Paths> = OnceLock::new();
    PATHS.get_or_init(|| {
        let exe_dir = std::env::current_exe().ok().and_then(|e| e.parent().map(PathBuf::from)).unwrap_or_default();
        let lib = std::fs::read_dir(exe_dir.join("../lib")).into_iter().flatten().filter_map(|e| e.ok()).map(|e| e.path());
        let bundled = [exe_dir.clone(), exe_dir.join("../Resources")].into_iter().chain(lib)
            .map(|d| d.join("models.toml")).find(|m| m.exists());
        match bundled {
            Some(manifest) => {
                let resources = manifest.parent().map(PathBuf::from);
                engine::prune_retired_models(&config_dir()); // free space left by older releases
                Paths { manifest, models: config_dir(), hosts: exe_dir, resources }
            }
            None => {
                let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
                Paths { manifest: repo.join("models.toml"), models: repo.clone(), hosts: repo.join("target/release"), resources: None }
            }
        }
    })
}

/// Engines this build can run, in manifest order.
fn runnable_engines() -> &'static [Entry] {
    static ENGINES: OnceLock<Vec<Entry>> = OnceLock::new();
    ENGINES.get_or_init(|| {
        engine::manifest(&paths().manifest).map(|m| m.into_iter().filter(|e| e.runs_here()).collect()).unwrap_or_default()
    })
}

fn resolve_engine(saved: &str, default_engine: &str, runnable: &[String]) -> String {
    if runnable.is_empty() || runnable.iter().any(|e| e == saved) {
        return saved.to_string();
    }
    if runnable.iter().any(|e| e == default_engine) {
        default_engine.to_string()
    } else {
        runnable[0].clone()
    }
}

/// Where settings.json lives; the same folder the Tauri build used on macOS, so settings carry over.
pub fn config_dir() -> PathBuf {
    let home = || PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let base = if cfg!(target_os = "macos") {
        home().join("Library/Application Support")
    } else if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default())
    } else {
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".config"))
    };
    base.join("dev.cadence.desktop")
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Last {
    pub text: String,
    pub raw_text: String,
    pub audio_s: f64,
    /// Engine time for the whole utterance (sum of segments).
    pub engine_ms: f64,
    /// Hotkey stop to text available: the quiet tail, resampling, transcription and the socket round trip.
    pub stop_to_text_ms: f64,
    /// Recording kept going after the stop while the user finished the last word.
    pub tail_ms: f64,
    pub segments: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EngineState {
    Starting,
    Ready(String),
    Failed(String),
}

pub(crate) enum Msg {
    FileProgress(Arc<AtomicBool>, f64),
    ToolDone(Arc<AtomicBool>, Result<files::FileTranscript, String>),
    RewriteExpired(Instant),
    GlobalKey(u32, bool),
    Hotkey(bool),
    StopRecording,
    CancelRecording,
    Menu(String),
    Engine { gen: u64, id: String, swap_from: Option<String>, result: Result<String, String> },
    /// Model download or host startup progress for engine `id`.
    Download { id: String, progress: Option<f32>, text: String },
    /// Pipeline download or non-fatal note, shown as the note.
    Note(Option<String>),
    StandbyStarted { gen: u64, initial_mic: Option<String>, result: Result<StandbyHandle, String> },
    CalibrationProgress(u64, CalibrationState),
    CalibrationDone(u64, Result<WakeWordProfile, String>),
    WakeTriggered(u64, Sender<Option<u64>>),
    Opened(u64, capture::AudioReader, String),
    CaptureClosed(u64),
    /// What has been said so far, for the window only.
    Words(u64, String),
    AssetsInstalled(u64, Result<(), String>),
    Capabilities(u64, Speech),
    DevicesChanged,
    Transcribed(u64, Result<(Last, Option<Vec<f32>>), String>),
    ClipSaved(Result<bool, String>),
    HistoryPruned,
    ReplayFinished(String),
    Retranscribed { gen: u64, id: String, engine: String, language: Option<String>, result: Result<String, String> },
    Ipc(IpcMethod, IpcResponder),
    #[cfg(unix)]
    Signal(SignalAction),
    DictateTimeout(u64),
    PruneAudio,
    PrivacyPoll,
    HideNotchMessage(u64),
    DrawToggle(Option<bool>),
    DrawStrokeFinished(draw::Stroke, screen::ScreenRect, Option<u32>),
    DrawColorChanged(draw::DrawColor),
    DrawUndo,
    DrawRemove(String),
    DrawCopy(String),
    DrawCopyAll,
    DrawDismiss,
    NoteOpened(u64, capture::AudioReader, String),
    NoteSystemOpened(u64, Arc<std::sync::atomic::AtomicU32>, String),
    NoteSystemAudioStatus(u64, String),
    NoteSegmentAdded(u64, notetaker::NoteSegment),
    NoteSpeakersRelabeled(u64, Vec<(u64, notetaker::Speaker)>),
    DiarizeModelReady(Result<PathBuf, String>),
    NoteShotCaptured(u64, notetaker::NoteShot, Vec<u8>),
    NoteShotError(u64, String),
    NoteFinished(u64, Result<f64, String>),
    NoteSummaryDone(String, Result<String, String>),
    UpdateChecked(u64, Result<updater::UpdateCheck, String>),
    UpdateProgress(u64, f32),
    UpdateDownloaded(u64, Result<PathBuf, String>),
}

enum DeadlineJob {
    HideNotchMessage { gen: u64 },
    DictateTimeout { gen: u64 },
    PruneAudio,
    PrivacyPoll,
}

struct DeadlineState {
    jobs: Vec<(Instant, DeadlineJob)>,
    waker: Option<Waker>,
    stop: bool,
}

/// Single worker for deadlines, retention and notch messages.
struct DeadlineWorker {
    tx: Sender<Msg>,
    state: Arc<(Mutex<DeadlineState>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}

impl DeadlineWorker {
    fn new(tx: Sender<Msg>) -> Self {
        Self {
            tx,
            state: Arc::new((Mutex::new(DeadlineState { jobs: Vec::new(), waker: None, stop: false }), Condvar::new())),
            worker: None,
        }
    }

    fn set_waker(&self, waker: Waker) {
        self.state.0.lock().unwrap().waker = Some(waker);
    }

    fn ensure_started(&mut self) {
        if self.worker.is_some() {
            return;
        }
        let tx = self.tx.clone();
        let state = self.state.clone();
        self.worker = Some(std::thread::spawn(move || {
            let (lock, cvar) = &*state;
            let mut st = lock.lock().unwrap();
            loop {
                if st.stop {
                    break;
                }
                let now = Instant::now();
                let next_at = st.jobs.iter().map(|(at, _)| *at).min();
                let Some(earliest) = next_at else {
                    st = cvar.wait(st).unwrap();
                    continue;
                };
                if earliest > now {
                    let (guard, _) = cvar.wait_timeout(st, earliest - now).unwrap();
                    st = guard;
                    continue;
                }
                let mut due = Vec::new();
                let mut i = 0;
                while i < st.jobs.len() {
                    if st.jobs[i].0 <= now {
                        due.push(st.jobs.swap_remove(i));
                    } else {
                        i += 1;
                    }
                }
                due.sort_by_key(|(at, _)| *at);
                let waker = st.waker.clone();
                drop(st);
                for (_, job) in due {
                    let msg = match job {
                        DeadlineJob::HideNotchMessage { gen } => Msg::HideNotchMessage(gen),
                        DeadlineJob::DictateTimeout { gen } => Msg::DictateTimeout(gen),
                        DeadlineJob::PruneAudio => Msg::PruneAudio,
                        DeadlineJob::PrivacyPoll => Msg::PrivacyPoll,
                    };
                    let _ = tx.send(msg);
                }
                if let Some(w) = waker {
                    w.wake();
                }
                st = lock.lock().unwrap();
            }
        }));
    }

    fn schedule_hide_notch(&mut self, delay: Duration, gen: u64) {
        self.ensure_started();
        let (lock, cvar) = &*self.state;
        let mut st = lock.lock().unwrap();
        if !st.stop {
            st.jobs.retain(|(_, j)| !matches!(j, DeadlineJob::HideNotchMessage { .. }));
            st.jobs.push((Instant::now() + delay, DeadlineJob::HideNotchMessage { gen }));
            cvar.notify_one();
        }
    }

    fn schedule_dictate_timeout(&mut self, delay: Duration, gen: u64) {
        self.ensure_started();
        let (lock, cvar) = &*self.state;
        let mut st = lock.lock().unwrap();
        if !st.stop {
            st.jobs.retain(|(_, j)| !matches!(j, DeadlineJob::DictateTimeout { .. }));
            st.jobs.push((Instant::now() + delay, DeadlineJob::DictateTimeout { gen }));
            cvar.notify_one();
        }
    }

    fn clear_dictate_timeout(&mut self) {
        let (lock, _) = &*self.state;
        let mut st = lock.lock().unwrap();
        st.jobs.retain(|(_, j)| !matches!(j, DeadlineJob::DictateTimeout { .. }));
    }

    fn schedule_daily_prune(&mut self) {
        self.ensure_started();
        let (lock, cvar) = &*self.state;
        let mut st = lock.lock().unwrap();
        if !st.stop {
            st.jobs.retain(|(_, j)| !matches!(j, DeadlineJob::PruneAudio));
            st.jobs.push((Instant::now() + Duration::from_secs(86_400), DeadlineJob::PruneAudio));
            cvar.notify_one();
        }
    }

    fn schedule_privacy_poll(&mut self) {
        self.ensure_started();
        let (lock, cvar) = &*self.state;
        let mut st = lock.lock().unwrap();
        if !st.stop {
            st.jobs.retain(|(_, j)| !matches!(j, DeadlineJob::PrivacyPoll));
            st.jobs.push((Instant::now() + Duration::from_millis(500), DeadlineJob::PrivacyPoll));
            cvar.notify_one();
        }
    }

    fn clear_privacy_poll(&mut self) {
        let (lock, _) = &*self.state;
        let mut st = lock.lock().unwrap();
        st.jobs.retain(|(_, j)| !matches!(j, DeadlineJob::PrivacyPoll));
    }

    fn flush_and_stop(&mut self) {
        {
            let (lock, cvar) = &*self.state;
            let mut st = lock.lock().unwrap();
            st.stop = true;
            st.jobs.clear();
            cvar.notify_all();
        }
        if let Some(h) = self.worker.take() { let _ = h.join(); }
    }
}

impl Drop for DeadlineWorker {
    fn drop(&mut self) {
        self.flush_and_stop();
    }
}

#[cfg(target_os = "macos")]
mod mac_timer {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::rc::{Rc, Weak};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    use cadence_notch::Notch;

    type CFRunLoopRef = *mut c_void;
    type CFRunLoopTimerRef = *mut c_void;
    type CFStringRef = *const c_void;

    #[repr(C)]
    struct CFRunLoopTimerContext {
        version: isize,
        info: *mut c_void,
        retain: Option<unsafe extern "C" fn(*const c_void) -> *const c_void>,
        release: Option<unsafe extern "C" fn(*const c_void)>,
        copy_description: Option<unsafe extern "C" fn(*const c_void) -> CFStringRef>,
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFAbsoluteTimeGetCurrent() -> f64;
        fn CFRunLoopGetMain() -> CFRunLoopRef;
        fn CFRunLoopTimerCreate(
            allocator: *const c_void,
            fire_date: f64,
            interval: f64,
            flags: usize,
            order: isize,
            callout: unsafe extern "C" fn(CFRunLoopTimerRef, *mut c_void),
            context: *mut CFRunLoopTimerContext,
        ) -> CFRunLoopTimerRef;
        fn CFRunLoopAddTimer(rl: CFRunLoopRef, timer: CFRunLoopTimerRef, mode: CFStringRef);
        fn CFRunLoopTimerInvalidate(timer: CFRunLoopTimerRef);
        fn CFRelease(cf: *const c_void);
        static kCFRunLoopCommonModes: CFStringRef;
    }

    unsafe extern "C" fn timer_callout(_timer: CFRunLoopTimerRef, info: *mut c_void) {
        let cb = unsafe { &mut *(info as *mut Box<dyn FnMut()>) };
        cb();
    }

    unsafe extern "C" fn release_ctx(info: *const c_void) {
        drop(unsafe { Box::from_raw(info as *mut Box<dyn FnMut()>) });
    }

    pub struct MeterTimer {
        timer: CFRunLoopTimerRef,
    }

    impl MeterTimer {
        pub fn start(notch: &Rc<RefCell<Option<Notch>>>, rms_bits: Arc<AtomicU32>) -> Option<Self> {
            let weak: Weak<RefCell<Option<Notch>>> = Rc::downgrade(notch);
            let cb: Box<dyn FnMut()> = Box::new(move || {
                if let Some(rc) = weak.upgrade() {
                    if let Ok(mut guard) = rc.try_borrow_mut() {
                        if let Some(n) = guard.as_mut() {
                            let rms = f32::from_bits(rms_bits.load(Ordering::Relaxed));
                            n.set_level(cadence_notch::level_from_rms(rms));
                        }
                    }
                }
            });
            let info = Box::into_raw(Box::new(cb)) as *mut c_void;
            let mut ctx = CFRunLoopTimerContext {
                version: 0,
                info,
                retain: None,
                release: Some(release_ctx),
                copy_description: None,
            };
            let timer = unsafe {
                CFRunLoopTimerCreate(
                    std::ptr::null(),
                    CFAbsoluteTimeGetCurrent() + 0.05,
                    0.05,
                    0,
                    0,
                    timer_callout,
                    &mut ctx,
                )
            };
            if timer.is_null() {
                unsafe { release_ctx(info) };
                return None;
            }
            unsafe {
                CFRunLoopAddTimer(CFRunLoopGetMain(), timer, kCFRunLoopCommonModes);
            }
            Some(Self { timer })
        }
    }

    impl Drop for MeterTimer {
        fn drop(&mut self) {
            unsafe {
                CFRunLoopTimerInvalidate(self.timer);
                CFRelease(self.timer);
            }
        }
    }
}

struct StandbyHandle {
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    hands_free_stop: Arc<AtomicBool>,
    hands_free_cancel: Arc<AtomicBool>,
    keep_audio: Arc<AtomicBool>,
    engine_ready: Arc<AtomicBool>,
    language: Arc<Mutex<Option<String>>>,
    endpoint_settings: Arc<Mutex<(vad::EndpointProfile, bool)>>,
    bus: Arc<capture::AudioBus>,
    worker: Option<JoinHandle<()>>,
}

impl StandbyHandle {
    fn set_paused(&self, paused: bool) {
        if self.paused.swap(paused, Ordering::Relaxed) != paused {
            self.bus.set_paused(paused);
        }
    }
}

impl Drop for StandbyHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

/// The app's state. `view.rs` draws it; this file reacts to hotkeys, the tray and worker threads.
pub struct Cadence {
    pub settings: Settings,
    settings_path: PathBuf,
    pub tab: Tab,
    pub engines: Vec<String>,
    pub microphones: Vec<String>,
    pub engine: EngineState,
    tools: tools::Tools,
    session: Option<Session>,
    outcome: &'static str,
    retry_gen: u64,
    preview: Option<(String, history::Revision)>,
    speech: Speech,
    switching: bool,
    advanced: bool,
    actual_mic: Option<String>,
    pub note: Option<String>,
    pub last: Option<Last>,
    /// The words so far while someone speaks, and where the newest of them start.
    words: String,
    new_words: usize,
    show_words: Arc<AtomicBool>,
    profile_id: String,
    correction_edit: Option<String>,
    last_timing: Option<String>,
    pub save_error: Option<String>,
    /// The settings view is capturing a new hotkey.
    pub capturing_hotkey: bool,
    pub copied_at: Option<Instant>,
    pub indicator: Option<Phase>,
    pub indicator_level: f32,
    pub wake_calibrated: bool,
    pub calibration: CalibrationState,
    pub startup_progress: Option<f32>,

    pub dictionary: Dictionary,
    pub history: Option<Arc<Mutex<HistoryStore>>>,
    pub clip_usage: (usize, u64),
    pub history_query: String,
    pub history_copied_id: Option<(String, Instant)>,
    pub dict_from_input: String,
    pub dict_to_input: String,
    pub snippet_trigger_input: String,
    pub snippet_body_input: String,
    pub workspace_vocab_name: Option<String>,
    repo_context: repo_context::RepoContextCache,
    auto_repo_overlay_active: bool,
    intent_classifier: intent::HybridIntentClassifier,
    pending_confirmation: Option<intent::PendingConfirmation>,
    pub playing_clip_id: Option<String>,
    pub retranscribing_id: Option<String>,
    pub ipc_socket_path: PathBuf,
    pub ipc_active: bool,

    pub note_store: Option<Arc<Mutex<notetaker::NoteStore>>>,
    pub note_writer: notetaker::NoteWriter,
    pub active_note: Option<ActiveNotetaker>,
    pub selected_note_id: Option<String>,
    pub note_subtab: NoteSubtab,
    pub note_query: String,
    pub note_transcript_query: String,
    pub note_export_path: String,
    pub note_status: Option<String>,
    pub note_summarizing: Option<Arc<AtomicBool>>,
    pub note_disk_usage: (usize, usize, u64),
    pub audio_apps: Vec<system_audio::AudioAppSource>,
    pub diarize_downloading: bool,
    pub note_edit_id: Option<String>,
    pub note_edit_title: String,
    pub note_edit_thoughts: String,
    pub privacy_input: String,
    pub custom_cmd_phrase: String,
    pub custom_cmd_switch: bool,
    pub custom_cmd_target: Option<String>,
    pub custom_cmd_scope: Option<String>,
    pub privacy_paused_app: Option<String>,
    privacy_paused_standby: bool,
    privacy_paused_notetaker: bool,
    pub update_state: updater::UpdateState,
    update_gen: u64,
    pub draw_active: bool,
    pub draw_color: draw::DrawColor,
    pub draw_session: draw::DrawSession,
    pub last_draw_captures: Vec<draw::DrawCapture>,
    pub draw_copied_id: Option<(String, Instant)>,
    pub capturing_draw_hotkey: bool,
    pub draw_hotkey_error: Option<String>,
    draw_hotkey: Option<HotKey>,
    draw_overlay: Option<draw_overlay::DrawOverlay>,
    #[cfg(target_os = "macos")]
    draw_dock: Option<draw_overlay::DrawDock>,
    thumb_cache: std::collections::HashMap<String, cpui::Bitmap>,
    thumb_order: std::collections::VecDeque<String>,
    pub lightbox: Option<LightboxState>,
    note_gen: u64,

    manager: Arc<EngineManager>,
    /// Counts engine starts; a start that a newer one replaced (say, mid-download) exits without swapping.
    starts: Arc<std::sync::atomic::AtomicU64>,
    live_engine: Option<String>,
    hotkey_error: Option<String>,
    profile_path: PathBuf,
    calibration_stop: Option<Arc<AtomicBool>>,
    calibration_gen: u64,
    reader: Option<capture::AudioReader>,
    standby: Option<StandbyHandle>,
    standby_starting: bool,
    standby_stop: Option<Arc<AtomicBool>>,
    standby_gen: u64,
    pressed_at: Option<Instant>,
    notch_msg_gen: u64,
    audio_out: AudioOut,
    esc_enabled: Arc<AtomicBool>,
    modkey: Option<ModKeyWatcher>,
    media_guard: Option<MediaGuard>,
    ipc_server: Option<IpcServer>,
    #[cfg(unix)]
    signal_watcher: Option<SignalWatcher>,
    #[cfg(unix)]
    pid_file: Option<PidFile>,
    dictate_gen: u64,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    waker: Option<Waker>,
    started: bool,
    tray: Option<TrayIcon>,
    last_tray: Option<(&'static str, &'static str)>,
    hotkeys: Option<GlobalHotKeyManager>,
    rewrite_key: Option<(HotKey, Instant, bool)>,
    hotkey: Option<HotKey>,
    notch: Rc<RefCell<Option<Notch>>>,
    #[cfg(target_os = "macos")]
    meter_timer: Option<mac_timer::MeterTimer>,
    deadline: DeadlineWorker,
}

fn idle_sleep_duration(secs: u64) -> Option<Duration> {
    (secs > 0).then(|| Duration::from_secs(secs))
}

impl Cadence {
    pub fn new() -> Self {
        #[cfg(not(test))]
        let dir = config_dir();
        #[cfg(test)]
        let dir = {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            std::env::temp_dir().join(format!("cad-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)))
        };
        let settings_path = dir.join("settings.json");
        let profile_path = dir.join("wakeword_profile.json");
        let wake_calibrated = profile_path.exists();
        let (tx, rx) = channel();
        let engines: Vec<String> = runnable_engines().iter().map(|e| e.id.clone()).collect();
        let mut settings = Settings::load(&settings_path);
        settings.engine = resolve_engine(&settings.engine, &Settings::default().engine, &engines);
        let dictionary = Dictionary::load(dir.join("dictionary.toml"));
        let history = HistoryStore::open(dir.join("history"))
            .map_err(|e| eprintln!("history: {e:#}"))
            .ok()
            .map(|store| Arc::new(Mutex::new(store)));
        let clip_usage = history.as_ref().map(|h| h.lock().unwrap().clip_disk_usage()).unwrap_or((0, 0));
        let note_store = notetaker::NoteStore::open(dir.join("notes"))
            .map_err(|e| eprintln!("notes: {e:#}"))
            .ok()
            .map(|store| Arc::new(Mutex::new(store)));
        let note_disk_usage = note_store.as_ref().map(|s| s.lock().unwrap().disk_usage()).unwrap_or((0, 0, 0));
        let ipc_socket_path = ipc::default_socket_path(&dir);
        let deadline = DeadlineWorker::new(tx.clone());
        let manager = Arc::new(EngineManager::new(None, Duration::from_secs(120)));
        manager.set_whisper_mode(settings.whisper_mode);
        manager.set_idle_timeout(idle_sleep_duration(settings.engine_idle_sleep_secs));
        manager.set_battery_throttling(settings.battery_throttling);
        let intent_classifier =
            intent::HybridIntentClassifier::load_or_lexical(&paths().models, &dir);
        Self {
            settings,
            settings_path,
            tab: Tab::Home,
            engines,
            microphones: capture::devices(),
            engine: EngineState::Starting,
            tools: Default::default(),
            session: None,
            outcome: "",
            retry_gen: 0,
            preview: None,
            speech: Speech::default(),
            switching: false,
            advanced: false,
            actual_mic: None,
            note: None,
            last: None,
            words: String::new(),
            new_words: 0,
            show_words: Arc::default(),
            profile_id: String::new(),
            correction_edit: None,
            last_timing: None,
            save_error: None,
            capturing_hotkey: false,
            copied_at: None,
            indicator: None,
            indicator_level: 0.0,
            wake_calibrated,
            calibration: CalibrationState::Idle,
            startup_progress: None,
            dictionary,
            history,
            clip_usage,
            history_query: String::new(),
            history_copied_id: None,
            dict_from_input: String::new(),
            dict_to_input: String::new(),
            snippet_trigger_input: String::new(),
            snippet_body_input: String::new(),
            workspace_vocab_name: None,
            repo_context: repo_context::RepoContextCache::default(),
            auto_repo_overlay_active: false,
            intent_classifier,
            pending_confirmation: None,
            playing_clip_id: None,
            retranscribing_id: None,
            ipc_socket_path,
            ipc_active: false,
            note_store,
            note_writer: notetaker::NoteWriter::new(),
            active_note: None,
            selected_note_id: None,
            note_subtab: NoteSubtab::Transcript,
            note_query: String::new(),
            note_transcript_query: String::new(),
            note_export_path: String::new(),
            note_status: None,
            note_summarizing: None,
            note_disk_usage,
            audio_apps: Vec::new(),
            diarize_downloading: false,
            note_edit_id: None,
            note_edit_title: String::new(),
            note_edit_thoughts: String::new(),
            privacy_input: String::new(),
            custom_cmd_phrase: String::new(),
            custom_cmd_switch: false,
            custom_cmd_target: None,
            custom_cmd_scope: None,
            privacy_paused_app: None,
            privacy_paused_standby: false,
            privacy_paused_notetaker: false,
            update_state: updater::UpdateState::Idle,
            update_gen: 0,
            draw_active: false,
            draw_color: draw::DrawColor::Amber,
            draw_session: draw::DrawSession::new(),
            last_draw_captures: Vec::new(),
            draw_copied_id: None,
            capturing_draw_hotkey: false,
            draw_hotkey_error: None,
            draw_hotkey: None,
            draw_overlay: None,
            #[cfg(target_os = "macos")]
            draw_dock: None,
            thumb_cache: std::collections::HashMap::new(),
            thumb_order: std::collections::VecDeque::new(),
            lightbox: None,
            note_gen: 0,
            manager,
            starts: Arc::default(),
            live_engine: None,
            hotkey_error: None,
            profile_path,
            calibration_stop: None,
            calibration_gen: 0,
            reader: None,
            standby: None,
            standby_starting: false,
            standby_stop: None,
            standby_gen: 0,
            pressed_at: None,
            notch_msg_gen: 0,
            audio_out: AudioOut::new(),
            esc_enabled: Arc::new(AtomicBool::new(false)),
            modkey: None,
            media_guard: None,
            ipc_server: None,
            #[cfg(unix)]
            signal_watcher: None,
            #[cfg(unix)]
            pid_file: None,
            dictate_gen: 0,
            tx,
            rx,
            waker: None,
            started: false,
            tray: None,
            last_tray: None,
            hotkeys: None,
            rewrite_key: None,
            hotkey: None,
            notch: Rc::new(RefCell::new(None)),
            #[cfg(target_os = "macos")]
            meter_timer: None,
            deadline,
        }
    }

    pub fn current_rms(&self) -> f32 {
        self.reader
            .as_ref()
            .map(|r| r.rms())
            .or_else(|| self.standby.as_ref().map(|s| s.bus.rms()))
            .unwrap_or(0.0)
    }

    fn send(&self) -> impl Fn(Msg) + Send + Clone + 'static {
        let (tx, waker) = (self.tx.clone(), self.waker.clone());
        move |m| {
            let _ = tx.send(m);
            if let Some(w) = &waker {
                w.wake();
            }
        }
    }

    /// First `update`, on the main thread with the event loop running: tray, hotkey, engine.
    fn start(&mut self, app: &mut AppControl<'_>) {
        let waker = app.waker();
        self.deadline.set_waker(waker.clone());
        self.waker = Some(waker);
        #[cfg(target_os = "macos")]
        menu_bar_only();

        let send = self.send();
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| send(Msg::Menu(e.id.0)))));
        let send = self.send();
        GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| send(Msg::GlobalKey(e.id, e.state == HotKeyState::Pressed))));

        let menu = Menu::new();
        let _ = menu.append(&MenuItem::with_id("open", "Open Cadence", true, None));
        let _ = menu.append(&MenuItem::with_id("quit", "Quit Cadence", true, None));
        // Template icons (tinted for light/dark menu bars) exist only on macOS.
        #[cfg(target_os = "macos")]
        let tray = TrayIconBuilder::new().with_icon_templated(tray_glyph());
        #[cfg(not(target_os = "macos"))]
        let tray = TrayIconBuilder::new().with_icon(tray_glyph());
        self.tray = tray
            .with_menu(Box::new(menu))
            .with_tooltip("Cadence")
            .build()
            .map_err(|e| eprintln!("tray icon: {e}"))
            .ok();

        self.hotkeys = GlobalHotKeyManager::new().map_err(|e| eprintln!("hotkeys: {e}")).ok();
        let initial_modkey = match hotkey::parse_spec(&self.settings.hotkey) {
            HotkeySpec::ModifierOnly(mk) => Some(mk),
            HotkeySpec::Combo(_) => None,
        };
        let send_hk = self.send();
        let send_cancel = self.send();
        self.modkey = ModKeyWatcher::start(
            initial_modkey,
            self.esc_enabled.clone(),
            move |pressed| send_hk(Msg::Hotkey(pressed)),
            move || send_cancel(Msg::CancelRecording),
        )
        .map_err(|e| eprintln!("modkey watcher: {e:#}"))
        .ok();

        let accelerator = self.settings.hotkey.clone();
        if let Err(e) = self.register_hotkey(&accelerator) {
            self.hotkey_error = Some(e.clone());
            self.note = Some(e);
        }
        if self.settings.draw_enabled {
            let draw_acc = self.settings.draw_hotkey.clone();
            if let Err(e) = self.register_draw_hotkey(&draw_acc) {
                self.draw_hotkey_error = Some(e);
            }
        }

        let actual_autostart = autostart::is_enabled();
        if !self.settings.is_damaged() && self.settings.launch_at_login != actual_autostart {
            self.settings.launch_at_login = actual_autostart;
            let _ = self.settings.save(&self.settings_path);
        }

        // The singleton Focus handshake remains available even with external controls off.
        self.start_ipc_server();

        #[cfg(unix)]
        {
            self.pid_file = PidFile::create(&config_dir())
                .map_err(|e| eprintln!("pid file: {e:#}"))
                .ok();
            let send_sig = self.send();
            self.signal_watcher = SignalWatcher::start(move |action| send_sig(Msg::Signal(action)))
                .map_err(|e| eprintln!("signals: {e:#}"))
                .ok();
        }

        self.spawn_prune_audio(self.settings.retention_for_pruning());
        self.deadline.schedule_daily_prune();

        self.start_engine();
        if self.settings.wake_word {
            self.start_standby();
        }
        if self.settings.auto_check_updates {
            self.check_for_updates();
        }
        app.open_window(Window::MAIN, window_options());
    }

    fn start_ipc_server(&mut self) {
        if self.ipc_server.is_some() {
            return;
        }
        let send = self.send();
        match IpcServer::start(&self.ipc_socket_path, move |method, reply| {
            send(Msg::Ipc(method, reply));
        }) {
            Ok(srv) => {
                self.ipc_server = Some(srv);
                self.ipc_active = true;
            }
            Err(e) => {
                self.ipc_active = false;
                eprintln!("ipc: {e:#}");
            }
        }
    }

    fn register_hotkey(&mut self, accelerator: &str) -> Result<(), String> {
        match hotkey::parse_spec(accelerator) {
            HotkeySpec::ModifierOnly(mk) => {
                if cfg!(windows) && mk == hotkey::ModifierKey::Fn {
                    return Err("Fn is unavailable on Windows".into());
                }
                let watcher = self
                    .modkey
                    .as_ref()
                    .ok_or_else(|| "modifier-only hotkeys unavailable on this system".to_string())?;
                if let (Some(manager), Some(old)) = (&self.hotkeys, self.hotkey.take()) {
                    let _ = manager.unregister(old);
                }
                watcher.set_active_key(Some(mk));
                self.hotkey_error = None;
                Ok(())
            }
            HotkeySpec::Combo(acc) => {
                if let Some(watcher) = &self.modkey {
                    watcher.set_active_key(None);
                }
                let manager = self.hotkeys.as_ref().ok_or("global hotkeys unavailable")?;
                let key = HotKey::from_str(&acc).map_err(|e| format!("{acc}: {e}"))?;
                if self.rewrite_key.is_some_and(|(k, _, _)| k.id() == key.id()) {
                    return Err("Finish selection capture before assigning this shortcut.".into());
                }
                if let Some(old) = self.hotkey.take() {
                    let _ = manager.unregister(old);
                }
                manager.register(key).map_err(|e| format!("{acc}: {e}"))?;
                self.hotkey = Some(key);
                self.hotkey_error = None;
                Ok(())
            }
        }
    }

    /// Starts (or swaps to) the configured engine host in the background.
    pub fn start_engine(&mut self) {
        self.launch_engine(None);
    }

    fn launch_engine(&mut self, swap_from: Option<String>) {
        self.launch_checked(swap_from, false);
    }

    fn launch_checked(&mut self, swap_from: Option<String>, repair: bool) {
        if self.session.is_some() || self.switching || self.retranscribing_id.is_some() { return; }
        self.switching = true;
        self.startup_progress = None;
        if swap_from.is_none() {
            self.engine = EngineState::Starting;
            if let Some(s) = &self.standby {
                s.engine_ready.store(false, Ordering::Relaxed);
            }
        }
        let (id, manager, send) = (self.settings.engine.clone(), self.manager.clone(), self.send());
        let (starts, me) = (self.starts.clone(), self.starts.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1);
        let is_swap = swap_from.is_some();
        std::thread::spawn(move || {
            let mut swap_from = swap_from;
            let p = paths();
            let result = (|| {
                let entry = runnable_engines()
                    .iter()
                    .find(|e| e.id == id)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("engine {id:?} is not available on this computer"))?;
                let mut last = None;
                let progress = |done: u64, total: u64| {
                    let mb = |b: u64| b / 1_000_000;
                    if last.replace(mb(done)) != Some(mb(done)) {
                        let progress = (total > 0).then(|| (done as f32 / total as f32).clamp(0.0, 1.0));
                        let text = format!("downloading the model: {} of {} MB", mb(done), mb(total));
                        send(Msg::Download { id: id.clone(), progress, text });
                    }
                };
                if repair {
                    entry.repair_model(&p.models, progress)?;
                } else {
                    if entry.verify_cached(&p.models).is_err() {
                        // Leave the new choice selected for explicit repair. No implicit downloads.
                        swap_from = None;
                        anyhow::bail!("Model missing or damaged. Choose Download or repair model.");
                    }
                }
                if starts.load(std::sync::atomic::Ordering::SeqCst) != me {
                    return anyhow::Ok(None);
                }
                let (starts_cb, id_cb, send_cb) = (starts.clone(), id.clone(), send.clone());
                let on_progress = move |pct: f32, label: &str| {
                    if starts_cb.load(std::sync::atomic::Ordering::SeqCst) == me {
                        let text = if label.is_empty() {
                            "loading the speech model…".to_string()
                        } else {
                            label.to_string()
                        };
                        send_cb(Msg::Download { id: id_cb.clone(), progress: Some(pct), text });
                    }
                };
                let info = if is_swap {
                    manager.swap_with_progress(&entry, &p.models, &p.hosts, on_progress)?
                } else {
                    manager.start_with_progress(&entry, &p.models, &p.hosts, on_progress)?
                };
                anyhow::Ok(Some((info["id"].as_str().unwrap_or(&id).to_string(), Speech::from_info(&info))))
            })();
            match result {
                Ok(None) => {}
                Ok(Some((ready_id, speech))) => {
                    send(Msg::Capabilities(me, speech));
                    send(Msg::Engine { gen: me, id, swap_from, result: Ok(ready_id) });
                }
                Err(e) => send(Msg::Engine { gen: me, id, swap_from, result: Err(format!("{e:#}")) }),
            }
        });
    }

    fn start_standby(&mut self) {
        if self.standby.is_some() || self.standby_starting {
            return;
        }
        self.standby_starting = true;
        let stop = Arc::new(AtomicBool::new(false));
        self.standby_stop = Some(stop.clone());
        self.standby_gen += 1;
        let gen = self.standby_gen;
        let mic = self.settings.microphone.clone();
        let initial_mic = mic.clone();
        let lang = self.settings.language.clone();
        let whisper_init = self.settings.whisper_mode;
        let endpoint_profile_init = self.settings.endpoint_profile;
        let keep_audio_init = self.settings.history_enabled && self.settings.audio_retention != AudioRetention::Off;
        let engine_is_ready = matches!(self.engine, EngineState::Ready(_));
        let profile_path = self.profile_path.clone();
        let manager = self.manager.clone();
        let send = self.send();

        let draft = Draft::new(self.show_words.clone());
        std::thread::spawn(move || {
            let p = paths();
            let mut last = None;
            let send_worker = send.clone();
            let res = engine::ensure_pipeline_models(&p.models, p.resources.as_deref(), |done, total| {
                let mb = |b: u64| b / 1_000_000;
                if last.replace(mb(done)) != Some(mb(done)) {
                    send(Msg::Note(Some(format!("downloading voice pipeline: {} of {} MB", mb(done), mb(total)))));
                }
            })
            .and_then(|pp| {
                let profile = WakeWordProfile::load(&profile_path).ok();
                let detector = WakeWordDetector::load(
                    &pp.mel,
                    &pp.emb,
                    pp.wake_word.as_deref(),
                    profile,
                    WakeWordConfig::default(),
                )?;
                let mut endpointer = EndpointPipeline::load(
                    &pp.silero_vad,
                    &pp.smart_turn,
                    TurnConfig::for_profile(endpoint_profile_init, false),
                )?;
                endpointer.set_whisper_mode(whisper_init);
                Ok((detector, endpointer))
            })
            .and_then(|(detector, endpointer)| {
                anyhow::ensure!(!stop.load(Ordering::Acquire), "wake listening cancelled");
                let paused = Arc::new(AtomicBool::new(false));
                let hands_free_stop = Arc::new(AtomicBool::new(false));
                let hands_free_cancel = Arc::new(AtomicBool::new(false));
                let keep_audio = Arc::new(AtomicBool::new(keep_audio_init));
                let engine_ready = Arc::new(AtomicBool::new(engine_is_ready));
                let language = Arc::new(Mutex::new(lang));
                let endpoint_settings = Arc::new(Mutex::new((endpoint_profile_init, whisper_init)));
                // Never queue minutes of background audio behind a stalled host.
                let (chunk_tx, chunk_rx) = std::sync::mpsc::sync_channel::<Vec<f32>>(64);
                let overflow = Arc::new(AtomicBool::new(false));
                let dropped = overflow.clone();
                let send_dev = send_worker.clone();
                let bus = Arc::new(capture::AudioBus::start(
                    mic.as_deref(), stop.clone(),
                    move |samples| {
                        if chunk_tx.try_send(samples.to_vec()).is_err() {
                            dropped.store(true, Ordering::Release);
                        }
                    },
                    move || send_dev(Msg::DevicesChanged),
                )?);

                let (bus_w, stop_w, paused_w, hf_w, hfc_w, ka_w, er_w, lang_w, ep_w) = (
                    bus.clone(),
                    stop.clone(),
                    paused.clone(),
                    hands_free_stop.clone(),
                    hands_free_cancel.clone(),
                    keep_audio.clone(),
                    engine_ready.clone(),
                    language.clone(),
                    endpoint_settings.clone(),
                );
                let worker = std::thread::spawn(move || {
                    run_standby(
                        gen, overflow,
                        bus_w,
                        chunk_rx,
                        detector,
                        endpointer,
                        manager,
                        stop_w,
                        paused_w,
                        hf_w,
                        hfc_w,
                        ka_w,
                        er_w,
                        lang_w,
                        ep_w,
                        draft,
                        send_worker,
                    );
                });
                Ok(StandbyHandle {
                    stop,
                    paused,
                    hands_free_stop,
                    hands_free_cancel,
                    keep_audio,
                    engine_ready,
                    language,
                    endpoint_settings,
                    bus,
                    worker: Some(worker),
                })
            });
            send(Msg::StandbyStarted { gen, initial_mic, result: res.map_err(|e| format!("{e:#}")) });
        });
    }

    fn stop_standby(&mut self) {
        // Stop capture even if the wake worker is waiting for a transcribe response.
        if let Some(stop) = self.standby_stop.take() { stop.store(true, Ordering::Release); }
        self.standby_starting = false;
        self.standby_gen += 1;
        self.privacy_paused_standby = false;
        if let Some(h) = self.standby.take() {
            // Drop on a worker thread so joining AudioBus backoff never stalls the UI thread.
            std::thread::spawn(move || drop(h));
        }
        if self.session.as_ref().is_some_and(|s| s.source == UtteranceSource::WakeWord) {
            self.cancel_dictation();
        }
        self.refresh_privacy_state();
    }

    pub(crate) fn refresh_privacy_state(&mut self) {
        let should_poll = (self.standby.is_some() || self.active_note.is_some())
            && self.settings.privacy_blacklist_enabled;
        let matched = if should_poll {
            privacy::check_focused_app(&self.settings)
        } else {
            None
        };
        self.apply_privacy_match(matched);
        if should_poll {
            self.deadline.schedule_privacy_poll();
        } else {
            self.deadline.clear_privacy_poll();
        }
    }

    pub(crate) fn apply_privacy_match(&mut self, matched: Option<privacy::PrivacyMatch>) {
        let label = matched.as_ref().map(|m| m.app_label.clone());
        let was_paused_standby = self.privacy_paused_standby;
        let was_paused_note = self.privacy_paused_notetaker;
        let prev_app = self.privacy_paused_app.clone();
        self.privacy_paused_app = label.clone();

        let other_busy = self.listening() || self.transcribing() || self.calibration != CalibrationState::Idle;
        self.privacy_paused_standby = matched.is_some() && self.standby.is_some();
        if let Some(s) = &self.standby {
            s.set_paused(other_busy || matched.is_some());
        }

        self.privacy_paused_notetaker = matched.is_some() && self.active_note.is_some();
        if let Some(active) = &self.active_note {
            if let Some(w) = &active.workers {
                w.set_privacy_paused(matched.is_some());
            }
            if let Some(ref app_name) = label {
                if prev_app.as_ref() != Some(app_name) || !was_paused_note {
                    self.note_status = Some(format!("Privacy pause ({app_name}): mic & screenshots paused."));
                }
            } else if was_paused_note {
                self.note_status = Some("Privacy pause ended: Notetaker resumed.".into());
            }
        }
        let _ = was_paused_standby;
    }

    pub fn start_calibration(&mut self) {
        if self.calibration != CalibrationState::Idle || self.listening() || self.transcribing() {
            return;
        }
        self.note = self.hotkey_error.clone();
        self.stop_standby();
        let stop = Arc::new(AtomicBool::new(false));
        self.calibration_stop = Some(stop.clone());
        self.calibration_gen += 1;
        let gen = self.calibration_gen;
        self.calibration = CalibrationState::Preparing;

        let mic = self.settings.microphone.clone();
        let phrase = {
            let trimmed = self.settings.wake_phrase.trim();
            if trimmed.is_empty() {
                "hey cadence".to_string()
            } else {
                trimmed.to_string()
            }
        };
        let send = self.send();

        std::thread::spawn(move || {
            let p = paths();
            let mut last = None;
            let res = (|| -> anyhow::Result<WakeWordProfile> {
                let pp = engine::ensure_pipeline_models(&p.models, p.resources.as_deref(), |done, total| {
                    let mb = |b: u64| b / 1_000_000;
                    if last.replace(mb(done)) != Some(mb(done)) {
                        send(Msg::Note(Some(format!("downloading voice pipeline: {} of {} MB", mb(done), mb(total)))));
                    }
                })?;
                if stop.load(Ordering::Relaxed) {
                    anyhow::bail!("cancelled");
                }
                let mut vad = SileroVad::load(&pp.silero_vad)?;
                let mut extractor = WakeWordDetector::load_extractor(&pp.mel, &pp.emb)?;
                let rec = capture::start(mic.as_deref())?;

                let mut takes: Vec<Vec<f32>> = Vec::with_capacity(ENROLL_TAKES);
                let mut hint = format!("Say “{phrase}” clearly…");
                while takes.len() < ENROLL_TAKES && !stop.load(Ordering::Relaxed) {
                    send(Msg::CalibrationProgress(gen, CalibrationState::Listening {
                        phrase: phrase.clone(),
                        done: takes.len(),
                        total: ENROLL_TAKES,
                        hint: hint.clone(),
                    }));
                    let _ = rec.drain_16k();
                    if let Some(take) = capture_calibration_take(&rec, &mut vad, &stop)? {
                        takes.push(take);
                        hint = format!("Nice — say “{phrase}” again…");
                    } else {
                        hint = format!("Didn't catch that — say “{phrase}” again…");
                    }
                }

                // Stage 2: capture 5 seconds of normal speech / room noise for negative calibration.
                let mut neg_audio = Vec::with_capacity(16_000 * 5);
                for sec in (1..=5u64).rev() {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    send(Msg::CalibrationProgress(gen, CalibrationState::NegativeSpeech {
                        remaining_s: sec,
                        hint: "Speak a normal sentence or pause quietly for room calibration…".into(),
                    }));
                    let end = Instant::now() + Duration::from_secs(1);
                    while Instant::now() < end && !stop.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(40));
                        neg_audio.extend_from_slice(&rec.drain_16k());
                    }
                }

                let _ = rec.finish();
                if stop.load(Ordering::Relaxed) {
                    anyhow::bail!("cancelled");
                }
                send(Msg::CalibrationProgress(gen, CalibrationState::Saving));
                let profile = extractor.enroll_few_shot(&phrase, &takes, &neg_audio)?;

                // Stage 3: brief live 1-shot confirmation test (non-blocking if silent).
                if let Ok(verify_rec) = capture::start(mic.as_deref()) {
                    send(Msg::CalibrationProgress(gen, CalibrationState::Verifying {
                        phrase: phrase.clone(),
                        score: None,
                        passed: false,
                    }));
                    let _ = verify_rec.drain_16k();
                    if let Ok(Some(test_take)) = capture_calibration_take(&verify_rec, &mut vad, &stop) {
                        if let Ok(Some(win)) = extractor.extract_take_window(&test_take) {
                            let sc = profile.score(&win);
                            let passed = sc >= profile.threshold;
                            send(Msg::CalibrationProgress(gen, CalibrationState::Verifying {
                                phrase: phrase.clone(),
                                score: Some(sc),
                                passed,
                            }));
                            if passed {
                                std::thread::sleep(Duration::from_millis(700));
                            }
                        }
                    }
                    let _ = verify_rec.finish();
                }

                Ok(profile)
            })();
            send(Msg::CalibrationDone(gen, res.map_err(|e| format!("{e:#}"))));
        });
    }

    pub fn cancel_calibration(&mut self) {
        if let Some(s) = self.calibration_stop.take() {
            s.store(true, Ordering::Relaxed);
        }
        self.calibration_gen += 1;
        self.calibration = CalibrationState::Idle;
        if self.settings.wake_word {
            self.start_standby();
        }
    }

    pub fn clear_calibration(&mut self) {
        if self.calibration != CalibrationState::Idle { self.cancel_calibration(); }
        if let Err(e) = std::fs::remove_file(&self.profile_path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                self.note = Some(format!("Could not delete voice profile: {e}"));
                return;
            }
        }
        self.wake_calibrated = false;
        if self.settings.wake_word {
            self.stop_standby();
            self.start_standby();
        }
    }

    /// Applies a settings change at once and saves it; a rejected hotkey keeps the old one.
    pub fn apply(&mut self, mut new: Settings) {
        new.notetaker_system_audio = new.notetaker_audio_mode.uses_system();
        new.sync_retention(&self.settings);
        if (self.session.is_some() || self.retranscribing_id.is_some() || self.switching || self.calibration != CalibrationState::Idle)
            && (new.engine != self.settings.engine || new.language != self.settings.language
                || new.microphone != self.settings.microphone || new.hotkey != self.settings.hotkey
                || new.mode != self.settings.mode || (new.wake_word && !self.settings.wake_word)) {
            self.save_error = Some("Finish the current operation before changing input or engine.".into());
            return;
        }
        self.save_error = None;
        if new.hotkey != self.settings.hotkey {
            let old = self.settings.hotkey.clone();
            if let Err(e) = self.register_hotkey(&new.hotkey) {
                let _ = self.register_hotkey(&old);
                self.save_error = Some(format!("can't use that shortcut ({e})"));
                return;
            }
        }
        if new.launch_at_login != self.settings.launch_at_login {
            if let Err(e) = autostart::set_enabled(new.launch_at_login) {
                self.save_error = Some(format!("couldn't update launch at login: {e}"));
                return;
            }
        }
        if let Err(e) = new.save(&self.settings_path) {
            self.save_error = Some(format!("Settings not saved. Check before restarting: {e}"));
            if new.hotkey != self.settings.hotkey { let _ = self.register_hotkey(&self.settings.hotkey.clone()); }
            if new.launch_at_login != self.settings.launch_at_login { let _ = autostart::set_enabled(self.settings.launch_at_login); }
            new.restrict_after_save_failure(&self.settings);
        }
        let old_engine = self.settings.engine.clone();
        let engine_changed = new.engine != old_engine;
        let mic_changed = new.microphone != self.settings.microphone;
        let lang_changed = new.language != self.settings.language;
        let wake_changed = new.wake_word != self.settings.wake_word;
        let draw_changed = new.draw_enabled != self.settings.draw_enabled
            || new.draw_hotkey != self.settings.draw_hotkey;
        let old_retention = self.settings.audio_retention;
        let new_retention = new.audio_retention;
        let retention_changed = new_retention != old_retention || new.history_enabled != self.settings.history_enabled;
        let whisper_changed = new.whisper_mode != self.settings.whisper_mode;
        let profile_changed = new.endpoint_profile != self.settings.endpoint_profile;
        let idle_sleep_changed = new.engine_idle_sleep_secs != self.settings.engine_idle_sleep_secs;
        let battery_throttling_changed = new.battery_throttling != self.settings.battery_throttling;

        self.settings = new;
        if !self.settings.commands && !self.settings.natural_commands {
            self.pending_confirmation = None;
        }
        if !self.settings.auto_repo_context
            && self.auto_repo_overlay_active
            && self.workspace_vocab_name.is_none()
        {
            self.dictionary.clear_workspace_overlay();
            self.auto_repo_overlay_active = false;
        }
        if retention_changed {
            if let Some(store) = &self.history { store.lock().unwrap().invalidate_clip_writes(); }
            self.invalidate_retry();
            if let Some(s) = &mut self.session {
                s.retain &= self.settings.history_enabled;
                s.audio = false;
            }
        }
        if self.session.as_ref().is_some_and(|s| s.external() &&
            (!self.settings.ipc_enabled || !self.settings.allow_agent_mic_trigger ||
                (!matches!(s.output, Output::ReturnOnly) && !self.settings.allow_external_insert))) {
            self.cancel_dictation();
        }
        self.manager.set_whisper_mode(self.settings.whisper_mode);
        if idle_sleep_changed {
            self.manager.set_idle_timeout(idle_sleep_duration(self.settings.engine_idle_sleep_secs));
        }
        if battery_throttling_changed {
            self.manager.set_battery_throttling(self.settings.battery_throttling);
        }
        if engine_changed {
            let swap_from = match &self.engine {
                EngineState::Ready(id) => Some(id.clone()),
                _ => None,
            };
            self.launch_engine(swap_from);
        }
        if let Some(s) = &self.standby {
            if mic_changed {
                s.bus.set_device(self.settings.microphone.as_deref());
            }
            if lang_changed {
                *s.language.lock().unwrap() = self.settings.language.clone();
            }
            if whisper_changed || profile_changed {
                *s.endpoint_settings.lock().unwrap() = (self.settings.endpoint_profile, self.settings.whisper_mode);
            }
            if retention_changed {
                s.keep_audio.store(
                    self.settings.history_enabled && self.settings.audio_retention != AudioRetention::Off,
                    Ordering::Relaxed,
                );
            }
        }
        if wake_changed {
            if self.settings.wake_word {
                self.start_standby();
            } else {
                self.stop_standby();
            }
        }
        if draw_changed {
            if self.settings.draw_enabled {
                let acc = self.settings.draw_hotkey.clone();
                if let Err(e) = self.register_draw_hotkey(&acc) {
                    self.draw_hotkey_error = Some(e);
                } else {
                    self.draw_hotkey_error = None;
                }
            } else {
                self.unregister_draw_hotkey();
                self.close_draw_overlay();
                self.draw_session.clear();
                self.draw_hotkey_error = None;
            }
        }
        if let Some(active) = &self.active_note {
            if let Some(w) = &active.workers {
                w.shot_signal.set_sensitivity(self.settings.notetaker_sensitivity);
                w.shot_signal
                    .set_battery_throttling(self.settings.battery_throttling);
            }
        }
        self.refresh_privacy_state();
        if new_retention != old_retention && new_retention != AudioRetention::Off {
            let shortened = match (old_retention.duration(), new_retention.duration()) {
                (None, Some(_)) => true,
                (Some(old_d), Some(new_d)) => new_d < old_d,
                _ => false,
            };
            if shortened {
                self.spawn_prune_audio(new_retention);
            }
        }
    }

    pub fn register_draw_hotkey(&mut self, accelerator: &str) -> Result<(), String> {
        let key = HotKey::from_str(accelerator).map_err(|e| format!("{accelerator}: {e}"))?;
        if self.hotkey.is_some_and(|k| k.id() == key.id()) {
            return Err("Draw shortcut cannot match the dictation shortcut.".into());
        }
        if self.rewrite_key.is_some_and(|(k, _, _)| k.id() == key.id()) {
            return Err("Draw shortcut conflicts with selection rewrite shortcut.".into());
        }
        let manager = self.hotkeys.as_ref().ok_or("global hotkeys unavailable")?;
        if let Some(old) = self.draw_hotkey.take() {
            let _ = manager.unregister(old);
        }
        manager.register(key).map_err(|e| format!("{accelerator}: {e}"))?;
        self.draw_hotkey = Some(key);
        Ok(())
    }

    pub fn unregister_draw_hotkey(&mut self) {
        if let (Some(manager), Some(old)) = (&self.hotkeys, self.draw_hotkey.take()) {
            let _ = manager.unregister(old);
        }
    }

    pub fn toggle_draw_from_hotkey(&mut self) {
        if !self.settings.draw_enabled || self.capturing_hotkey || self.capturing_draw_hotkey {
            return;
        }
        if self.active_note.is_some() {
            self.note = Some("Stop Notetaker before using Draw.".into());
            return;
        }
        if !screen::has_screen_permission() {
            self.note = Some(screen::CaptureError::PermissionDenied.to_string());
            self.notch_message("Allow Screen Recording");
            return;
        }
        if self.draw_active {
            self.close_draw_overlay();
        } else if self.listening() {
            self.open_draw_overlay();
        } else {
            let lang = self.settings.language.clone();
            if let Err(e) = self.can_start(lang.as_deref()) {
                self.note = Some(e);
                self.notch_message("Check Cadence setup");
                return;
            }
            self.start_dictation();
            if self.session.is_some() {
                self.open_draw_overlay();
            }
        }
    }

    pub fn open_draw_overlay(&mut self) {
        if !self.settings.draw_enabled {
            return;
        }
        if !screen::has_screen_permission() {
            self.note = Some(screen::CaptureError::PermissionDenied.to_string());
            self.notch_message("Allow Screen Recording");
            return;
        }
        let send = self.send();
        let cb: Arc<dyn Fn(draw_overlay::OverlayEvent) + Send + Sync> =
            Arc::new(move |ev| {
                let msg = match ev {
                    draw_overlay::OverlayEvent::StrokeFinished {
                        stroke,
                        screen_bounds,
                        exclude_window_id,
                    } => Msg::DrawStrokeFinished(stroke, screen_bounds, exclude_window_id),
                    draw_overlay::OverlayEvent::ColorChanged(c) => Msg::DrawColorChanged(c),
                    draw_overlay::OverlayEvent::RequestUndo => Msg::DrawUndo,
                    draw_overlay::OverlayEvent::RequestClose => Msg::DrawToggle(Some(false)),
                    draw_overlay::OverlayEvent::DockCopy(id) => Msg::DrawCopy(id),
                    draw_overlay::OverlayEvent::DockCopyAll => Msg::DrawCopyAll,
                    draw_overlay::OverlayEvent::DockRemove(id) => Msg::DrawRemove(id),
                    draw_overlay::OverlayEvent::DockDone => Msg::DrawDismiss,
                };
                send(msg);
            });
        if let Some(overlay) = &mut self.draw_overlay {
            overlay.set_state(self.draw_color, self.draw_session.len());
        } else {
            self.draw_overlay =
                draw_overlay::DrawOverlay::open(self.draw_color, self.draw_session.len(), cb);
        }
        self.draw_active = self.draw_overlay.is_some();
        if !self.draw_active {
            self.note = Some("Draw overlay unavailable on this display session.".into());
        }
    }

    pub fn close_draw_overlay(&mut self) {
        self.draw_active = false;
        if let Some(mut overlay) = self.draw_overlay.take() {
            overlay.close();
        }
    }

    fn sync_draw_overlay_state(&mut self) {
        if let Some(overlay) = &mut self.draw_overlay {
            overlay.set_state(self.draw_color, self.draw_session.len());
        }
    }

    fn sync_draw_dock(&mut self) {
        #[cfg(target_os = "macos")]
        {
            let caps: &[draw::DrawCapture] = if !self.draw_session.is_empty() {
                self.draw_session.captures()
            } else {
                &self.last_draw_captures
            };
            if caps.is_empty() {
                if let Some(mut dock) = self.draw_dock.take() {
                    dock.hide();
                }
                return;
            }
            if self.draw_dock.is_none() {
                let send = self.send();
                let cb: Arc<dyn Fn(draw_overlay::OverlayEvent) + Send + Sync> =
                    Arc::new(move |ev| {
                        let msg = match ev {
                            draw_overlay::OverlayEvent::DockCopy(id) => Msg::DrawCopy(id),
                            draw_overlay::OverlayEvent::DockCopyAll => Msg::DrawCopyAll,
                            draw_overlay::OverlayEvent::DockRemove(id) => Msg::DrawRemove(id),
                            draw_overlay::OverlayEvent::DockDone => Msg::DrawDismiss,
                            _ => return,
                        };
                        send(msg);
                    });
                self.draw_dock = draw_overlay::DrawDock::new(cb);
            }
            if let Some(dock) = &mut self.draw_dock {
                let items: Vec<draw_overlay::DockItem> =
                    caps.iter().map(draw_overlay::DockItem::from).collect();
                let copied = self
                    .draw_copied_id
                    .as_ref()
                    .filter(|(_, at)| at.elapsed() < Duration::from_secs(2))
                    .map(|(id, _)| id.as_str());
                dock.update(&items, copied);
            }
        }
    }

    pub fn refresh_audio_apps(&mut self) {
        self.audio_apps = system_audio::list_audio_apps();
    }

    pub fn should_engage_media_guard_for_notetaker(mode: system_audio::NotetakerAudioMode) -> bool {
        mode == system_audio::NotetakerAudioMode::MicOnly
    }

    pub fn ensure_diarize_model_async(&mut self) {
        if self.diarize_downloading
            || diarize::find_model_path(&paths().models, &config_dir()).is_some()
        {
            return;
        }
        self.diarize_downloading = true;
        self.note_status = Some("Downloading speaker diarizer (26.5 MB)…".into());
        let send = self.send();
        std::thread::spawn(move || {
            let res = engine::ensure_diarize_model(&config_dir(), |_, _| {})
                .map_err(|e| format!("{e:#}"));
            send(Msg::DiarizeModelReady(res));
        });
    }

    pub fn start_notetaker(&mut self) {
        let lang = self.settings.language.clone();
        if let Err(e) = self.can_start(lang.as_deref()) {
            self.note_status = Some(e);
            return;
        }
        if let Some(s) = &self.standby {
            s.set_paused(true);
        }
        self.close_draw_overlay();
        self.note_gen += 1;
        let sid = self.note_gen;
        let created_at_ms = HistoryStore::now_ms();
        let id = self
            .note_store
            .as_ref()
            .map(|s| s.lock().unwrap().next_id(created_at_ms))
            .unwrap_or_else(|| format!("note-{created_at_ms}"));
        let auto_shots =
            self.settings.notetaker_auto_screenshots && screen::has_screen_permission();
        if self.settings.notetaker_auto_screenshots && !screen::has_screen_permission() {
            self.note_status = Some(
                "Screen Recording permission not granted yet — recording audio transcript locally."
                    .into(),
            );
        } else {
            self.note_status = None;
        }

        let engine = self
            .live_engine
            .clone()
            .unwrap_or_else(|| self.settings.engine.clone());
        let note = notetaker::NoteSession {
            id: id.clone(),
            title: "Meeting note".into(),
            created_at_ms,
            ended_at_ms: None,
            duration_s: 0.0,
            engine,
            language: lang.clone(),
            auto_screenshots: auto_shots,
            segments: Vec::new(),
            screenshots: Vec::new(),
            my_thoughts: String::new(),
            summary: None,
        };
        self.persist_note(note.clone());
        let manager = self.manager.clone();
        std::thread::spawn(move || manager.warm());

        let send_arc: Arc<dyn Fn(Msg) + Send + Sync> = Arc::new(self.send());
        let capturer: Arc<dyn screen::ScreenCapturer> = Arc::new(screen::SystemCapturer);
        let workers = notetaker::start_notetaker_workers(
            sid,
            self.settings.microphone.clone(),
            lang,
            auto_shots,
            self.settings.notetaker_audio_mode,
            self.settings.notetaker_audio_apps.clone(),
            self.settings.notetaker_diarize,
            self.settings.notetaker_sensitivity,
            self.settings.battery_throttling,
            self.manager.clone(),
            capturer,
            send_arc,
        );
        self.active_note = Some(ActiveNotetaker {
            session_id: sid,
            started: Instant::now(),
            stopping: false,
            note,
            workers: Some(workers),
        });
        self.selected_note_id = Some(id);
        self.media_guard = if Self::should_engage_media_guard_for_notetaker(self.settings.notetaker_audio_mode) {
            MediaGuard::engage(self.settings.media_action, self.settings.duck_volume)
        } else {
            None
        };
        self.show_indicator(Phase::Recording);
        self.play_cue(SoundCue::Start);
        self.refresh_privacy_state();
    }

    pub fn stop_notetaker(&mut self) {
        let Some(active) = &mut self.active_note else {
            return;
        };
        if active.stopping {
            return;
        }
        active.stopping = true;
        if let Some(w) = &mut active.workers {
            w.stop();
        }
        self.stop_meter();
        self.media_guard = None;
        self.show_indicator(Phase::Transcribing);
    }

    pub fn cancel_notetaker(&mut self) {
        let Some(mut active) = self.active_note.take() else {
            return;
        };
        if let Some(mut w) = active.workers.take() {
            w.cancel();
            std::thread::spawn(move || drop(w));
        }
        if active.note.segments.is_empty() && active.note.screenshots.is_empty() {
            if let Some(store) = &self.note_store {
                let mut g = store.lock().unwrap();
                let _ = g.delete(&active.note.id);
                self.note_disk_usage = g.disk_usage();
            }
            if self.selected_note_id.as_deref() == Some(active.note.id.as_str()) {
                self.selected_note_id = None;
            }
        }
        self.stop_meter();
        self.reader = None;
        self.media_guard = None;
        self.hide_indicator();
        self.privacy_paused_notetaker = false;
        self.refresh_privacy_state();
        self.play_cue(SoundCue::Cancel);
    }

    pub fn snap_notetaker_screenshot(&mut self) {
        let Some(active) = &self.active_note else {
            return;
        };
        if !screen::has_screen_permission() {
            self.note_status = Some(screen::CaptureError::PermissionDenied.to_string());
            return;
        }
        if let Some(w) = &active.workers {
            w.shot_signal.trigger_manual();
        }
    }

    pub fn toggle_notetaker_auto_shots(&mut self) {
        let Some(active) = &mut self.active_note else {
            return;
        };
        let next = !active.note.auto_screenshots;
        if next && !screen::has_screen_permission() {
            self.note_status = Some(screen::CaptureError::PermissionDenied.to_string());
            return;
        }
        active.note.auto_screenshots = next;
        if let Some(w) = &active.workers {
            w.shot_signal.set_auto(next);
        }
    }

    fn persist_note(&self, note: notetaker::NoteSession) {
        if let Some(store) = &self.note_store {
            let dir = {
                let mut guard = store.lock().unwrap();
                let dir = guard.dir().to_path_buf();
                guard.upsert_in_memory(note.clone());
                dir
            };
            self.note_writer.enqueue(dir, note);
        }
    }

    pub fn flush_notes(&self) {
        self.note_writer.flush();
    }

    pub fn finish_notetaker_on_quit(&mut self) {
        if let Some(mut active) = self.active_note.take() {
            if let Some(mut w) = active.workers.take() {
                w.stop_and_join();
            }
            // Drain tail segment/finish messages sent by the audio worker before closing.
            self.active_note = Some(active);
            while let Ok(msg) = self.rx.try_recv() {
                if matches!(msg, Msg::NoteSegmentAdded(..) | Msg::NoteShotCaptured(..) | Msg::NoteFinished(..)) {
                    self.handle_state(msg);
                }
            }
            if let Some(mut active) = self.active_note.take() {
                if !active.note.segments.is_empty() || !active.note.screenshots.is_empty() {
                    active.note.duration_s = active.started.elapsed().as_secs_f64();
                    active.note.ended_at_ms = Some(HistoryStore::now_ms());
                    self.persist_note(active.note);
                }
            }
        }
        self.note_writer.flush();
    }

    pub fn save_note_edits(&mut self, note: notetaker::NoteSession) {
        self.persist_note(note);
    }

    pub fn remove_note_shot(&mut self, note_id: &str, shot_id: &str) {
        if let Some(active) = &mut self.active_note {
            if active.note.id == note_id {
                active.note.screenshots.retain(|s| s.id != shot_id);
            }
        }
        if let Some(store) = &self.note_store {
            let mut guard = store.lock().unwrap();
            let _ = guard.remove_shot(note_id, shot_id);
            self.note_disk_usage = guard.disk_usage();
        }
    }

    pub fn delete_note(&mut self, id: &str) {
        if self.selected_note_id.as_deref() == Some(id) {
            self.selected_note_id = None;
        }
        if let Some(store) = &self.note_store {
            let mut guard = store.lock().unwrap();
            let _ = guard.delete(id);
            self.note_disk_usage = guard.disk_usage();
        }
    }

    pub fn clear_all_notes(&mut self) {
        self.selected_note_id = None;
        self.thumb_cache.clear();
        self.thumb_order.clear();
        if let Some(store) = &self.note_store {
            let mut guard = store.lock().unwrap();
            let _ = guard.clear_all();
            self.note_disk_usage = guard.disk_usage();
        }
    }

    pub fn refresh_note_usage(&mut self) {
        self.note_disk_usage = self
            .note_store
            .as_ref()
            .map(|s| s.lock().unwrap().disk_usage())
            .unwrap_or((0, 0, 0));
    }

    pub fn summarize_note_locally(&mut self, note: &notetaker::NoteSession) {
        if let Some(m) = privacy::is_ai_blocked(&self.settings) {
            self.note_status = Some(format!(
                "Privacy mode ({}): AI/BYOK summary blocked.",
                m.app_label
            ));
            return;
        }
        if self.note_summarizing.is_some() {
            return;
        }
        let transcript = note.full_transcript();
        let source = if note.my_thoughts.trim().is_empty() {
            transcript
        } else {
            format!("{}\n\nNotes:\n{}", transcript, note.my_thoughts.trim())
        };
        if source.trim().is_empty() {
            self.note_status = Some("Record some speech or thoughts before summarizing.".into());
            return;
        }
        let truncated: String = source.chars().take(5800).collect();
        let cancel = Arc::new(AtomicBool::new(false));
        self.note_summarizing = Some(cancel.clone());
        self.note_status = Some("Summarizing locally with Apple Intelligence…".into());
        let note_id = note.id.clone();
        let send = self.send();
        std::thread::spawn(move || {
            let res = tools::local_rewrite(
                &truncated,
                "Summarize into concise key points and action items.",
                &cancel,
            )
            .map_err(|e| format!("{e:#}"));
            send(Msg::NoteSummaryDone(note_id, res));
        });
    }

    pub fn check_for_updates(&mut self) {
        if matches!(
            self.update_state,
            updater::UpdateState::Checking | updater::UpdateState::Downloading(_)
        ) {
            return;
        }
        self.update_gen += 1;
        let gen = self.update_gen;
        self.update_state = updater::UpdateState::Checking;
        let send = self.send();
        let cur = env!("CARGO_PKG_VERSION");
        std::thread::spawn(move || {
            let res = updater::check_latest_release(cur).map_err(|e| format!("{e:#}"));
            send(Msg::UpdateChecked(gen, res));
        });
    }

    pub fn install_update(&mut self) {
        let info = match &self.update_state {
            updater::UpdateState::Available(info) => info.clone(),
            _ => return,
        };
        self.update_gen += 1;
        let gen = self.update_gen;
        self.update_state = updater::UpdateState::Downloading(0.0);
        let send = self.send();
        let dest = config_dir().join("updates");
        std::thread::spawn(move || {
            let send_p = send.clone();
            let res = updater::download_verified_update(&info, &dest, |pct| {
                send_p(Msg::UpdateProgress(gen, pct));
            })
            .map_err(|e| format!("{e:#}"));
            send(Msg::UpdateDownloaded(gen, res));
        });
    }

    pub fn open_downloaded_update(&mut self) {
        if let updater::UpdateState::Downloaded(path) = &self.update_state {
            if let Err(e) = updater::open_installer(path) {
                self.update_state = updater::UpdateState::Error(format!("{e:#}"));
            }
        }
    }

    pub fn cached_thumb(
        &mut self,
        key: &str,
        load_png: impl FnOnce() -> Option<Vec<u8>>,
    ) -> Option<cpui::Bitmap> {
        if let Some(bmp) = self.thumb_cache.get(key) {
            return Some(bmp.clone());
        }
        let png = load_png()?;
        let bmp = cpui::Bitmap::from_png(&png).ok()?;
        if self.thumb_cache.len() >= 32 {
            if let Some(evict) = self.thumb_order.pop_front() {
                self.thumb_cache.remove(&evict);
            }
        }
        self.thumb_order.push_back(key.to_owned());
        self.thumb_cache.insert(key.to_owned(), bmp.clone());
        Some(bmp)
    }

    pub fn open_lightbox(&mut self, images: Vec<LightboxImage>, index: usize) {
        if images.is_empty() {
            return;
        }
        self.lightbox = Some(LightboxState {
            index: index.min(images.len() - 1),
            images,
        });
    }

    pub fn close_lightbox(&mut self) {
        self.lightbox = None;
    }

    fn ensure_notch(&mut self) {
        if self.notch.borrow().is_none() {
            let send = self.send();
            *self.notch.borrow_mut() = Notch::new_with_stop(Some(Arc::new(move || send(Msg::StopRecording))));
        }
    }

    fn show_indicator(&mut self, phase: Phase) {
        self.indicator = Some(phase.clone());
        self.ensure_notch();
        if let Some(n) = self.notch.borrow_mut().as_mut() {
            n.show(phase);
        }
    }

    fn hide_indicator(&mut self) {
        self.stop_meter();
        self.indicator = None;
        self.indicator_level = 0.0;
        if let Some(n) = self.notch.borrow_mut().as_mut() {
            n.hide();
        }
    }

    fn notch_message(&mut self, text: &str) {
        self.notch_msg_gen += 1;
        let gen = self.notch_msg_gen;
        self.show_indicator(Phase::Message(text.to_string()));
        self.deadline.schedule_hide_notch(Duration::from_millis(2500), gen);
    }

    fn should_hide_notch_message(&self, gen: u64, phase: Option<&Phase>) -> bool {
        gen == self.notch_msg_gen && matches!(phase, Some(Phase::Message(_)))
    }

    #[cfg(target_os = "macos")]
    fn start_meter(&mut self, rms_bits: Arc<std::sync::atomic::AtomicU32>) {
        self.meter_timer = mac_timer::MeterTimer::start(&self.notch, rms_bits);
    }

    #[cfg(not(target_os = "macos"))]
    fn start_meter(&mut self) {}

    fn stop_meter(&mut self) {
        #[cfg(target_os = "macos")]
        {
            self.meter_timer = None;
        }
    }

    fn play_cue(&self, cue: SoundCue) {
        if self.settings.sound_cues {
            self.audio_out.play_cue(cue, self.settings.sound_volume);
        }
    }

    pub fn refresh_clip_usage(&mut self) {
        self.clip_usage = self
            .history
            .as_ref()
            .map(|h| h.lock().unwrap().clip_disk_usage())
            .unwrap_or((0, 0));
    }

    fn spawn_prune_audio(&self, retention: AudioRetention) {
        let Some(history) = self.history.clone() else {
            return;
        };
        let send = self.send();
        std::thread::spawn(move || {
            let now_ms = HistoryStore::now_ms();
            let result = history.lock().unwrap().try_prune_expired_audio(retention, now_ms);
            match result {
                Ok(0) => {}
                Ok(_) => send(Msg::HistoryPruned),
                Err(_) => send(Msg::Note(Some("Couldn't remove some expired clips. Check permissions.".into()))),
            }
        });
    }

    pub fn toggle_replay(&mut self, id: &str) {
        if self.playing_clip_id.as_deref() == Some(id) {
            self.audio_out.stop_playback();
            self.playing_clip_id = None;
            return;
        }
        self.audio_out.stop_playback();
        self.playing_clip_id = None;
        let Some(history) = &self.history else {
            return;
        };
        let loaded = {
            let guard = history.lock().unwrap();
            let clip_file = guard
                .entries()
                .iter()
                .find(|e| e.id == id)
                .and_then(|e| e.clip_file.clone());
            clip_file.map(|cf| guard.load_clip_samples(&cf))
        };
        match loaded {
            Some(Ok(samples)) if !samples.is_empty() => {
                self.playing_clip_id = Some(id.to_string());
                let send = self.send();
                let done_id = id.to_string();
                self.audio_out.play_pcm_16k(
                    id.to_string(),
                    samples,
                    Box::new(move || send(Msg::ReplayFinished(done_id))),
                );
            }
            Some(Ok(_)) => {}
            Some(Err(e)) => {
                self.note = Some(format!("couldn't play clip: {e}"));
                self.play_cue(SoundCue::Error);
            }
            None => {}
        }
    }

    fn invalidate_retry(&mut self) {
        self.retry_gen += 1;
        self.preview = None;
        self.retranscribing_id = None;
    }

    fn set_revision(&mut self, id: &str, revision: Option<history::Revision>) {
        let Some(history) = &self.history else { return };
        let result = history.lock().unwrap().set_revision(id, revision);
        match result {
            Ok(true) => { self.invalidate_retry(); self.note = None; }
            Ok(false) => self.note = Some("Recording no longer available.".into()),
            Err(_) => self.note = Some("Could not save the revision. The original is unchanged.".into()),
        }
    }

    pub fn retranscribe_entry(&mut self, id: &str) {
        if let Err(e) = self.can_start(self.settings.language.as_deref()) {
            self.note = Some(e);
            return;
        }
        let Some(history) = self.history.clone() else { return };
        self.invalidate_retry();
        let gen = self.retry_gen;
        let id = id.to_owned();
        self.retranscribing_id = Some(id.clone());
        let manager = self.manager.clone();
        let language = self.settings.language.clone();
        let engine = self.live_engine.clone().unwrap_or_else(|| self.settings.engine.clone());
        let send = self.send();
        std::thread::spawn(move || {
            let result = (|| -> anyhow::Result<String> {
                let samples = history.lock().unwrap().load_retry_samples(&id)?;
                let v = transcribe_with_restart(&manager, &samples, language.as_deref())?;
                let text = v["text"].as_str().unwrap_or_default();
                anyhow::ensure!(!text.trim().is_empty(), "No speech detected");
                Ok(text.to_owned())
            })();
            send(Msg::Retranscribed { gen, id, engine, language, result: result.map_err(|e| e.to_string()) });
        });
    }

    pub fn delete_history_entry(&mut self, id: &str) {
        if self.retranscribing_id.as_deref() == Some(id) || self.preview.as_ref().is_some_and(|(key,_)| key == id) {
            self.invalidate_retry();
        }
        self.last = None;
        self.correction_edit = None;
        if self.playing_clip_id.as_deref() == Some(id) {
            self.audio_out.stop_playback();
            self.playing_clip_id = None;
        }
        if let Some(history) = &self.history {
            if let Err(e) = history.lock().unwrap().delete(id) {
                self.note = Some(format!("couldn't delete history entry: {e}"));
            }
        }
        self.refresh_clip_usage();
    }

    pub fn clear_history_clips(&mut self) {
        self.invalidate_retry();
        if let Some(s) = &mut self.session { s.audio = false; }
        self.audio_out.stop_playback();
        self.playing_clip_id = None;
        if let Some(history) = &self.history {
            if let Err(e) = history.lock().unwrap().clear_clips() {
                self.note = Some(format!("couldn't clear clips: {e}"));
            }
        }
        self.refresh_clip_usage();
    }

    pub fn clear_history_all(&mut self) {
        self.invalidate_retry();
        self.cancel_dictation();
        self.last = None;
        self.correction_edit = None;
        self.copied_at = None;
        self.history_copied_id = None;
        self.history_query.clear();
        self.outcome = "";
        self.audio_out.stop_playback();
        self.playing_clip_id = None;
        if let Some(history) = &self.history {
            if let Err(e) = history.lock().unwrap().clear_all() {
                self.note = Some(format!("couldn't clear history: {e}"));
            }
        }
        self.refresh_clip_usage();
    }

    pub fn add_dictionary_replacement(&mut self, spoken: &str, written: &str) {
        let from: Vec<String> = spoken
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let to = written.trim().to_string();
        if from.is_empty() || to.is_empty() {
            self.save_error = Some("enter both spoken phrase and written replacement".into());
            return;
        }
        self.save_error = None;
        self.dictionary.reload_if_changed();
        self.dictionary.add_replacement(from, to, false);
        if let Err(e) = self.dictionary.save() {
            self.dictionary.remove_replacement(self.dictionary.replacements().len() - 1);
            self.save_error = Some(format!("couldn't save dictionary: {e}"));
        }
    }

    pub fn remove_dictionary_replacement(&mut self, idx: usize) {
        self.dictionary.reload_if_changed();
        if self.dictionary.remove_replacement(idx).is_some() {
            if let Err(e) = self.dictionary.save() {
                self.save_error = Some(format!("couldn't save dictionary: {e}"));
            }
        }
    }

    pub fn add_dictionary_snippet(&mut self, trigger: &str, body: &str) {
        let trigger = trigger.trim().to_string();
        let body = body.trim().to_string();
        if trigger.is_empty() || body.is_empty() {
            self.save_error = Some("enter both snippet trigger and body".into());
            return;
        }
        self.save_error = None;
        self.dictionary.reload_if_changed();
        self.dictionary.add_snippet(trigger, body, false);
        if let Err(e) = self.dictionary.save() {
            self.save_error = Some(format!("couldn't save dictionary: {e}"));
        }
    }

    pub fn remove_dictionary_snippet(&mut self, idx: usize) {
        self.dictionary.reload_if_changed();
        if self.dictionary.remove_snippet(idx).is_some() {
            if let Err(e) = self.dictionary.save() {
                self.save_error = Some(format!("couldn't save dictionary: {e}"));
            }
        }
    }

    pub fn open_dictionary_file(&mut self) {
        if !self.dictionary.path().exists() {
            if let Err(e) = self.dictionary.save() {
                self.save_error = Some(format!("couldn't create dictionary.toml: {e}"));
                return;
            }
        }
        let path = self.dictionary.path().to_path_buf();
        #[cfg(target_os = "macos")]
        let res = std::process::Command::new("open").arg(&path).spawn();
        #[cfg(target_os = "windows")]
        let res = std::process::Command::new("cmd").args(["/C", "start", ""]).arg(&path).spawn();
        #[cfg(all(unix, not(target_os = "macos")))]
        let res = std::process::Command::new("xdg-open").arg(&path).spawn();
        if let Err(e) = res {
            self.save_error = Some(format!("couldn't open dictionary.toml: {e}"));
        }
    }

    fn record_history(
        &mut self,
        last: &Last,
        session: &Session,
        is_command: bool,
        audio_opt: Option<Vec<f32>>,
        draw_pngs: &[Vec<u8>],
    ) {
        if !self.settings.history_enabled {
            return;
        }
        let Some(history) = self.history.clone() else {
            return;
        };
        let retention = self.settings.audio_retention;
        let max_entries = self.settings.history_max_entries;
        let created_at_ms = HistoryStore::now_ms();
        let entry_id;
        let generation;
        {
            let mut store = history.lock().unwrap();
            entry_id = store.next_entry_id(created_at_ms);
            let entry = HistoryEntry {
                id: entry_id.clone(),
                created_at_ms,
                raw_text: last.raw_text.clone(),
                text: last.text.clone(),
                engine: session.engine.clone(),
                language: session.language.clone(),
                audio_s: last.audio_s,
                engine_ms: last.engine_ms,
                stop_to_text_ms: last.stop_to_text_ms,
                source: session.source,
                is_command,
                paste_failed: self.outcome == "ready to copy",
                delivery: Some(self.outcome.into()),
                captured_samples: Some((last.audio_s * capture::SR as f64).round() as usize),
                ..Default::default()
            };
            if store.append(entry, None, retention, max_entries).is_err() {
                self.note = Some("Text ready, history not saved. Check free space and permissions.".into());
                return;
            }
            if !draw_pngs.is_empty() {
                let _ = store.save_attachments(&entry_id, draw_pngs);
            }
            generation = store.clip_generation();
        }
        if let Some(pcm) = audio_opt.filter(|pcm| !pcm.is_empty() && retention != AudioRetention::Off && max_entries > 0) {
            let send = self.send();
            std::thread::spawn(move || {
                let saved = history.lock().unwrap().save_clip(&entry_id, generation, &pcm);
                send(Msg::ClipSaved(saved.map_err(|_| "Text saved, audio unavailable. Check free space.".into())));
            });
        }
        self.refresh_clip_usage();
    }

    fn handle(&mut self, msg: Msg, app: &mut AppControl<'_>) {
        match msg {
            Msg::Menu(id) if id == "quit" => {
                self.tools.cancel();
                if let Some(cancel) = self.note_summarizing.take() {
                    cancel.store(true, Ordering::Release);
                }
                self.esc_enabled.store(false, Ordering::Relaxed);
                self.media_guard = None;
                self.audio_out.stop_playback();
                self.close_draw_overlay();
                #[cfg(target_os = "macos")]
                {
                    self.draw_dock = None;
                }
                self.draw_session.clear();
                draw::discard_captures(&mut self.last_draw_captures);
                self.finish_notetaker_on_quit();
                self.cancel_dictation();
                self.stop_standby();
                if let Some(stop) = self.calibration_stop.take() { stop.store(true, Ordering::Release); }
                self.ipc_server = None;
                self.ipc_active = false;
                #[cfg(unix)]
                {
                    self.signal_watcher = None;
                    self.pid_file = None;
                }
                self.modkey = None;
                self.stop_meter();
                self.deadline.flush_and_stop();
                app.quit();
            }
            Msg::Menu(_) => {
                self.focus_main_window(app);
            }
            Msg::Ipc(IpcMethod::Focus, reply) => {
                self.focus_main_window(app);
                let _ = reply.send(Ok(json!({ "ok": true })));
            }
            Msg::Ipc(method, reply) => self.handle_ipc(method, reply),
            Msg::GlobalKey(id, pressed) if self.rewrite_key.is_some_and(|(key,_,_)| key.id() == id) => {
                if pressed { self.rewrite_shortcut(app); }
            }
            other => self.handle_state(other),
        }
    }

    fn focus_main_window(&mut self, app: &mut AppControl<'_>) {
        self.microphones = capture::devices();
        app.open_window(Window::MAIN, window_options());
        app.focus_window(Window::MAIN);
        #[cfg(target_os = "macos")]
        bring_to_front();
    }

    fn handle_ipc(&mut self, method: IpcMethod, reply: IpcResponder) {
        if reply.is_closed() { return; }
        if let Err(message) = self.settings.authorize(&method, self.session.as_ref().map(|s| s.source)) {
            let _ = reply.send(Err((-32003, message.into())));
            return;
        }
        let resp = match method {
            IpcMethod::Focus => Ok(json!({ "ok": true })),
            IpcMethod::Toggle if self.listening() => {
                self.stop_dictation();
                Ok(json!({"ok":true, "listening":self.listening(), "transcribing":self.transcribing()}))
            }
            IpcMethod::Toggle | IpcMethod::Start => {
                let language = self.settings.language.clone();
                match self.can_start(language.as_deref()) {
                    Err(e) => Err((-32000, e)),
                    Ok(()) => {
                        self.begin(UtteranceSource::Cli, language, Output::Insert(insert::capture_target()));
                        Ok(json!({"ok":true, "state":"opening"}))
                    }
                }
            }
            IpcMethod::Stop => {
                if self.listening() {
                    self.stop_dictation();
                }
                Ok(json!({ "ok": true, "listening": self.listening(), "transcribing": self.transcribing() }))
            }
            IpcMethod::Cancel => {
                let active = self.session.is_some();
                self.cancel_dictation();
                Ok(json!({ "ok": true, "cancelled": active }))
            }
            IpcMethod::Status => {
                let language_missing = self.speech.check(self.settings.language.as_deref()).is_err();
                let state = if self.listening() {
                    "listening"
                } else if self.transcribing() {
                    "transcribing"
                } else if self.calibration != CalibrationState::Idle {
                    "calibrating"
                } else {
                    match &self.engine {
                        EngineState::Ready(_) if language_missing => "setup",
                        EngineState::Ready(_) => "idle",
                        EngineState::Starting => "starting",
                        EngineState::Failed(_) => "error",
                    }
                };
                let engine_state = match &self.engine {
                    EngineState::Ready(_) if language_missing => "language_required",
                    EngineState::Ready(_) => "ready",
                    EngineState::Starting => "starting",
                    EngineState::Failed(_) => "failed",
                };
                let history_count = self
                    .history
                    .as_ref()
                    .map(|h| h.lock().unwrap().entries().len())
                    .unwrap_or(0);
                Ok(json!({
                    "state": state,
                    "engine": self.live_engine.as_deref().unwrap_or(&self.settings.engine),
                    "engine_state": engine_state,
                    "language": self.settings.language,
                    "language_mode": if self.settings.language.is_some() { "explicit" }
                        else if self.settings.engine == "apple-speech" { "system" } else { "auto" },
                    "hotkey": self.settings.hotkey,
                    "mode": self.settings.mode,
                    "wake_word": self.settings.wake_word,
                    "listening": self.listening(),
                    "transcribing": self.transcribing(),
                    "ipc_enabled": self.settings.ipc_enabled,
                    "allow_agent_mic_trigger": self.settings.allow_agent_mic_trigger,
                    "history_count": history_count,
                    "dictionary_rules": self.dictionary.replacements().len(),
                    "dictionary_snippets": self.dictionary.snippets().len(),
                    "workspace_vocab_rules": self.dictionary.workspace_overlay().len(),
                    "delivery": self.outcome,
                }))
            }
            IpcMethod::Last => {
                if let Some(entry) = self
                    .history
                    .as_ref()
                    .and_then(|h| h.lock().unwrap().entries().first().cloned())
                {
                    Ok(export_entry(entry, self.settings.allow_notes_read))
                } else {
                    Ok(json!(null))
                }
            }
            IpcMethod::History { query, limit } => {
                let allow_notes_read = self.settings.allow_notes_read;
                let entries: Vec<serde_json::Value> = self
                    .history
                    .as_ref()
                    .map(|h| {
                        h.lock()
                            .unwrap()
                            .search(query.as_deref().unwrap_or(""), limit)
                            .into_iter()
                            .cloned()
                            .map(|entry| export_entry(entry, allow_notes_read))
                            .collect()
                    })
                    .unwrap_or_default();
                let total = self
                    .history
                    .as_ref()
                    .map(|h| h.lock().unwrap().entries().len())
                    .unwrap_or(0);
                Ok(json!({ "entries": entries, "total": total }))
            }
            IpcMethod::Dictate { no_paste, language, timeout_s, source } => {
                let language = language.or_else(|| self.settings.language.clone());
                if let Err(e) = self.can_start(language.as_deref()) {
                    let _ = reply.send(Err((-32000, e)));
                    return;
                }
                let source = if source == "mcp" { UtteranceSource::Mcp } else { UtteranceSource::Cli };
                let output = if no_paste { Output::ReturnOnly } else { Output::Insert(insert::capture_target()) };
                self.begin(source, language, output);
                let active = self.session.as_mut().unwrap();
                active.reply = Some(reply);
                let timeout = Duration::from_secs(timeout_s.clamp(1, 300));
                active.expires = Some(Instant::now() + timeout + ipc::finalization_timeout());
                self.deadline.schedule_dictate_timeout(Duration::from_millis(200), active.id);
                return;
            }
            IpcMethod::SetLanguage(lang) => {
                if let Err(reason) = self.speech.check(lang.as_deref()) {
                    Err((-32602, reason))
                } else {
                    let mut next = self.settings.clone();
                    next.language = lang;
                    self.apply(next);
                    if self.save_error.is_some() {
                        Err((-32000, "Language change rejected. Check Cadence settings.".into()))
                    } else {
                        Ok(json!({ "language": self.settings.language }))
                    }
                }
            }
            IpcMethod::SetEngine(engine) => {
                if !self.engines.is_empty() && !self.engines.iter().any(|e| e == &engine) {
                    Err((-32602, format!("unknown engine `{engine}`")))
                } else {
                    let mut next = self.settings.clone();
                    if next.engine != engine { next.language = None; }
                    next.engine = engine;
                    self.apply(next);
                    if self.save_error.is_some() {
                        Err((-32000, "Engine change rejected. Check Cadence settings.".into()))
                    } else {
                        Ok(json!({ "engine": self.settings.engine, "starting": self.switching }))
                    }
                }
            }
            IpcMethod::ReloadDictionary => {
                let reloaded = self.dictionary.reload_if_changed();
                Ok(json!({
                    "reloaded": reloaded,
                    "replacements": self.dictionary.replacements().len(),
                    "snippets": self.dictionary.snippets().len(),
                }))
            }
            IpcMethod::AddDictionaryTerm { from, to, case_sensitive } => {
                self.dictionary.reload_if_changed();
                self.dictionary.add_replacement(from, to, case_sensitive);
                match self.dictionary.save() {
                    Ok(()) => Ok(json!({
                        "ok": true,
                        "replacements": self.dictionary.replacements().len(),
                    })),
                    Err(e) => Err((-32000, format!("failed to save dictionary: {e}"))),
                }
            }
            IpcMethod::SetWorkspaceVocab { workspace, rules } => {
                let mapped: Vec<ReplacementRule> = rules
                    .into_iter()
                    .map(|(from, to)| ReplacementRule { from, to, case_sensitive: false })
                    .collect();
                let count = mapped.len();
                self.dictionary.set_workspace_overlay(mapped);
                self.workspace_vocab_name = if count == 0 { None } else { Some(workspace.clone()) };
                self.auto_repo_overlay_active = false;
                Ok(json!({ "ok": true, "workspace": workspace, "rules": count }))
            }
            IpcMethod::ListSnippets => {
                self.dictionary.reload_if_changed();
                Ok(json!({ "snippets": self.dictionary.snippets() }))
            }
            IpcMethod::AddSnippet { trigger, body, prefix_required } => {
                self.dictionary.reload_if_changed();
                self.dictionary.add_snippet(trigger, body, prefix_required);
                match self.dictionary.save() {
                    Ok(()) => Ok(json!({
                        "ok": true,
                        "snippets": self.dictionary.snippets().len(),
                    })),
                    Err(e) => Err((-32000, format!("failed to save dictionary: {e}"))),
                }
            }
            IpcMethod::GetDictionary => {
                self.dictionary.reload_if_changed();
                Ok(json!({
                    "replacements": self.dictionary.replacements(),
                    "snippets": self.dictionary.snippets(),
                    "workspace_overlay": self.dictionary.workspace_overlay(),
                }))
            }
            IpcMethod::NotesList { query, limit } => {
                let notes: Vec<serde_json::Value> = self
                    .note_store
                    .as_ref()
                    .map(|s| {
                        s.lock()
                            .unwrap()
                            .list(query.as_deref().unwrap_or(""), limit)
                            .into_iter()
                            .map(|n| {
                                json!({
                                    "id": n.id,
                                    "title": n.title,
                                    "created_at_ms": n.created_at_ms,
                                    "duration_s": n.duration_s,
                                    "segment_count": n.segments.len(),
                                    "screenshot_count": n.screenshots.len(),
                                    "has_summary": n.summary.as_ref().is_some_and(|s| !s.is_empty()),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let total = self
                    .note_store
                    .as_ref()
                    .map(|s| s.lock().unwrap().notes().len())
                    .unwrap_or(0);
                Ok(json!({ "notes": notes, "total": total }))
            }
            IpcMethod::NoteGet { id } => {
                if let Some(store) = &self.note_store {
                    let guard = store.lock().unwrap();
                    if let Some(note) = guard.get(&id) {
                        let shots: Vec<serde_json::Value> = note
                            .screenshots
                            .iter()
                            .map(|sh| {
                                let abs = guard.shot_path(&note.id, &sh.file).ok().map(|p| p.display().to_string());
                                json!({
                                    "id": sh.id,
                                    "offset_s": sh.offset_s,
                                    "trigger": sh.trigger,
                                    "width": sh.width,
                                    "height": sh.height,
                                    "path": abs,
                                })
                            })
                            .collect();
                        Ok(json!({
                            "id": note.id,
                            "title": note.title,
                            "created_at_ms": note.created_at_ms,
                            "duration_s": note.duration_s,
                            "engine": note.engine,
                            "language": note.language,
                            "segments": note.segments,
                            "my_thoughts": note.my_thoughts,
                            "summary": note.summary,
                            "screenshots": shots,
                        }))
                    } else {
                        Err((-32004, "note not found".into()))
                    }
                } else {
                    Err((-32000, "notes store unavailable".into()))
                }
            }
            IpcMethod::LastDraw => {
                let items: Vec<serde_json::Value> = self
                    .last_draw_captures
                    .iter()
                    .map(|c| {
                        json!({
                            "id": c.id,
                            "width": c.width,
                            "height": c.height,
                            "path": c.temp_path.as_ref().map(|p| p.display().to_string()),
                        })
                    })
                    .collect();
                Ok(json!({ "captures": items }))
            }
        };
        let _ = reply.send(resp);
    }

    fn handle_state(&mut self, msg: Msg) {
        match msg {
            Msg::FileProgress(job, seconds) => {
                if self.tools.active.as_ref().is_some_and(|j| Arc::ptr_eq(j, &job)) {
                    self.tools.status = format!("Processed {seconds:.1} seconds");
                }
            }
            Msg::ToolDone(job, result) => self.tools.update(job, result),
            Msg::Menu(_) | Msg::Ipc(_, _) => {}
            Msg::RewriteExpired(start) => {
                if self.rewrite_key.is_some_and(|(_, active, _)| active == start) {
                    self.disarm_rewrite();
                    self.tools.status = "Shortcut expired. No changes made.".into();
                }
            }
            Msg::GlobalKey(id, pressed) => {
                if self.hotkey.is_some_and(|key| key.id() == id) {
                    self.on_hotkey(pressed);
                } else if pressed && self.draw_hotkey.is_some_and(|key| key.id() == id) {
                    self.toggle_draw_from_hotkey();
                }
            }
            Msg::Hotkey(pressed) => self.on_hotkey(pressed),
            Msg::StopRecording => {
                if self.active_note.is_some() {
                    self.stop_notetaker();
                } else {
                    self.stop_dictation();
                }
            }
            Msg::CancelRecording => {
                if self.draw_active {
                    self.close_draw_overlay();
                } else if self.session.is_some() {
                    self.cancel_dictation();
                }
            }
            #[cfg(unix)]
            Msg::Signal(action) => {
                let method = match action { SignalAction::Toggle => IpcMethod::Toggle, SignalAction::Cancel => IpcMethod::Cancel };
                if self.settings.authorize(&method, self.session.as_ref().map(|s| s.source)).is_ok() {
                    if matches!(method, IpcMethod::Cancel) { self.cancel_dictation(); }
                    else if self.listening() { self.stop_dictation(); }
                    else if self.can_start(self.settings.language.as_deref()).is_ok() {
                        self.begin(UtteranceSource::Cli, self.settings.language.clone(), Output::Insert(insert::capture_target()));
                    }
                }
            }
            Msg::DictateTimeout(gen) => {
                // Wake the event loop even when the window is hidden and the host is blocked.
                if let Some(s) = self.session.as_ref().filter(|s| s.id == gen) {
                    let Some(end) = s.expires else { return };
                    let remaining = end.saturating_duration_since(Instant::now());
                    let recording = matches!(s.stage, Stage::Opening | Stage::Recording);
                    let due = if recording { remaining.saturating_sub(ipc::finalization_timeout()) } else { remaining };
                    if remaining.is_zero() || s.reply.as_ref().is_some_and(IpcResponder::is_closed) {
                        self.cancel_dictation();
                    } else if due.is_zero() {
                        self.stop_dictation();
                    } else {
                        self.deadline.schedule_dictate_timeout(due.min(Duration::from_millis(200)), gen);
                    }
                }
            }
            Msg::PruneAudio => {
                self.spawn_prune_audio(self.settings.retention_for_pruning());
                self.deadline.schedule_daily_prune();
            }
            Msg::PrivacyPoll => self.refresh_privacy_state(),
            Msg::ClipSaved(result) => {
                if let Err(e) = result { self.note = Some(e); }
                self.refresh_clip_usage();
            }
            Msg::HistoryPruned => self.refresh_clip_usage(),
            Msg::ReplayFinished(id) => {
                if self.playing_clip_id.as_deref() == Some(id.as_str()) {
                    self.playing_clip_id = None;
                }
            }
            Msg::Retranscribed { gen, id, engine, language, result } => {
                if gen != self.retry_gen || self.retranscribing_id.as_deref() != Some(&id) { return; }
                self.retranscribing_id = None;
                match result {
                    Ok(raw_text) => {
                        let text = if self.settings.dictionary {
                            self.dictionary.reload_if_changed();
                            self.dictionary.replace_words(&raw_text).text
                        } else { raw_text.clone() };
                        self.preview = Some((id, history::Revision { raw_text, text, engine, language }));
                    }
                    Err(e) => self.note = Some(format!("Could not retry: {e}. Original preserved.")),
                }
            }
            Msg::DevicesChanged => {
                self.microphones = capture::devices();
                if self.session.as_ref().is_some_and(|s| s.source == UtteranceSource::WakeWord) {
                    self.cancel_dictation();
                    self.note = Some("Input changed during voice activation. Please retry.".into());
                }
            }
            Msg::Note(note) => self.note = note,
            // a download for an engine the user has since switched away from keeps going but stays quiet
            Msg::Download { id, progress, text } => {
                if id == self.settings.engine {
                    self.note = Some(text);
                    if progress.is_some() {
                        self.startup_progress = progress;
                    }
                }
            }
            Msg::StandbyStarted { gen, initial_mic, result } => {
                if gen != self.standby_gen || !self.settings.wake_word {
                    if let Ok(h) = result {
                        std::thread::spawn(move || drop(h));
                    }
                    return;
                }
                self.standby_starting = false;
                if !matches!(self.engine, EngineState::Starting) {
                    self.note = self.hotkey_error.clone();
                }
                match result {
                    Ok(h) => {
                        h.engine_ready.store(matches!(self.engine, EngineState::Ready(_)), Ordering::Relaxed);
                        h.set_paused(self.listening() || self.transcribing() || self.calibration != CalibrationState::Idle);
                        if self.settings.microphone != initial_mic {
                            h.bus.set_device(self.settings.microphone.as_deref());
                        }
                        *h.language.lock().unwrap() = self.settings.language.clone();
                        self.standby = Some(h);
                        self.refresh_privacy_state();
                    }
                    Err(e) => {
                        self.note = Some(format!("wake word unavailable: {e}"));
                        let mut next = self.settings.clone();
                        next.wake_word = false;
                        self.apply(next);
                    }
                }
            }
            Msg::CalibrationProgress(gen, state) => {
                if gen == self.calibration_gen && self.calibration != CalibrationState::Idle {
                    self.calibration = state;
                }
            }
            Msg::CalibrationDone(gen, res) => {
                if gen != self.calibration_gen {
                    return;
                }
                self.calibration_stop = None;
                let was_active = self.calibration != CalibrationState::Idle;
                self.calibration = CalibrationState::Idle;
                if !was_active { return; }
                match res.and_then(|profile| profile.save(&self.profile_path).map_err(|e| e.to_string())) {
                    Ok(_) => {
                        self.note = self.hotkey_error.clone();
                        self.wake_calibrated = true;
                        if was_active && self.settings.wake_word {
                            self.start_standby();
                        } else {
                            self.note = Some("Profile saved. Enable wake word to start listening.".into());
                        }
                    }
                    Err(e) => {
                        if was_active && !e.contains("cancelled") {
                            self.note = Some(format!("calibration failed: {e}"));
                        }
                        if self.settings.wake_word {
                            self.start_standby();
                        }
                    }
                }
            }
            Msg::WakeTriggered(gen, reply) => self.admit_wake(gen, reply),
            Msg::Opened(id, reader, device) => {
                if self.owns(id) {
                    self.actual_mic = Some(device);
                    self.reader = Some(reader);
                    self.opened(id);
                }
            }
            Msg::CaptureClosed(id) => self.capture_closed(id),
            Msg::Words(id, words) => {
                if self.owns(id) && !words.is_empty() {
                    self.new_words = unchanged(&self.words, &words);
                    self.words = words;
                }
            }
            Msg::Capabilities(gen, speech) => {
                if gen == self.starts.load(Ordering::SeqCst) { self.speech = speech; }
            }
            Msg::AssetsInstalled(gen, result) => {
                if gen != self.starts.load(Ordering::SeqCst) { return; }
                self.switching = false;
                match result {
                    Ok(()) => self.start_engine(),
                    Err(e) => self.note = Some(e),
                }
            }
            Msg::Engine { gen, id, swap_from, result } => {
                let latest = self.starts.load(Ordering::SeqCst);
                if gen != latest {
                    // An older swap finished while a newer engine is still starting: reflect the live host.
                    if let Ok(ready_id) = result {
                        let live = self.manager.engine_id().unwrap_or(ready_id);
                        self.live_engine = Some(live.clone());
                        self.engine = EngineState::Ready(live);
                        if let Some(s) = &self.standby {
                            s.engine_ready.store(true, Ordering::Relaxed);
                        }
                    }
                    return;
                }
                self.switching = false;
                if id == self.settings.engine {
                    self.startup_progress = None;
                    self.note = self.hotkey_error.clone();
                    match result {
                        Ok(ready_id) => {
                            let live = self.manager.engine_id().unwrap_or(ready_id);
                            self.live_engine = Some(live.clone());
                            self.engine = EngineState::Ready(live);
                            if let Some(s) = &self.standby {
                                s.engine_ready.store(true, Ordering::Relaxed);
                            }
                        }
                        Err(e) => {
                            let live = self.manager.engine_id()
                                .or_else(|| if swap_from.is_some() { self.live_engine.clone() } else { None })
                                .or(swap_from.clone().filter(|_| self.live_engine.is_some()));
                            if let Some(prev) = live.filter(|_| swap_from.is_some()) {
                                // Hot-swap failed: keep the live running engine and revert setting to match it.
                                self.save_error = Some(format!("couldn't switch engine: {e}"));
                                self.settings.engine = prev.clone();
                                let _ = self.settings.save(&self.settings_path);
                                self.live_engine = Some(prev.clone());
                                self.engine = EngineState::Ready(prev);
                                if let Some(s) = &self.standby {
                                    s.engine_ready.store(true, Ordering::Relaxed);
                                }
                            } else {
                                self.live_engine = None;
                                self.speech = Speech::default();
                                if let Some(s) = &self.standby { s.engine_ready.store(false, Ordering::Relaxed); }
                                self.engine = EngineState::Failed(e);
                            }
                        }
                    }
                }
            }
            Msg::Transcribed(id, result) => self.complete(id, result),
            Msg::HideNotchMessage(gen) => {
                if self.should_hide_notch_message(gen, self.indicator.as_ref()) {
                    self.hide_indicator();
                }
            }
            Msg::DrawToggle(force) => {
                let target = force.unwrap_or(!self.draw_active);
                if target {
                    self.open_draw_overlay();
                } else {
                    self.close_draw_overlay();
                }
            }
            Msg::DrawStrokeFinished(stroke, bounds, wid) => {
                if !self.settings.draw_enabled {
                    return;
                }
                let capturer = screen::SystemCapturer;
                match self.draw_session.commit_stroke(stroke, bounds, wid, &capturer) {
                    Ok(Some(_)) => {
                        self.sync_draw_overlay_state();
                        self.sync_draw_dock();
                    }
                    Ok(None) => {}
                    Err(screen::CaptureError::PermissionDenied) => {
                        self.close_draw_overlay();
                        self.note = Some(screen::CaptureError::PermissionDenied.to_string());
                        self.notch_message("Allow Screen Recording");
                    }
                    Err(e) => {
                        self.note = Some(e.to_string());
                    }
                }
            }
            Msg::DrawColorChanged(color) => {
                self.draw_color = color;
                self.sync_draw_overlay_state();
            }
            Msg::DrawUndo => {
                if self.draw_session.undo_last() {
                    self.sync_draw_overlay_state();
                    self.sync_draw_dock();
                }
            }
            Msg::DrawRemove(id) => {
                if self.draw_session.remove(&id) {
                    self.sync_draw_overlay_state();
                    self.sync_draw_dock();
                } else if let Some(pos) = self.last_draw_captures.iter().position(|c| c.id == id) {
                    let removed = self.last_draw_captures.remove(pos);
                    if let Some(p) = removed.temp_path {
                        let _ = std::fs::remove_file(p);
                    }
                    self.sync_draw_dock();
                }
            }
            Msg::DrawCopy(id) => {
                let cap = self
                    .draw_session
                    .captures()
                    .iter()
                    .chain(self.last_draw_captures.iter())
                    .find(|c| c.id == id)
                    .cloned();
                if let Some(c) = cap {
                    match draw::copy_capture_to_clipboard(&c) {
                        Ok(()) => {
                            self.draw_copied_id = Some((id, Instant::now()));
                            self.sync_draw_dock();
                        }
                        Err(e) => self.note = Some(format!("couldn't copy screenshot: {e}")),
                    }
                }
            }
            Msg::DrawCopyAll => {
                let caps: Vec<_> = if !self.draw_session.is_empty() {
                    self.draw_session.captures().to_vec()
                } else {
                    self.last_draw_captures.clone()
                };
                if let Err(e) = draw::copy_all_captures_to_clipboard(&caps) {
                    self.note = Some(format!("couldn't copy screenshots: {e}"));
                } else if let Some(first) = caps.first() {
                    self.draw_copied_id = Some((first.id.clone(), Instant::now()));
                    self.sync_draw_dock();
                }
            }
            Msg::DrawDismiss => {
                self.close_draw_overlay();
                draw::discard_captures(&mut self.last_draw_captures);
                self.draw_copied_id = None;
                self.sync_draw_dock();
            }
            Msg::NoteOpened(sid, reader, device) => {
                if self.active_note.as_ref().is_some_and(|n| n.session_id == sid) {
                    self.actual_mic = Some(device);
                    self.reader = Some(reader);
                    #[cfg(target_os = "macos")]
                    if let Some(bits) = self.reader.as_ref().map(|r| r.rms_bits()) {
                        self.start_meter(bits);
                    }
                }
            }
            Msg::NoteSystemOpened(sid, rms_bits, source) => {
                if self.active_note.as_ref().is_some_and(|n| n.session_id == sid) {
                    self.actual_mic = Some(source);
                    self.reader = None;
                    #[cfg(target_os = "macos")]
                    self.start_meter(rms_bits);
                    #[cfg(not(target_os = "macos"))]
                    let _ = rms_bits;
                }
            }
            Msg::NoteSystemAudioStatus(sid, status) => {
                if self.active_note.as_ref().is_some_and(|a| a.session_id == sid) {
                    self.note_status = Some(status);
                }
            }
            Msg::NoteSegmentAdded(sid, mut seg) => {
                let Some(active) = &mut self.active_note else {
                    return;
                };
                if active.session_id != sid {
                    return;
                }
                if self.settings.dictionary {
                    self.dictionary.reload_if_changed();
                    seg.text = self.dictionary.replace_words(&seg.text).text;
                }
                active.note.segments.push(seg);
                active.note.segments.sort_by(|a, b| a.offset_s.total_cmp(&b.offset_s));
                let snapshot = active.note.clone();
                self.persist_note(snapshot);
            }
            Msg::NoteSpeakersRelabeled(sid, updates) => {
                if let Some(active) = &mut self.active_note {
                    if active.session_id == sid {
                        for (id, spk) in updates {
                            if let Some(seg) = active.note.segments.iter_mut().find(|s| s.id == id) {
                                seg.speaker = Some(spk);
                            }
                        }
                        let snapshot = active.note.clone();
                        self.persist_note(snapshot);
                    }
                }
            }
            Msg::DiarizeModelReady(res) => {
                self.diarize_downloading = false;
                match res {
                    Ok(_) => self.note_status = Some("Speaker diarizer ready (local ONNX).".into()),
                    Err(e) => self.note_status = Some(format!("Speaker diarizer download failed: {e}")),
                }
            }
            Msg::NoteShotCaptured(sid, shot, png) => {
                let Some(active) = &mut self.active_note else {
                    return;
                };
                if active.session_id != sid {
                    return;
                }
                let note_id = active.note.id.clone();
                let saved_rel = self.note_store.as_ref().and_then(|s| {
                    s.lock().unwrap().save_shot_png(&note_id, &shot.id, &png).ok()
                });
                if let Some(rel) = saved_rel {
                    let mut saved_shot = shot;
                    saved_shot.file = rel;
                    active.note.screenshots.push(saved_shot);
                    let snapshot = active.note.clone();
                    self.persist_note(snapshot);
                    if let Some(store) = &self.note_store {
                        self.note_disk_usage = store.lock().unwrap().disk_usage();
                    }
                }
            }
            Msg::NoteShotError(sid, err) => {
                if let Some(active) = &mut self.active_note {
                    if active.session_id == sid {
                        active.note.auto_screenshots = false;
                        self.note_status = Some(err);
                    }
                }
            }
            Msg::NoteFinished(sid, result) => {
                let Some(mut active) = self.active_note.take() else {
                    return;
                };
                if active.session_id != sid {
                    self.active_note = Some(active);
                    return;
                }
                active.workers = None;
                self.stop_meter();
                self.reader = None;
                self.media_guard = None;
                self.hide_indicator();
                self.privacy_paused_notetaker = false;
                self.refresh_privacy_state();
                match result {
                    Ok(duration_s) => {
                        active.note.duration_s = duration_s;
                        active.note.ended_at_ms = Some(HistoryStore::now_ms());
                        let note_id = active.note.id.clone();
                        self.persist_note(active.note);
                        if let Some(store) = &self.note_store {
                            self.note_disk_usage = store.lock().unwrap().disk_usage();
                        }
                        self.selected_note_id = Some(note_id);
                        self.note_status = Some("Note saved locally.".into());
                        self.play_cue(SoundCue::Stop);
                    }
                    Err(e) => {
                        if !active.note.segments.is_empty() || !active.note.screenshots.is_empty() {
                            active.note.duration_s = active.started.elapsed().as_secs_f64();
                            active.note.ended_at_ms = Some(HistoryStore::now_ms());
                            let note_id = active.note.id.clone();
                            self.persist_note(active.note);
                            if let Some(store) = &self.note_store {
                                self.note_disk_usage = store.lock().unwrap().disk_usage();
                            }
                            self.selected_note_id = Some(note_id);
                        }
                        self.note_status = Some(format!("Notetaker stopped: {e}"));
                        self.notch_message("Notetaker stopped");
                    }
                }
            }
            Msg::NoteSummaryDone(note_id, res) => {
                self.note_summarizing = None;
                match res {
                    Ok(summary) => {
                        let updated = self.note_store.as_ref().and_then(|store| {
                            let mut n = store.lock().unwrap().get(&note_id).cloned()?;
                            n.summary = Some(summary);
                            Some(n)
                        });
                        if let Some(n) = updated {
                            self.persist_note(n);
                        }
                        self.note_status = Some("Local summary ready.".into());
                    }
                    Err(e) => {
                        self.note_status = Some(e);
                    }
                }
            }
            Msg::UpdateChecked(gen, res) => {
                if gen != self.update_gen {
                    return;
                }
                self.update_state = match res {
                    Ok(updater::UpdateCheck::UpToDate { latest, .. }) => {
                        updater::UpdateState::UpToDate(latest)
                    }
                    Ok(updater::UpdateCheck::Available(info)) => {
                        updater::UpdateState::Available(info)
                    }
                    Err(e) => updater::UpdateState::Error(e),
                };
            }
            Msg::UpdateProgress(gen, pct) => {
                if gen == self.update_gen
                    && matches!(self.update_state, updater::UpdateState::Downloading(_))
                {
                    self.update_state = updater::UpdateState::Downloading(pct);
                }
            }
            Msg::UpdateDownloaded(gen, res) => {
                if gen != self.update_gen {
                    return;
                }
                self.update_state = match res {
                    Ok(path) => {
                        let _ = updater::open_installer(&path);
                        updater::UpdateState::Downloaded(path)
                    }
                    Err(e) => updater::UpdateState::Error(e),
                };
            }
        }
    }

    fn sync_tray_and_pill(&mut self, app: &mut AppControl<'_>) {
        let tip = self.tray_tip();
        let title = if self.listening() { "●" } else { "" };
        if self.last_tray != Some((tip, title)) {
            if let Some(tray) = &self.tray {
                let _ = tray.set_tooltip(Some(tip));
                #[cfg(target_os = "macos")]
                tray.set_title(Some(title));
            }
            self.last_tray = Some((tip, title));
        }
        #[cfg(not(target_os = "macos"))]
        {
            let pill_window = pill_window();
            let pill_open = app.windows().contains(&pill_window);
            match (&self.indicator, pill_open) {
                (Some(_), false) => app.open_window(pill_window, pill_options()),
                (None, true) => app.close_window(pill_window),
                _ => {}
            }
        }
        #[cfg(target_os = "macos")]
        let _ = app;
    }

    fn tray_tip(&self) -> &'static str {
        match (&self.engine, self.listening(), self.transcribing()) {
            (_, true, _) => "Cadence: listening",
            (_, _, true) => "Cadence: transcribing",
            (EngineState::Ready(_), ..) => "Cadence: ready",
            (EngineState::Starting, ..) => "Cadence: starting",
            (EngineState::Failed(_), ..) => "Cadence: engine stopped",
        }
    }
}

fn export_entry(mut entry: HistoryEntry, allow_notes_read: bool) -> serde_json::Value {
    entry.text = entry.effective_text().to_owned();
    entry.raw_text = entry.effective_raw_text().to_owned();
    entry.engine = entry.effective_engine().to_owned();
    entry.language = entry.effective_language().map(str::to_owned);
    entry.revision = None;
    if !allow_notes_read {
        entry.attachments.clear();
    }
    serde_json::to_value(entry).unwrap_or(json!(null))
}

impl Default for Cadence {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn transcribe_with_restart(manager: &EngineManager, audio: &[f32], language: Option<&str>) -> anyhow::Result<serde_json::Value> {
    // Silence after a cut is not a new utterance. Keep quiet nonzero words intact.
    if audio.iter().all(|v| *v == 0.0) {
        return Ok(json!({"text":"", "latency_s":0.0}));
    }
    match manager.transcribe(audio, language) {
        Ok(v) => Ok(v),
        Err(EngineError::Died(_)) => {
            manager.restart()?;
            Ok(manager.transcribe(audio, language)?)
        }
        Err(e) => Err(e.into()),
    }
}

/// How much of `new` starts with the same whole words as `old`.
fn unchanged(old: &str, new: &str) -> usize {
    old.split_inclusive(' ').zip(new.split_inclusive(' '))
        .take_while(|(a, b)| a.trim_end() == b.trim_end())
        .map(|(_, b)| b.len())
        .sum()
}

/// Writes down the unfinished sentence now and then, so the window can show words while they are spoken.
/// Only for show: the finished text is always decoded again from the whole segment.
struct Draft {
    wanted: Arc<AtomicBool>,
    heard: bool,
    next: Instant,
}

impl Draft {
    const EVERY: Duration = Duration::from_millis(400);

    fn new(wanted: Arc<AtomicBool>) -> Self {
        Self { wanted, heard: false, next: Instant::now() }
    }

    /// Takes at most a fifth of the worker's time, and none while the window is out of sight or nobody speaks.
    fn words(&mut self, speaking: bool, audio: &[f32], decode: impl FnOnce(&[f32]) -> Option<String>) -> Option<String> {
        self.heard |= speaking;
        if !self.heard || audio.len() < segment::SR / 2 || Instant::now() < self.next || !self.wanted.load(Ordering::Relaxed) {
            return None;
        }
        self.heard = false;
        let start = Instant::now();
        let text = decode(audio);
        self.next = Instant::now() + Self::EVERY.max(start.elapsed() * 4);
        text
    }
}

/// A draft never wakes or restarts the engine, and its errors are left for the real decode to report.
fn draft_text(manager: &EngineManager, done: &[String], audio: &[f32], language: Option<&str>) -> Option<String> {
    if manager.is_sleeping() { return None; }
    let t = manager.transcribe(audio, language).ok()?;
    Some(segment::join_segments(done.iter().map(String::as_str).chain(t["text"].as_str()), language))
}

/// Runs off the main thread: polls 16 kHz audio, segments at pauses while speaking, then finishes tail.
#[allow(clippy::too_many_arguments)]
fn run_utterance(
    id: u64,
    rec: capture::Recording,
    stop_rx: Receiver<Instant>,
    language: Option<String>,
    keep_audio: bool,
    manager: Arc<EngineManager>,
    mut draft: Draft,
    send: impl Fn(Msg),
) {
    const MAX_RETAINED_SAMPLES: usize = 300 * capture::SR as usize;
    let mut segmenter = Segmenter::new();
    let mut streamed = Vec::new();
    let mut full_audio = Vec::new();
    let mut consumed = 0usize;
    let mut texts: Vec<String> = Vec::new();
    let mut engine_ms = 0.0f64;
    let mut segments = 0usize;
    let stopped = loop {
        match stop_rx.recv_timeout(Duration::from_millis(40)) {
            Ok(when) => break when,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                let _ = rec.finish();
                return;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if rec.is_finished() {
                    if let Ok(when) = stop_rx.try_recv() { break when; }
                    let err = rec.finish().err().map(|e| e.to_string()).unwrap_or_else(|| "input interrupted".into());
                    send(Msg::Transcribed(id, Err(err)));
                    return;
                }
                let chunk = rec.drain_16k();
                if chunk.is_empty() {
                    continue;
                }
                if keep_audio && full_audio.len() < MAX_RETAINED_SAMPLES {
                    let room = MAX_RETAINED_SAMPLES - full_audio.len();
                    full_audio.extend_from_slice(&chunk[..chunk.len().min(room)]);
                }
                streamed.extend_from_slice(&chunk);
                for cut in segmenter.push(&chunk) {
                    let local_cut = cut - consumed;
                    match transcribe_with_restart(&manager, &streamed[..local_cut], language.as_deref()) {
                        Ok(t) => {
                            engine_ms += t["latency_s"].as_f64().unwrap_or(0.0) * 1000.0;
                            texts.push(t["text"].as_str().unwrap_or_default().to_string());
                            streamed.drain(..local_cut);
                            consumed = cut;
                            segments += 1;
                        }
                        Err(e) => {
                            let _ = rec.finish();
                            send(Msg::Transcribed(id, Err(format!("{e:#}"))));
                            return;
                        }
                    }
                }
                let words = draft.words(segmenter.speaking(), &streamed, |a| draft_text(&manager, &texts, a, language.as_deref()));
                if let Some(words) = words { send(Msg::Words(id, words)); }
            }
        }
    };

    let control = rec.control();
    let result = rec.finish().and_then(|tail_audio| {
        let tail = control.tail_elapsed();
        if keep_audio && full_audio.len() < MAX_RETAINED_SAMPLES {
            let room = MAX_RETAINED_SAMPLES - full_audio.len();
            full_audio.extend_from_slice(&tail_audio[..tail_audio.len().min(room)]);
        }
        let total_samples = consumed + streamed.len() + tail_audio.len();
        let audio_s = total_samples as f64 / capture::SR as f64;
        if !streamed.is_empty() || !tail_audio.is_empty() {
            streamed.extend_from_slice(&tail_audio);
            let t = transcribe_with_restart(&manager, &streamed, language.as_deref())?;
            engine_ms += t["latency_s"].as_f64().unwrap_or(0.0) * 1000.0;
            texts.push(t["text"].as_str().unwrap_or_default().to_string());
            segments += 1;
        }
        let text = segment::join_segments(texts.iter().map(String::as_str), language.as_deref());
        let clip = if keep_audio && !full_audio.is_empty() { Some(full_audio) } else { None };
        Ok((
            Last {
                raw_text: text.clone(),
                text,
                audio_s,
                engine_ms,
                stop_to_text_ms: stopped.elapsed().as_secs_f64() * 1000.0,
                tail_ms: tail.as_secs_f64() * 1000.0,
                segments: segments.max(1),
            },
            clip,
        ))
    });
    send(Msg::Transcribed(id, result.map_err(|e| format!("{e:#}"))));
}

#[allow(clippy::too_many_arguments)]
fn run_standby(
    gen: u64,
    overflow: Arc<AtomicBool>,
    _bus: Arc<capture::AudioBus>,
    rx: Receiver<Vec<f32>>,
    mut detector: WakeWordDetector,
    mut endpointer: EndpointPipeline,
    manager: Arc<EngineManager>,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    hands_free_stop: Arc<AtomicBool>,
    hands_free_cancel: Arc<AtomicBool>,
    keep_audio: Arc<AtomicBool>,
    engine_ready: Arc<AtomicBool>,
    language: Arc<Mutex<Option<String>>>,
    endpoint_settings: Arc<Mutex<(vad::EndpointProfile, bool)>>,
    mut draft: Draft,
    send: impl Fn(Msg),
) {
    const MAX_HF_SAMPLES: usize = 60 * capture::SR as usize;
    let mut active = false;
    let mut id = 0;
    let mut was_paused = false;
    let mut last_ep = *endpoint_settings.lock().unwrap();
    let mut segmenter = Segmenter::new();
    let mut audio = Vec::new();
    let mut prev_cut = 0usize;
    let mut texts: Vec<String> = Vec::new();
    let mut engine_ms = 0.0f64;
    let mut segments = 0usize;

    while !stop.load(Ordering::Relaxed) {
        let cur_ep = *endpoint_settings.lock().unwrap();
        if cur_ep != last_ep {
            last_ep = cur_ep;
            endpointer.set_profile(cur_ep.0, cur_ep.1);
        }
        if overflow.swap(false, Ordering::AcqRel) {
            if active { send(Msg::Transcribed(id, Err("audio interrupted, please retry".into()))); }
            active = false;
            audio.clear();
            detector.reset();
            endpointer.reset();
            while rx.try_recv().is_ok() {}
        }
        let Ok(chunk) = rx.recv_timeout(Duration::from_millis(50)) else {
            if active && hands_free_cancel.swap(false, Ordering::Relaxed) {
                active = false;
                audio.clear();
                segmenter = Segmenter::new();
                prev_cut = 0;
                texts.clear();
                engine_ms = 0.0;
                segments = 0;
                detector.reset();
                endpointer.reset();
                while rx.try_recv().is_ok() {}
                continue;
            }
            if active && hands_free_stop.swap(false, Ordering::Relaxed) {
                finish_hands_free(
                    id, &mut active,
                    &mut detector,
                    &mut endpointer,
                    &manager,
                    &language,
                    &audio,
                    prev_cut,
                    &mut texts,
                    engine_ms,
                    segments,
                    keep_audio.load(Ordering::Relaxed),
                    &send,
                );
                while rx.try_recv().is_ok() {}
            }
            continue;
        };
        if paused.load(Ordering::Relaxed) {
            if !was_paused {
                was_paused = true;
                if active {
                    active = false;
                    audio.clear();
                }
                detector.reset();
                endpointer.reset();
            }
            continue;
        }
        was_paused = false;
        if !active {
            if !engine_ready.load(Ordering::Relaxed) {
                continue;
            }
            if let Ok(Some(_score)) = detector.push(&chunk) {
                active = true;
                hands_free_stop.store(false, Ordering::Relaxed);
                hands_free_cancel.store(false, Ordering::Relaxed);
                audio.clear();
                segmenter = Segmenter::new();
                prev_cut = 0;
                texts.clear();
                engine_ms = 0.0;
                segments = 0;
                endpointer.reset();
                let (request, admission) = channel();
                send(Msg::WakeTriggered(gen, request));
                if let Ok(Some(accepted)) = admission.recv_timeout(Duration::from_secs(1)) {
                    id = accepted;
                } else {
                    active = false;
                    detector.reset();
                }
            }
            continue;
        }

        if hands_free_cancel.swap(false, Ordering::Relaxed) {
            active = false;
            audio.clear();
            segmenter = Segmenter::new();
            prev_cut = 0;
            texts.clear();
            engine_ms = 0.0;
            segments = 0;
            detector.reset();
            endpointer.reset();
            while rx.try_recv().is_ok() {}
            continue;
        }

        audio.extend_from_slice(&chunk);
        let cuts = segmenter.push(&chunk);
        let lang = if cuts.is_empty() { None } else { Some(language.lock().unwrap().clone()) };
        let mut failed = false;
        for cut in cuts {
            let lang_ref = lang.as_ref().and_then(|l| l.as_deref());
            match transcribe_with_restart(&manager, &audio[prev_cut..cut], lang_ref) {
                Ok(t) => {
                    engine_ms += t["latency_s"].as_f64().unwrap_or(0.0) * 1000.0;
                    texts.push(t["text"].as_str().unwrap_or_default().to_string());
                    prev_cut = cut;
                    segments += 1;
                }
                Err(e) => {
                    active = false;
                    detector.reset();
                    endpointer.reset();
                    send(Msg::Transcribed(id, Err(format!("{e:#}"))));
                    while rx.try_recv().is_ok() {}
                    failed = true;
                    break;
                }
            }
        }
        if failed {
            continue;
        }

        let manual_stop = hands_free_stop.swap(false, Ordering::Relaxed);
        let max_cap = audio.len() >= MAX_HF_SAMPLES;
        let ended = match endpointer.push(&chunk, &audio) {
            Ok(ev) => ev.iter().any(|e| matches!(e, TurnEvent::SpeechEnded { .. })),
            Err(e) => {
                active = false;
                detector.reset();
                endpointer.reset();
                send(Msg::Transcribed(id, Err(format!("endpointer: {e:#}"))));
                while rx.try_recv().is_ok() {}
                continue;
            }
        };
        if !(manual_stop || max_cap || ended) {
            let words = draft.words(segmenter.speaking(), &audio[prev_cut..], |a| {
                let lang = language.lock().unwrap().clone();
                draft_text(&manager, &texts, a, lang.as_deref())
            });
            if let Some(words) = words { send(Msg::Words(id, words)); }
        } else {
            if !manual_stop {
                send(Msg::CaptureClosed(id));
            }
            finish_hands_free(
                id, &mut active,
                &mut detector,
                &mut endpointer,
                &manager,
                &language,
                &audio,
                prev_cut,
                &mut texts,
                engine_ms,
                segments,
                keep_audio.load(Ordering::Relaxed),
                &send,
            );
            while rx.try_recv().is_ok() {}
        }
    }
}

fn capture_calibration_take(rec: &capture::Recording, vad: &mut SileroVad, stop: &AtomicBool) -> anyhow::Result<Option<Vec<f32>>> {
    const VAD_FRAME: usize = vad::FRAME_SAMPLES;
    vad.reset();
    let deadline = Instant::now() + Duration::from_secs(12);
    let mut pending = Vec::new();
    let mut speech_audio = Vec::new();
    let mut in_speech = false;
    let mut active_streak = 0usize;
    let mut silence_frames = 0usize;

    while !stop.load(Ordering::Relaxed) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
        let chunk = rec.drain_16k();
        if chunk.is_empty() {
            continue;
        }
        pending.extend_from_slice(&chunk);
        while pending.len() >= VAD_FRAME {
            let prob = vad.process_frame(&pending[..VAD_FRAME])?;
            if !in_speech {
                if prob >= 0.45 {
                    active_streak += 1;
                    speech_audio.extend_from_slice(&pending[..VAD_FRAME]);
                    if active_streak >= 2 {
                        in_speech = true;
                        silence_frames = 0;
                    }
                } else {
                    active_streak = 0;
                    speech_audio.clear();
                }
            } else {
                speech_audio.extend_from_slice(&pending[..VAD_FRAME]);
                if prob >= 0.45 {
                    silence_frames = 0;
                } else {
                    silence_frames += 1;
                    if silence_frames >= 11 || speech_audio.len() >= 40_000 {
                        let rms = (speech_audio.iter().map(|&x| x * x).sum::<f32>() / speech_audio.len().max(1) as f32).sqrt();
                        if speech_audio.len() >= 4800 && rms >= 0.004 {
                            return Ok(Some(speech_audio));
                        }
                        return Ok(None);
                    }
                }
            }
            pending.drain(..VAD_FRAME);
        }
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)]
fn finish_hands_free(
    id: u64,
    active: &mut bool,
    detector: &mut WakeWordDetector,
    endpointer: &mut EndpointPipeline,
    manager: &EngineManager,
    language: &Mutex<Option<String>>,
    audio: &[f32],
    prev_cut: usize,
    texts: &mut Vec<String>,
    mut engine_ms: f64,
    mut segments: usize,
    keep_audio: bool,
    send: &impl Fn(Msg),
) {
    let stopped = Instant::now();
    let lang = language.lock().unwrap().clone();
    let result = (|| {
        if prev_cut < audio.len() {
            let t = transcribe_with_restart(manager, &audio[prev_cut..], lang.as_deref())?;
            engine_ms += t["latency_s"].as_f64().unwrap_or(0.0) * 1000.0;
            texts.push(t["text"].as_str().unwrap_or_default().to_string());
            segments += 1;
        }
        let text = segment::join_segments(texts.iter().map(String::as_str), lang.as_deref());
        let clip = if keep_audio && !audio.is_empty() {
            Some(audio[..audio.len().min(300 * capture::SR as usize)].to_vec())
        } else {
            None
        };
        Ok((
            Last {
                raw_text: text.clone(),
                text,
                audio_s: audio.len() as f64 / capture::SR as f64,
                engine_ms,
                stop_to_text_ms: stopped.elapsed().as_secs_f64() * 1000.0,
                tail_ms: 0.0,
                segments: segments.max(1),
            },
            clip,
        ))
    })();
    *active = false;
    detector.reset();
    endpointer.reset();
    send(Msg::Transcribed(id, result.map_err(|e: anyhow::Error| format!("{e:#}"))));
}

impl App for Cadence {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        if ui.window() == pill_window() {
            view::draw_pill(self, ui);
        } else {
            view::draw(self, ui);
        }
    }

    fn update(&mut self, app: &mut AppControl<'_>) {
        if !self.started {
            self.started = true;
            self.start(app);
        }
        if self.session.as_ref().and_then(|s| s.reply.as_ref()).is_some_and(IpcResponder::is_closed) {
            self.cancel_dictation();
        }
        while let Ok(msg) = self.rx.try_recv() {
            self.handle(msg, app);
        }
        if self.rewrite_key.is_some() && (self.tab != Tab::Tools || self.session.is_some()) {
            self.disarm_rewrite();
        }
        let seen = self.tab == Tab::Home && app.is_window_visible(Window::MAIN) && !app.is_window_minimized(Window::MAIN);
        #[cfg(target_os = "macos")]
        let seen = seen && uncovered();
        self.show_words.store(seen, Ordering::Relaxed);
        self.sync_tray_and_pill(app);
        // Overridden, so closing the window leaves the app running in the menu bar.
    }
}

fn window_options() -> Options {
    view::options(
        Options::new("Cadence")
            .size(540, 700)
            .min_size(520, 660)
            .resizable(true)
            .integrated_title_bar(true)
            .centered(),
    )
}

#[cfg(not(target_os = "macos"))]
fn pill_options() -> Options {
    view::options(
        Options::new("Cadence")
            .size(270, 36)
            .decorations(false)
            .transparent(true)
            .always_on_top(true)
            .focused(false)
            .skip_taskbar(true)
            .resizable(false),
    )
}

/// A 22 px template glyph for the menu bar: five sound bars, drawn here so no image decoder is needed.
fn tray_glyph() -> tray_icon::Icon {
    const S: usize = 44; // @2x
    let heights = [10, 22, 32, 22, 14];
    let mut px = vec![0u8; S * S * 4];
    for (i, h) in heights.iter().enumerate() {
        let x0 = 7 + i * 7;
        for y in (S - h) / 2..(S + h) / 2 {
            for x in x0..x0 + 4 {
                // Black on macOS, which tints template images; mid grey elsewhere, readable on light and dark trays.
                let grey = if cfg!(target_os = "macos") { 0 } else { 0x90 };
                px[(y * S + x) * 4..][..4].copy_from_slice(&[grey, grey, grey, 255]);
            }
        }
    }
    tray_icon::Icon::from_rgba(px, S as u32, S as u32).expect("valid icon")
}

/// No Dock icon. A bundle sets LSUIElement; an unbundled run (dev) switches at runtime, after winit has made
/// it a regular app. That switch can leave the app hidden, so un-hide it straight away.
#[cfg(target_os = "macos")]
fn menu_bar_only() {
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    if let Some(mtm) = objc2::MainThreadMarker::new() {
        NSApplication::sharedApplication(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    }
    bring_to_front();
}

/// An accessory app's window doesn't come forward on its own, and may have been hidden.
#[cfg(target_os = "macos")]
fn bring_to_front() {
    use objc2_app_kit::NSApplication;
    if let Some(mtm) = objc2::MainThreadMarker::new() {
        let app = NSApplication::sharedApplication(mtm);
        app.unhide(None);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    }
}

/// False when other windows hide the main one completely.
#[cfg(target_os = "macos")]
fn uncovered() -> bool {
    use objc2_app_kit::{NSApplication, NSWindowOcclusionState};
    objc2::MainThreadMarker::new().is_some_and(|mtm| {
        NSApplication::sharedApplication(mtm).windows().iter()
            .any(|w| w.title().to_string() == "Cadence" && w.occlusionState().contains(NSWindowOcclusionState::Visible))
    })
}

pub fn run() -> Result<(), cpui::Error> {
    #[cfg(target_os = "macos")]
    insert::expose_fields_on_activation();
    cpui::run_in_background(window_options(), Cadence::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn session(id: u64, stage: Stage) -> Session {
        Session {
            style: Default::default(), started: Instant::now(), stopped: None, closed_ms: None,
            id, stage, source: UtteranceSource::Mcp, language: None,
            engine: "nano-q3".into(), output: Output::ReturnOnly,
            retain: false, audio: false, privacy_hit: None, reply: None, expires: None, control: None, stop: None,
        }
    }

    fn transcript(text: &str) -> Result<(Last, Option<Vec<f32>>), String> {
        Ok((Last { text: text.into(), raw_text: text.into(), audio_s: 1.0, engine_ms: 1.0,
            stop_to_text_ms: 1.0, tail_ms: 0.0, segments: 1 }, None))
    }

    #[test]
    fn live_words_need_speech_and_a_window_and_never_become_the_result() {
        let seen = Arc::new(AtomicBool::new(false));
        let mut draft = Draft::new(seen.clone());
        let audio = vec![0.1; segment::SR];
        let hi = |_: &[f32]| Some("hi".to_string());
        assert_eq!(draft.words(true, &audio, hi), None, "nobody can see them");
        seen.store(true, Ordering::Relaxed);
        assert_eq!(draft.words(false, &audio[..100], hi), None, "too short");
        assert_eq!(draft.words(false, &audio, hi), Some("hi".into()), "speech heard earlier still counts");
        assert_eq!(draft.words(true, &audio, hi), None, "too soon");
        draft.next = Instant::now();
        assert_eq!(draft.words(true, &audio, hi), Some("hi".into()));
        draft.next = Instant::now();
        assert_eq!(draft.words(false, &audio, hi), None, "a pause costs nothing");

        let mut app = Cadence::new();
        app.session = Some(session(7, Stage::Recording));
        app.handle_state(Msg::Words(6, "someone else".into()));
        assert_eq!(app.words, "");
        app.handle_state(Msg::Words(7, "meet at too".into()));
        app.handle_state(Msg::Words(7, "meet at two on Friday".into()));
        assert_eq!(&app.words[app.new_words..], "two on Friday");
        app.complete(7, transcript("Meet at two."));
        assert_eq!((app.words.as_str(), app.last.as_ref().unwrap().text.as_str()), ("", "Meet at two."));
    }

    #[test]
    fn rewrite_instruction_never_dispatches_or_enters_history() {
        let mut app = Cadence::new();
        app.settings.commands = true;
        app.settings.history_enabled = true;
        app.settings.wake_word = true;
        let mut s = session(1, Stage::Decoding);
        s.source = UtteranceSource::Hotkey;
        s.output = Output::Instruction;
        app.session = Some(s);
        app.complete(1, transcript("stop listening"));
        assert_eq!(app.tools.task, "stop listening");
        assert!(app.settings.wake_word && app.last.is_none());
        assert!(app.history.as_ref().is_none_or(|h|h.lock().unwrap().entries().is_empty()));
    }

    #[test]
    fn cancelled_instruction_never_replaces_a_draft() {
        let mut app = Cadence::new();
        app.tools.task = "keep".into();
        let mut s = session(1, Stage::Cancelling);
        s.source = UtteranceSource::Hotkey;
        s.output = Output::Instruction;
        app.session = Some(s);
        app.complete(1, transcript("late response"));
        assert_eq!(app.tools.task, "keep");
        assert!(app.session.is_none() && app.last.is_none());
    }

    #[test]
    fn english_cleanup_only_changes_local_ordinary_dictation() {
        let mut app = Cadence::new();
        app.settings = Settings::default();
        app.settings.dictionary = false;
        app.settings.sound_cues = false;
        let raw = "Um, I I agree.";
        for (language, source, output, enabled, expected) in [
            (Some("en"), UtteranceSource::Hotkey, Output::Insert(None), false, raw),
            (Some("en-US"), UtteranceSource::Hotkey, Output::Insert(None), true, "I agree."),
            (Some("en"), UtteranceSource::WakeWord, Output::Insert(None), true, "I agree."),
            (None, UtteranceSource::Hotkey, Output::Insert(None), true, raw),
            (Some("fr"), UtteranceSource::Hotkey, Output::Insert(None), true, raw),
            (Some("en"), UtteranceSource::Mcp, Output::ReturnOnly, true, raw),
            (Some("en"), UtteranceSource::Cli, Output::Insert(None), true, raw),
            (Some("en"), UtteranceSource::Hotkey, Output::Practice, true, raw),
        ] {
            app.settings.remove_fillers = enabled;
            app.settings.remove_restarts = enabled;
            let mut s = session(1, Stage::Decoding);
            s.language = language.map(str::to_owned);
            s.source = source;
            s.output = output;
            app.session = Some(s);
            app.complete(1, transcript(raw));
            let last = app.last.as_ref().unwrap();
            assert_eq!(last.raw_text, raw);
            assert_eq!(last.text, expected);
        }
    }

    #[test]
    fn cleanup_preserves_snippets_and_dictionary_replacements() {
        let mut app = Cadence::new();
        app.settings = Settings::default();
        app.settings.dictionary = true;
        app.settings.remove_fillers = true;
        app.settings.remove_restarts = true;
        app.settings.commands = false;
        app.dictionary = Dictionary::load(std::env::temp_dir()
            .join(format!("cad-cleanup-{}", std::process::id())).join("dictionary.toml"));
        app.dictionary.add_snippet("example".into(), "Um, I I agree.".into(), false);
        app.dictionary.add_replacement(vec!["sample".into()], "Um, I I agree.".into(), false);
        for raw in ["example", "sample"] {
            let mut s = session(1, Stage::Decoding);
            s.language = Some("en".into());
            s.source = UtteranceSource::Hotkey;
            s.output = Output::Insert(None);
            app.session = Some(s);
            app.complete(1, transcript(raw));
            assert_eq!(app.last.as_ref().unwrap().text, "Um, I I agree.");
            assert_eq!(app.outcome, "ready to copy");
        }
    }

    #[test]
    fn stale_events_never_consume_the_next_session_or_reply() {
        let mut app = Cadence::new();
        app.settings.sound_cues = false;
        for i in 1..=1000 {
            let (tx, rx) = channel();
            let mut next = session(i, Stage::Recording);
            next.reply = Some(tx.into());
            app.session = Some(next);
            app.handle_state(Msg::CaptureClosed(i - 1));
            app.handle_state(Msg::Transcribed(i - 1, Err("old decode failed".into())));
            app.handle_state(Msg::Transcribed(i - 1, transcript("wrong caller")));
            app.handle_state(Msg::DictateTimeout(i - 1));
            assert!(app.owns(i) && app.listening());
            assert!(rx.try_recv().is_err());
            app.handle_state(Msg::Transcribed(i, transcript("correct")));
            assert_eq!(rx.recv().unwrap().unwrap()["text"], "correct");
            assert!(app.session.is_none());
        }
    }

    #[test]
    fn return_only_never_runs_actions_or_snippets_and_status_is_redacted() {
        let mut app = Cadence::new();
        app.settings.ipc_enabled = true;
        app.settings.commands = true;
        app.settings.allow_clipboard_snippets = true;
        app.dictionary.add_snippet("test canary".into(), "{{clipboard}}".into(), false);
        for phrase in ["send", "new line", "new paragraph", "delete that", "capitalize that", "undo",
                       "stop listening", "switch to German", "select last sentence", "test canary"] {
            let (tx, rx) = channel();
            let mut s = session(1, Stage::Decoding);
            s.reply = Some(tx.into());
            app.session = Some(s);
            app.complete(1, transcript(phrase));
            let value = rx.recv().unwrap().unwrap();
            assert_eq!(value["text"], phrase);
            assert_eq!(value["outcome"], "returned");
            assert!(app.settings.language.is_none());
        }
        let (tx, rx) = channel();
        app.handle_ipc(IpcMethod::Status, tx.into());
        let value = rx.recv().unwrap().unwrap();
        assert!(value.get("last").is_none());
        assert!(!value.to_string().contains("canary"));
        assert!(app.history.as_ref().unwrap().lock().unwrap().entries().is_empty());
        app.clear_history_all();
        assert!(app.last.is_none());
    }

    #[test]
    fn revoked_external_routes_and_expired_results_fail_closed() {
        let mut app = Cadence::new();
        app.settings.ipc_enabled = true;
        for m in [IpcMethod::Toggle, IpcMethod::Start,
            IpcMethod::Dictate { no_paste: true, language: None, timeout_s: 30, source: "cli".into() }] {
            let (tx, rx) = channel();
            app.handle_ipc(m, tx.into());
            assert_eq!(rx.recv().unwrap().unwrap_err().0, -32003);
        }
        #[cfg(unix)]
        app.handle_state(Msg::Signal(SignalAction::Toggle));
        assert!(app.session.is_none());
        let mut s = session(3, Stage::Decoding);
        s.expires = Some(Instant::now());
        app.session = Some(s);
        app.complete(3, transcript("late"));
        assert!(app.last.is_none() && app.session.is_none());
    }

    #[test]
    fn external_language_selection_reports_missing_assets_and_busy_sessions() {
        let mut app = Cadence::new();
        app.settings.engine = "apple-speech".into();
        app.settings.ipc_enabled = true;
        app.settings.allow_vocabulary_write = true;
        app.speech = Speech::from_info(&json!({"id":"apple-speech","capabilities":{
            "languages":["en","fr"], "system_locale":"en-US","installed":["en","system"]}}));
        let (tx, rx) = channel();
        app.handle_ipc(IpcMethod::Status, tx.into());
        assert_eq!(rx.recv().unwrap().unwrap()["language_mode"], "system");
        for (lang, code) in [("fr", -32602), ("xx", -32602), ("en", -32000)] {
            let (tx, rx) = channel();
            app.session = Some(session(1, Stage::Recording));
            app.handle_ipc(IpcMethod::SetLanguage(Some(lang.into())), tx.into());
            assert_eq!(rx.recv().unwrap().unwrap_err().0, code);
            assert!(app.settings.language.is_none());
        }
    }

    #[test]
    fn standby_revocation_also_cancels_pending_startup() {
        let mut app = Cadence::new();
        let stop = Arc::new(AtomicBool::new(false));
        app.standby_starting = true;
        app.standby_stop = Some(stop.clone());
        assert!(app.can_start(None).is_err());
        app.stop_standby();
        assert!(stop.load(Ordering::Acquire));
        assert!(!app.standby_starting);
    }

    #[test]
    fn deadline_cancels_expired_decode_and_ignores_its_late_text() {
        let mut app = Cadence::new();
        let (tx, rx) = channel();
        let mut active = session(7, Stage::Decoding);
        active.expires = Some(Instant::now());
        active.reply = Some(tx.into());
        app.session = Some(active);
        app.handle_state(Msg::DictateTimeout(7));
        app.complete(7, transcript("too late"));
        assert_eq!(rx.recv().unwrap().unwrap_err().0, -32002);
        assert!(app.last.is_none() && app.session.is_none());
    }

    #[test]
    fn stale_retry_after_clear_never_resurrects_a_preview() {
        let mut app = Cadence::new();
        app.retranscribing_id = Some("old".into());
        let gen = app.retry_gen;
        app.clear_history_clips();
        app.handle_state(Msg::Retranscribed { gen, id: "old".into(), engine: "test".into(),
            language: None, result: Ok("should not appear".into()) });
        assert!(app.preview.is_none());
    }

    #[test]
    fn silence_keeps_the_previous_recoverable_text_and_label() {
        let mut app = Cadence::new();
        let mut s = session(1, Stage::Decoding);
        s.output = Output::Practice;
        app.session = Some(s);
        app.complete(1, transcript("keep me"));
        app.session = Some(session(2, Stage::Decoding));
        app.complete(2, transcript(""));
        assert_eq!(app.last.as_ref().unwrap().text, "keep me");
        assert_eq!(app.outcome, "practice");
        assert_eq!(app.note.as_deref(), Some("No speech detected."));
    }

    #[test]
    fn silent_tails_never_start_a_host_or_dispatch() {
        let mut app = Cadence::new();
        for ms in (50..=1500).step_by(10) {
            let pcm = vec![0.0; ms * 16];
            let result = transcribe_with_restart(&app.manager, &pcm, None).unwrap();
            assert_eq!(result["text"], "");
            let mut s = session(5, Stage::Decoding);
            s.source = UtteranceSource::Hotkey;
            s.output = Output::Insert(None);
            app.session = Some(s);
            app.complete(5, transcript(""));
            assert_eq!(app.outcome, "no speech");
        }
    }

    #[test]
    fn hotkey_ignored_while_capturing_and_blocked_when_not_ready_or_transcribing() {
        let mut app = Cadence::new();
        app.engine = EngineState::Ready("nano-q4".into());

        // While recording a new shortcut in settings, global hotkey presses are ignored.
        app.capturing_hotkey = true;
        app.on_hotkey(true);
        assert!(!app.listening());
        assert!(app.note.is_none());
        app.capturing_hotkey = false;

        // When engine is not ready, hotkey press sets a note and does not start listening.
        app.engine = EngineState::Starting;
        app.on_hotkey(true);
        assert!(!app.listening());
        assert_eq!(app.note.as_deref(), Some("engine is not ready yet"));

        // When transcribing an earlier utterance, a new hotkey start is ignored.
        app.note = None;
        app.engine = EngineState::Ready("nano-q4".into());
        app.on_hotkey(false);
        app.session = Some(session(1, Stage::Decoding));
        app.on_hotkey(true);
        assert!(!app.listening());
        assert!(app.note.is_none());
    }

    #[test]
    fn stale_notch_message_generation_does_not_hide_newer_message() {
        let mut app = Cadence::new();
        app.notch_message("First error");
        let first = app.notch_msg_gen;
        app.notch_message("Second error");
        let second = app.notch_msg_gen;
        assert_ne!(first, second);
        let msg = Phase::Message("Second error".into());
        assert!(!app.should_hide_notch_message(first, Some(&msg)));
        assert!(app.should_hide_notch_message(second, Some(&msg)));
        assert!(!app.should_hide_notch_message(second, Some(&Phase::Recording)));
    }

    #[test]
    fn resolve_engine_validates_and_falls_back() {
        let runnable = vec!["nano-q4".into(), "nano-q4-gguf".into()];
        assert_eq!(resolve_engine("nano-q4-gguf", "nano-q4", &runnable), "nano-q4-gguf");
        assert_eq!(resolve_engine("apple-speech", "nano-q4", &runnable), "nano-q4");
        assert_eq!(resolve_engine("apple-speech", "missing", &runnable), "nano-q4");
        assert_eq!(resolve_engine("apple-speech", "missing", &[]), "apple-speech");
    }

    #[test]
    fn stale_standby_started_error_does_not_clobber_wake_word_or_note() {
        let mut app = Cadence::new();
        app.settings.wake_word = true;
        app.standby_gen = 2;
        app.standby_starting = true;
        app.note = Some("keep me".into());

        // Stale Err from gen=1 must be ignored.
        app.handle_state(Msg::StandbyStarted {
            gen: 1,
            initial_mic: None,
            result: Err("stale error".into()),
        });
        assert!(app.settings.wake_word);
        assert!(app.standby_starting);
        assert_eq!(app.note.as_deref(), Some("keep me"));

        // Fresh Err from gen=2 disables wake_word and records error.
        app.settings_path = std::env::temp_dir().join(format!("cad-test-standby-{}.json", std::process::id()));
        app.handle_state(Msg::StandbyStarted {
            gen: 2,
            initial_mic: None,
            result: Err("no mic".into()),
        });
        let _ = std::fs::remove_file(&app.settings_path);
        assert!(!app.settings.wake_word);
        assert!(!app.standby_starting);
        assert!(app.note.as_deref().unwrap().contains("no mic"));
    }

    #[test]
    fn abc_engine_swap_keeps_live_engine_synced_on_fallback() {
        let mut app = Cadence::new();
        app.settings_path = std::env::temp_dir().join(format!("cad-test-abc-{}.json", std::process::id()));
        app.engine = EngineState::Ready("A".into());
        app.live_engine = Some("A".into());
        app.settings.engine = "C".into();
        app.starts.store(2, Ordering::SeqCst);

        // Older swap B (gen=1) succeeded while C (gen=2) is still pending.
        app.handle_state(Msg::Engine {
            gen: 1,
            id: "B".into(),
            swap_from: Some("A".into()),
            result: Ok("B".into()),
        });
        assert_eq!(app.engine, EngineState::Ready("B".into()));
        assert_eq!(app.settings.engine, "C");

        // Newer swap C (gen=2) fails: UI and settings must revert to live B, not stale A.
        app.handle_state(Msg::Engine {
            gen: 2,
            id: "C".into(),
            swap_from: Some("A".into()),
            result: Err("health check failed".into()),
        });
        let _ = std::fs::remove_file(&app.settings_path);
        assert_eq!(app.engine, EngineState::Ready("B".into()));
        assert_eq!(app.settings.engine, "B");
    }

    #[test]
    fn transcribed_error_cleans_up_listening_and_channels() {
        let mut app = Cadence::new();
        app.session = Some(session(1, Stage::Decoding));
        app.indicator = Some(Phase::Recording);
        app.handle_state(Msg::Transcribed(1, Err("host crashed".into())));
        assert!(app.session.is_none());
        assert!(app.reader.is_none());
        assert_eq!(app.indicator, Some(Phase::Message("Transcription failed".into())));
        assert_eq!(app.note.as_deref(), Some("transcription failed: host crashed"));
    }

    #[test]
    fn calibration_blocks_ptt_and_ignores_stale_generation() {
        let mut app = Cadence::new();
        app.wake_calibrated = false;
        app.engine = EngineState::Ready("nano-q4".into());
        app.calibration = CalibrationState::Preparing;
        app.calibration_gen = 1;
        app.start_dictation();
        assert!(!app.listening());

        app.cancel_calibration();
        assert_eq!(app.calibration, CalibrationState::Idle);
        assert_eq!(app.calibration_gen, 2);

        app.handle_state(Msg::CalibrationDone(
            1,
            Ok(WakeWordProfile {
                phrase: "old".into(),
                threshold: 0.5,
                prototypes: vec![],
                ..Default::default()
            }),
        ));
        assert!(!app.wake_calibrated);
    }

    #[test]
    fn cancel_dictation_discards_audio_notifies_pending_ipc_and_clears_esc() {
        let mut app = Cadence::new();
        app.settings.sound_cues = false;
        let (ipc_tx, ipc_rx) = channel();
        let mut current = session(1, Stage::Recording);
        current.control = Some(capture::CaptureControl::default());
        current.reply = Some(ipc_tx.into());
        app.session = Some(current);
        app.esc_enabled.store(true, Ordering::Relaxed);
        app.indicator = Some(Phase::Recording);
        app.cancel_dictation();
        assert_eq!(app.indicator, Some(Phase::Recording));
        app.handle_state(Msg::CaptureClosed(1));
        assert!(app.session.is_none());
        assert!(!app.esc_enabled.load(Ordering::Relaxed));
        assert!(app.indicator.is_none());
        let ipc_res = ipc_rx.recv().unwrap();
        assert!(ipc_res.is_err());
        let (code, msg) = ipc_res.unwrap_err();
        assert_eq!(code, -32002);
        assert!(msg.contains("cancelled"));
    }

    #[test]
    fn mcp_dictate_respects_allow_agent_mic_trigger() {
        let mut app = Cadence::new();
        app.engine = EngineState::Ready("nano-q4".into());
        app.settings.allow_agent_mic_trigger = false;
        let (tx, rx) = channel();
        app.handle_ipc(
            IpcMethod::Dictate {
                no_paste: true,
                language: None,
                timeout_s: 30,
                source: "mcp".into(),
            },
            tx.into(),
        );
        let res = rx.recv().unwrap();
        assert!(res.is_err());
        assert!(res.unwrap_err().1.contains("disabled"));
    }

    #[test]
    fn transcribed_applies_dictionary_replies_no_paste_and_records_history() {
        let dir = std::env::temp_dir().join(format!("cad-int-transcribe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut app = Cadence::new();
        app.dictionary = Dictionary::load(dir.join("dictionary.toml"));
        app.dictionary.add_replacement(vec!["cadence dot rs".into()], "cadence.rs".into(), false);
        app.history = Some(Arc::new(Mutex::new(HistoryStore::open(dir.join("history")).unwrap())));
        app.settings.history_enabled = true;
        app.settings.audio_retention = AudioRetention::Off;
        let (ipc_tx, ipc_rx) = channel();
        let mut s = session(1, Stage::Decoding);
        s.retain = true;
        s.reply = Some(ipc_tx.into());
        app.session = Some(s);

        let last = Last {
            text: "open cadence dot rs".into(),
            raw_text: "open cadence dot rs".into(),
            audio_s: 1.2,
            engine_ms: 50.0,
            stop_to_text_ms: 70.0,
            tail_ms: 0.0,
            segments: 1,
        };
        app.handle_state(Msg::Transcribed(1, Ok((last, None))));

        let reply = ipc_rx.recv().unwrap().unwrap();
        assert_eq!(reply["text"], "open cadence.rs");
        assert_eq!(reply["raw_text"], "open cadence dot rs");
        assert_eq!(app.last.as_ref().unwrap().text, "open cadence.rs");
        assert_eq!(app.last.as_ref().unwrap().raw_text, "open cadence dot rs");

        let hist = app.history.as_ref().unwrap().lock().unwrap();
        assert_eq!(hist.entries().len(), 1);
        assert_eq!(hist.entries()[0].text, "open cadence.rs");
        assert_eq!(hist.entries()[0].raw_text, "open cadence dot rs");
        assert_eq!(hist.entries()[0].source, UtteranceSource::Mcp);
        drop(hist);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ipc_handlers_status_dictionary_snippets_vocab_and_history() {
        let dir = std::env::temp_dir().join(format!("cad-int-ipc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut app = Cadence::new();
        app.engine = EngineState::Ready("nano-q4".into());
        app.live_engine = Some("nano-q4".into());
        app.dictionary = Dictionary::load(dir.join("dictionary.toml"));
        app.history = Some(Arc::new(Mutex::new(HistoryStore::open(dir.join("history")).unwrap())));

        app.settings.ipc_enabled = true;
        app.settings.allow_vocabulary_read = true;
        app.settings.allow_vocabulary_write = true;
        app.settings.history_enabled = true;
        app.settings.allow_history_read = true;
        let call = |app: &mut Cadence, m: IpcMethod| {
            let (tx, rx) = channel();
            app.handle_ipc(m, tx.into());
            rx.recv().unwrap().unwrap()
        };

        let status = call(&mut app, IpcMethod::Status);
        assert_eq!(status["state"], "idle");
        assert_eq!(status["engine"], "nano-q4");

        call(
            &mut app,
            IpcMethod::AddDictionaryTerm {
                from: vec!["foo".into()],
                to: "FooBar".into(),
                case_sensitive: false,
            },
        );
        call(
            &mut app,
            IpcMethod::AddSnippet {
                trigger: "sig".into(),
                body: "Best,".into(),
                prefix_required: false,
            },
        );
        call(
            &mut app,
            IpcMethod::SetWorkspaceVocab {
                workspace: "/repo".into(),
                rules: vec![(vec!["main dot rs".into()], "main.rs".into())],
            },
        );

        let dict = call(&mut app, IpcMethod::GetDictionary);
        assert_eq!(dict["replacements"].as_array().unwrap().len(), 1);
        assert_eq!(dict["snippets"].as_array().unwrap().len(), 1);
        assert_eq!(dict["workspace_overlay"].as_array().unwrap().len(), 1);

        let snippets = call(&mut app, IpcMethod::ListSnippets);
        assert_eq!(snippets["snippets"].as_array().unwrap().len(), 1);

        let hist = call(&mut app, IpcMethod::History { query: None, limit: 10 });
        assert_eq!(hist["entries"].as_array().unwrap().len(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn startup_hotkey_error_survives_engine_ready_and_download_updates_progress() {
        let mut app = Cadence::new();
        app.settings.engine = "nano-q4".into();
        app.hotkey_error = Some("Alt+Space: conflict".into());
        app.note = app.hotkey_error.clone();
        app.starts.store(1, Ordering::SeqCst);

        app.handle_state(Msg::Download {
            id: "nano-q4".into(),
            progress: Some(0.42),
            text: "compiling Metal shaders".into(),
        });
        assert_eq!(app.startup_progress, Some(0.42));
        assert_eq!(app.note.as_deref(), Some("compiling Metal shaders"));

        app.handle_state(Msg::Engine {
            gen: 1,
            id: "nano-q4".into(),
            swap_from: None,
            result: Ok("nano-q4".into()),
        });
        assert_eq!(app.startup_progress, None);
        assert_eq!(app.note.as_deref(), Some("Alt+Space: conflict"));
    }

    #[test]
    fn notetaker_and_ptt_are_mutually_exclusive_and_clean_up_on_cancel() {
        let dir = std::env::temp_dir().join(format!("cad-nt-mutex-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut app = Cadence::new();
        app.engine = EngineState::Ready("nano-q3".into());
        app.note_store = Some(Arc::new(Mutex::new(notetaker::NoteStore::open(dir.join("notes")).unwrap())));
        app.active_note = Some(ActiveNotetaker {
            session_id: 1,
            started: Instant::now(),
            stopping: false,
            note: notetaker::NoteSession {
                id: "note-1".into(),
                title: "Sync".into(),
                ..Default::default()
            },
            workers: None,
        });
        assert!(app.listening());
        assert!(app.can_start(None).is_err());

        app.cancel_notetaker();
        assert!(app.active_note.is_none());
        assert!(!app.listening());
        assert!(app.can_start(None).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rapid_draw_and_notetaker_toggle_cycles_leave_zero_leaked_state() {
        let mut app = Cadence::new();
        app.settings.sound_cues = false;
        app.settings.draw_enabled = true;
        app.engine = EngineState::Ready("nano-q3".into());
        for i in 1..=10u64 {
            app.session = Some(session(i, Stage::Recording));
            app.draw_active = true;
            app.cancel_dictation();
            assert!(!app.draw_active);
            assert!(app.draw_session.is_empty());
            assert!(app.session.is_none());

            app.note_gen = i;
            app.active_note = Some(ActiveNotetaker {
                session_id: i,
                started: Instant::now(),
                stopping: false,
                note: notetaker::NoteSession {
                    id: format!("note-{i}"),
                    ..Default::default()
                },
                workers: None,
            });
            app.cancel_notetaker();
            assert!(app.active_note.is_none());
        }
    }

    #[test]
    fn interrupted_notetaker_session_preserves_captured_segments_and_shots() {
        let dir = std::env::temp_dir().join(format!("cad-nt-interrupt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut app = Cadence::new();
        app.settings.sound_cues = false;
        app.note_store = Some(Arc::new(Mutex::new(notetaker::NoteStore::open(dir.join("notes")).unwrap())));
        app.note_gen = 7;
        app.active_note = Some(ActiveNotetaker {
            session_id: 7,
            started: Instant::now(),
            stopping: false,
            note: notetaker::NoteSession {
                id: "note-7".into(),
                title: "Design sync".into(),
                created_at_ms: 1_780_000_000_000,
                engine: "nano-q3".into(),
                ..Default::default()
            },
            workers: None,
        });

        // Stale session id=6 must be ignored.
        app.handle_state(Msg::NoteSegmentAdded(
            6,
            notetaker::NoteSegment {
                id: 1,
                offset_s: 0.0,
                end_s: 2.0,
                text: "stale".into(),
                raw_text: "stale".into(),
                speaker: None,
            },
        ));
        assert!(app.active_note.as_ref().unwrap().note.segments.is_empty());

        app.handle_state(Msg::NoteSegmentAdded(
            7,
            notetaker::NoteSegment {
                id: 1,
                offset_s: 1.0,
                end_s: 4.5,
                text: "Keep this segment.".into(),
                raw_text: "Keep this segment.".into(),
                speaker: Some(notetaker::Speaker::Me),
            },
        ));
        let png = screen::RgbaImage::new(8, 8, [255, 207, 153, 255].repeat(64))
            .unwrap()
            .to_png()
            .unwrap();
        app.handle_state(Msg::NoteShotCaptured(
            7,
            notetaker::NoteShot {
                id: "shot-1".into(),
                offset_s: 2.0,
                file: "shots/shot-1.png".into(),
                width: 8,
                height: 8,
                trigger: notetaker::ShotTrigger::Auto,
                change_score: 0.5,
                dhash: 42,
            },
            png,
        ));
        app.handle_state(Msg::NoteFinished(7, Err("microphone disconnected".into())));
        assert!(app.active_note.is_none());
        let saved = app.note_store.as_ref().unwrap().lock().unwrap().get("note-7").cloned().unwrap();
        assert_eq!(saved.segments.len(), 1);
        assert_eq!(saved.screenshots.len(), 1);
        app.flush_notes();
        let reopened = notetaker::NoteStore::open(dir.join("notes")).unwrap();
        let on_disk = reopened.get("note-7").unwrap();
        assert_eq!(on_disk.segments.len(), 1);
        assert_eq!(on_disk.screenshots.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ipc_notes_and_last_draw_enforce_allow_notes_read_permission() {
        let dir = std::env::temp_dir().join(format!("cad-ipc-notes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut app = Cadence::new();
        app.note_store = Some(Arc::new(Mutex::new(notetaker::NoteStore::open(dir.join("notes")).unwrap())));
        app.note_store
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .save(notetaker::NoteSession {
                id: "n-1".into(),
                title: "Q3 Planning".into(),
                created_at_ms: 1_780_000_000_000,
                ..Default::default()
            })
            .unwrap();

        app.settings.ipc_enabled = true;
        app.settings.allow_notes_read = false;
        let (tx, rx) = channel();
        app.handle_ipc(IpcMethod::NotesList { query: None, limit: 10 }, tx.into());
        assert_eq!(rx.recv().unwrap().unwrap_err().0, -32003);

        app.settings.allow_notes_read = true;
        let (tx, rx) = channel();
        app.handle_ipc(IpcMethod::NotesList { query: None, limit: 10 }, tx.into());
        let list = rx.recv().unwrap().unwrap();
        assert_eq!(list["notes"].as_array().unwrap().len(), 1);

        let (tx, rx) = channel();
        app.handle_ipc(IpcMethod::NoteGet { id: "n-1".into() }, tx.into());
        let detail = rx.recv().unwrap().unwrap();
        assert_eq!(detail["title"], "Q3 Planning");

        let (tx, rx) = channel();
        app.handle_ipc(IpcMethod::LastDraw, tx.into());
        assert_eq!(rx.recv().unwrap().unwrap()["captures"].as_array().unwrap().len(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn history_entry_persists_and_deletes_draw_attachments() {
        let dir = std::env::temp_dir().join(format!("cad-hist-att-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut store = HistoryStore::open(dir.join("history")).unwrap();
        let entry = HistoryEntry {
            id: "h-1".into(),
            created_at_ms: 1_780_000_000_000,
            raw_text: "look at this card".into(),
            text: "look at this card".into(),
            engine: "nano-q3".into(),
            ..Default::default()
        };
        store.append(entry, None, AudioRetention::Off, 100).unwrap();
        let png = screen::RgbaImage::new(10, 10, [255, 207, 153, 255].repeat(100))
            .unwrap()
            .to_png()
            .unwrap();
        let rels = store.save_attachments("h-1", &[png]).unwrap();
        assert_eq!(rels.len(), 1);
        let path = store.attachment_path(&rels[0]).unwrap();
        assert!(path.exists());
        assert!(store.delete("h-1").unwrap());
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn privacy_blacklist_pauses_and_resumes_active_notetaker() {
        let mut app = Cadence::new();
        app.note_gen = 9;
        app.active_note = Some(ActiveNotetaker {
            session_id: 9,
            started: Instant::now(),
            stopping: false,
            note: notetaker::NoteSession {
                id: "note-9".into(),
                ..Default::default()
            },
            workers: None,
        });
        app.apply_privacy_match(Some(privacy::PrivacyMatch {
            app_label: "1Password".into(),
            reason: "password manager".into(),
        }));
        assert_eq!(app.privacy_paused_app.as_deref(), Some("1Password"));
        assert!(app.privacy_paused_notetaker);
        assert!(app.note_status.as_deref().unwrap_or("").contains("Privacy pause"));

        app.apply_privacy_match(None);
        assert!(app.privacy_paused_app.is_none());
        assert!(!app.privacy_paused_notetaker);
        assert!(app.note_status.as_deref().unwrap_or("").contains("resumed"));
    }

    #[test]
    fn ipc_history_redacts_draw_attachments_when_allow_notes_read_is_false() {
        let dir = std::env::temp_dir().join(format!("cad-ipc-hist-att-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut store = HistoryStore::open(dir.join("history")).unwrap();
        let entry = HistoryEntry {
            id: "h-att-1".into(),
            created_at_ms: 1_780_000_000_000,
            raw_text: "see this bug".into(),
            text: "see this bug".into(),
            engine: "nano-q3".into(),
            ..Default::default()
        };
        store.append(entry, None, AudioRetention::Off, 100).unwrap();
        let png = screen::RgbaImage::new(8, 8, [255, 207, 153, 255].repeat(64))
            .unwrap()
            .to_png()
            .unwrap();
        let rels = store.save_attachments("h-att-1", &[png]).unwrap();
        assert_eq!(rels.len(), 1);

        let mut app = Cadence::new();
        app.settings.ipc_enabled = true;
        app.settings.history_enabled = true;
        app.settings.allow_history_read = true;
        app.history = Some(Arc::new(Mutex::new(store)));

        app.settings.allow_notes_read = false;
        let (tx, rx) = channel();
        app.handle_ipc(IpcMethod::History { query: None, limit: 10 }, tx.into());
        let resp = rx.recv().unwrap().unwrap();
        let row = &resp["entries"][0];
        assert!(
            row.get("attachments").is_none() || row["attachments"].as_array().is_some_and(|a| a.is_empty()),
            "attachments must be redacted when allow_notes_read=false, got {row}"
        );

        let (tx, rx) = channel();
        app.handle_ipc(IpcMethod::Last, tx.into());
        let last = rx.recv().unwrap().unwrap();
        assert!(
            last.get("attachments").is_none() || last["attachments"].as_array().is_some_and(|a| a.is_empty()),
            "last entry attachments must be redacted when allow_notes_read=false, got {last}"
        );

        app.settings.allow_notes_read = true;
        let (tx, rx) = channel();
        app.handle_ipc(IpcMethod::History { query: None, limit: 10 }, tx.into());
        let resp = rx.recv().unwrap().unwrap();
        assert_eq!(resp["entries"][0]["attachments"].as_array().unwrap().len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn notetaker_system_audio_modes_do_not_engage_media_duck_or_pause() {
        use system_audio::NotetakerAudioMode;
        assert!(Cadence::should_engage_media_guard_for_notetaker(
            NotetakerAudioMode::MicOnly
        ));
        assert!(!Cadence::should_engage_media_guard_for_notetaker(
            NotetakerAudioMode::MicAndSystem
        ));
        assert!(!Cadence::should_engage_media_guard_for_notetaker(
            NotetakerAudioMode::SystemOnly
        ));
    }

    #[test]
    fn note_speakers_relabeled_updates_active_note_segments() {
        let mut app = Cadence::new();
        let note = notetaker::NoteSession {
            id: "note-diar".into(),
            title: "Test".into(),
            created_at_ms: 1,
            ended_at_ms: None,
            duration_s: 0.0,
            engine: "nano-q3".into(),
            language: Some("en".into()),
            auto_screenshots: false,
            segments: vec![
                notetaker::NoteSegment {
                    id: 1,
                    offset_s: 0.0,
                    end_s: 2.0,
                    raw_text: "hello".into(),
                    text: "hello".into(),
                    speaker: Some(notetaker::Speaker::Cluster(0)),
                },
                notetaker::NoteSegment {
                    id: 2,
                    offset_s: 2.5,
                    end_s: 4.5,
                    raw_text: "hi there".into(),
                    text: "hi there".into(),
                    speaker: Some(notetaker::Speaker::Cluster(0)),
                },
            ],
            screenshots: Vec::new(),
            my_thoughts: String::new(),
            summary: None,
        };
        app.active_note = Some(ActiveNotetaker {
            session_id: 99,
            started: Instant::now(),
            stopping: false,
            note,
            workers: None,
        });
        app.handle_state(Msg::NoteSpeakersRelabeled(
            99,
            vec![
                (1, notetaker::Speaker::Cluster(0)),
                (2, notetaker::Speaker::Cluster(1)),
            ],
        ));
        let segs = &app.active_note.as_ref().unwrap().note.segments;
        assert_eq!(segs[0].speaker, Some(notetaker::Speaker::Cluster(0)));
        assert_eq!(segs[1].speaker, Some(notetaker::Speaker::Cluster(1)));
    }
}
