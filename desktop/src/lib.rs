//! Cadence desktop: a menu-bar dictation app. Hold the global hotkey (or say "hey cadence" when wake word
//! is enabled) and talk; audio is resampled to 16 kHz, segmented at pauses, transcribed by the engine host
//! and pasted into the focused app.
//!
//! The UI is cpui (native, drawn on the CPU). cpui has no tray or global-shortcut support yet, so those come
//! from the standalone `tray-icon` and `global-hotkey` crates. Everything that touches them, AppKit or cpui
//! runs on the main thread in `App::update` / `App::ui`; worker threads only send a `Msg` and wake the app.

pub mod audio_out;
pub mod autostart;
pub mod capture;
pub mod commands;
pub mod dictionary;
pub mod engine;
pub mod history;
pub mod insert;
pub mod ipc;
pub mod mcp;
pub mod plugin_install;
#[cfg(unix)]
pub mod signals;
pub mod hotkey;
pub mod media;
pub mod modkey;
pub mod segment;
pub mod vad;
pub mod vocab;
pub mod wakeword;
mod settings;
mod view;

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
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{TrayIcon, TrayIconBuilder};

use cadence_notch::{Notch, Phase};
use commands::Command;
use engine::{EngineError, EngineManager, Entry};
use hotkey::Action;
use segment::Segmenter;
use settings::Settings;
use vad::{EndpointPipeline, SileroVad, TurnConfig, TurnEvent};
use wakeword::{WakeWordConfig, WakeWordDetector, WakeWordProfile};

pub const ENROLL_TAKES: usize = 5;

#[derive(Clone, Debug, PartialEq)]
pub enum CalibrationState {
    Idle,
    Preparing,
    Listening { done: usize, total: usize, hint: String },
    Saving,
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

enum Msg {
    Hotkey(bool),
    StopRecording,
    Menu(String),
    Engine { gen: u64, id: String, swap_from: Option<String>, result: Result<String, String> },
    /// Model download or host startup progress for engine `id`.
    Download { id: String, progress: Option<f32>, text: String },
    /// Pipeline download or non-fatal note, shown as the note.
    Note(Option<String>),
    StandbyStarted { gen: u64, initial_mic: Option<String>, result: Result<StandbyHandle, String> },
    CalibrationProgress(u64, CalibrationState),
    CalibrationDone(u64, Result<usize, String>),
    WakeTriggered,
    WakeTranscribing,
    DevicesChanged,
    Transcribed(Result<Last, String>),
    PasteFailed(String),
    RestoreClipboard { text: String, saved: insert::Saved },
    HideNotchMessage(u64),
}

enum DeadlineJob {
    RestoreClipboard { text: String, saved: insert::Saved },
    HideNotchMessage { gen: u64 },
}

struct DeadlineState {
    jobs: Vec<(Instant, DeadlineJob)>,
    waker: Option<Waker>,
    stop: bool,
}

/// Single persistent worker for delayed clipboard restores and notch-toast hides; flushed on quit.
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
                        DeadlineJob::RestoreClipboard { text, saved } => Msg::RestoreClipboard { text, saved },
                        DeadlineJob::HideNotchMessage { gen } => Msg::HideNotchMessage(gen),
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

    fn schedule_restore(&mut self, delay: Duration, text: String, saved: insert::Saved) {
        self.ensure_started();
        let (lock, cvar) = &*self.state;
        let mut st = lock.lock().unwrap();
        if !st.stop {
            st.jobs.push((Instant::now() + delay, DeadlineJob::RestoreClipboard { text, saved }));
            cvar.notify_one();
        }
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

    fn flush_and_stop(&mut self) {
        let mut restores = Vec::new();
        {
            let (lock, cvar) = &*self.state;
            let mut st = lock.lock().unwrap();
            st.stop = true;
            for (at, job) in st.jobs.drain(..) {
                if let DeadlineJob::RestoreClipboard { text, saved } = job {
                    restores.push((at, text, saved));
                }
            }
            cvar.notify_all();
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        restores.sort_by_key(|(at, _, _)| *at);
        for (_, text, saved) in restores {
            let _ = insert::restore(&text, saved);
        }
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
    engine_ready: Arc<AtomicBool>,
    language: Arc<Mutex<Option<String>>>,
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
    pub engines: Vec<String>,
    pub microphones: Vec<String>,
    pub engine: EngineState,
    pub listening: bool,
    pub transcribing: bool,
    pub note: Option<String>,
    pub last: Option<Last>,
    pub save_error: Option<String>,
    /// The settings view is capturing a new hotkey.
    pub capturing_hotkey: bool,
    pub copied_at: Option<Instant>,
    pub indicator: Option<Phase>,
    pub indicator_level: f32,
    pub wake_calibrated: bool,
    pub calibration: CalibrationState,
    pub startup_progress: Option<f32>,

    manager: Arc<EngineManager>,
    /// Counts engine starts; a start that a newer one replaced (say, mid-download) exits without swapping.
    starts: Arc<std::sync::atomic::AtomicU64>,
    live_engine: Option<String>,
    hotkey_error: Option<String>,
    profile_path: PathBuf,
    calibration_stop: Option<Arc<AtomicBool>>,
    calibration_gen: u64,
    reader: Option<capture::AudioReader>,
    stop_tx: Option<Sender<()>>,
    standby: Option<StandbyHandle>,
    standby_starting: bool,
    standby_gen: u64,
    pressed_at: Option<Instant>,
    last_inserted: Option<String>,
    notch_msg_gen: u64,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    waker: Option<Waker>,
    started: bool,
    tray: Option<TrayIcon>,
    last_tray: Option<(&'static str, &'static str)>,
    hotkeys: Option<GlobalHotKeyManager>,
    hotkey: Option<HotKey>,
    notch: Rc<RefCell<Option<Notch>>>,
    #[cfg(target_os = "macos")]
    meter_timer: Option<mac_timer::MeterTimer>,
    deadline: DeadlineWorker,
}

impl Cadence {
    pub fn new() -> Self {
        let dir = config_dir();
        let settings_path = dir.join("settings.json");
        let profile_path = dir.join("wakeword_profile.json");
        let wake_calibrated = profile_path.exists();
        let (tx, rx) = channel();
        let engines: Vec<String> = runnable_engines().iter().map(|e| e.id.clone()).collect();
        let mut settings = Settings::load(&settings_path);
        settings.engine = resolve_engine(&settings.engine, &Settings::default().engine, &engines);
        let deadline = DeadlineWorker::new(tx.clone());
        Self {
            settings,
            settings_path,
            engines,
            microphones: capture::devices(),
            engine: EngineState::Starting,
            listening: false,
            transcribing: false,
            note: None,
            last: None,
            save_error: None,
            capturing_hotkey: false,
            copied_at: None,
            indicator: None,
            indicator_level: 0.0,
            wake_calibrated,
            calibration: CalibrationState::Idle,
            startup_progress: None,
            manager: Arc::new(EngineManager::new(None, Duration::from_secs(120))),
            starts: Arc::default(),
            live_engine: None,
            hotkey_error: None,
            profile_path,
            calibration_stop: None,
            calibration_gen: 0,
            reader: None,
            stop_tx: None,
            standby: None,
            standby_starting: false,
            standby_gen: 0,
            pressed_at: None,
            last_inserted: None,
            notch_msg_gen: 0,
            tx,
            rx,
            waker: None,
            started: false,
            tray: None,
            last_tray: None,
            hotkeys: None,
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
        GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| send(Msg::Hotkey(e.state == HotKeyState::Pressed))));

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
        let accelerator = self.settings.hotkey.clone();
        if let Err(e) = self.register_hotkey(&accelerator) {
            self.hotkey_error = Some(e.clone());
            self.note = Some(e);
        }
        self.start_engine();
        if self.settings.wake_word {
            self.start_standby();
        }
        app.open_window(Window::MAIN, window_options());
    }

    fn register_hotkey(&mut self, accelerator: &str) -> Result<(), String> {
        let manager = self.hotkeys.as_ref().ok_or("global hotkeys unavailable")?;
        let key = HotKey::from_str(accelerator).map_err(|e| format!("{accelerator}: {e}"))?;
        if let Some(old) = self.hotkey.take() {
            let _ = manager.unregister(old);
        }
        manager.register(key).map_err(|e| format!("{accelerator}: {e}"))?;
        self.hotkey = Some(key);
        self.hotkey_error = None;
        Ok(())
    }

    /// Starts (or swaps to) the configured engine host in the background.
    pub fn start_engine(&mut self) {
        self.launch_engine(None);
    }

    fn launch_engine(&mut self, swap_from: Option<String>) {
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
            let p = paths();
            let result = (|| {
                let entry = runnable_engines()
                    .iter()
                    .find(|e| e.id == id)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("engine {id:?} is not available on this computer"))?;
                let mut last = None;
                entry.ensure_model(&p.models, |done, total| {
                    let mb = |b: u64| b / 1_000_000;
                    if last.replace(mb(done)) != Some(mb(done)) {
                        let progress = (total > 0).then(|| (done as f32 / total as f32).clamp(0.0, 1.0));
                        let text = format!("downloading the model: {} of {} MB", mb(done), mb(total));
                        send(Msg::Download { id: id.clone(), progress, text });
                    }
                })?;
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
                anyhow::Ok(Some(info["id"].as_str().unwrap_or(&id).to_string()))
            })();
            match result {
                Ok(None) => {}
                Ok(Some(ready_id)) => send(Msg::Engine { gen: me, id, swap_from, result: Ok(ready_id) }),
                Err(e) => send(Msg::Engine { gen: me, id, swap_from, result: Err(format!("{e:#}")) }),
            }
        });
    }

    fn start_standby(&mut self) {
        if self.standby.is_some() || self.standby_starting {
            return;
        }
        self.standby_starting = true;
        self.standby_gen += 1;
        let gen = self.standby_gen;
        let mic = self.settings.microphone.clone();
        let initial_mic = mic.clone();
        let lang = self.settings.language.clone();
        let engine_is_ready = matches!(self.engine, EngineState::Ready(_));
        let profile_path = self.profile_path.clone();
        let manager = self.manager.clone();
        let send = self.send();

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
                let endpointer = EndpointPipeline::load(&pp.silero_vad, &pp.smart_turn, TurnConfig::default())?;
                Ok((detector, endpointer))
            })
            .and_then(|(detector, endpointer)| {
                let stop = Arc::new(AtomicBool::new(false));
                let paused = Arc::new(AtomicBool::new(false));
                let hands_free_stop = Arc::new(AtomicBool::new(false));
                let engine_ready = Arc::new(AtomicBool::new(engine_is_ready));
                let language = Arc::new(Mutex::new(lang));
                let (chunk_tx, chunk_rx) = channel::<Vec<f32>>();
                let send_dev = send_worker.clone();
                let bus = Arc::new(capture::AudioBus::start(
                    mic.as_deref(),
                    move |samples| {
                        let _ = chunk_tx.send(samples.to_vec());
                    },
                    move || send_dev(Msg::DevicesChanged),
                )?);

                let (bus_w, stop_w, paused_w, hf_w, er_w, lang_w) = (
                    bus.clone(),
                    stop.clone(),
                    paused.clone(),
                    hands_free_stop.clone(),
                    engine_ready.clone(),
                    language.clone(),
                );
                let worker = std::thread::spawn(move || {
                    run_standby(bus_w, chunk_rx, detector, endpointer, manager, stop_w, paused_w, hf_w, er_w, lang_w, send_worker);
                });
                Ok(StandbyHandle { stop, paused, hands_free_stop, engine_ready, language, bus, worker: Some(worker) })
            });
            send(Msg::StandbyStarted { gen, initial_mic, result: res.map_err(|e| format!("{e:#}")) });
        });
    }

    fn stop_standby(&mut self) {
        self.standby_starting = false;
        self.standby_gen += 1;
        if let Some(h) = self.standby.take() {
            // Drop on a worker thread so joining AudioBus backoff never stalls the UI thread.
            std::thread::spawn(move || drop(h));
        }
        if self.listening && self.stop_tx.is_none() {
            self.listening = false;
            self.hide_indicator();
        }
    }

    pub fn start_calibration(&mut self) {
        if self.calibration != CalibrationState::Idle || self.listening || self.transcribing {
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
        let profile_path = self.profile_path.clone();
        let send = self.send();

        std::thread::spawn(move || {
            let p = paths();
            let mut last = None;
            let res = (|| -> anyhow::Result<usize> {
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
                let mut hint = "say \"hey cadence\" clearly…".to_string();
                while takes.len() < ENROLL_TAKES && !stop.load(Ordering::Relaxed) {
                    send(Msg::CalibrationProgress(gen, CalibrationState::Listening {
                        done: takes.len(),
                        total: ENROLL_TAKES,
                        hint: hint.clone(),
                    }));
                    let _ = rec.drain_16k();
                    if let Some(take) = capture_calibration_take(&rec, &mut vad, &stop)? {
                        takes.push(take);
                        hint = "nice — say \"hey cadence\" again…".to_string();
                    } else {
                        hint = "didn't catch that — say \"hey cadence\" again…".to_string();
                    }
                }
                let _ = rec.finish();
                if stop.load(Ordering::Relaxed) {
                    anyhow::bail!("cancelled");
                }
                send(Msg::CalibrationProgress(gen, CalibrationState::Saving));
                let profile = extractor.enroll_from_takes("hey cadence", &takes)?;
                profile.save(&profile_path)?;
                Ok(profile.prototypes.len())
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
        let _ = std::fs::remove_file(&self.profile_path);
        self.wake_calibrated = false;
        if self.settings.wake_word {
            self.stop_standby();
            self.start_standby();
        }
    }

    /// Applies a settings change at once and saves it; a rejected hotkey keeps the old one.
    pub fn apply(&mut self, new: Settings) {
        self.save_error = None;
        if new.hotkey != self.settings.hotkey {
            let old = self.settings.hotkey.clone();
            if let Err(e) = self.register_hotkey(&new.hotkey) {
                let _ = self.register_hotkey(&old);
                self.save_error = Some(format!("can't use that shortcut ({e})"));
                return;
            }
        }
        let old_engine = self.settings.engine.clone();
        let engine_changed = new.engine != old_engine;
        let mic_changed = new.microphone != self.settings.microphone;
        let lang_changed = new.language != self.settings.language;
        let wake_changed = new.wake_word != self.settings.wake_word;

        if let Err(e) = new.save(&self.settings_path) {
            self.save_error = Some(format!("couldn't save settings: {e}"));
        }
        self.settings = new;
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
        }
        if wake_changed {
            if self.settings.wake_word {
                self.start_standby();
            } else {
                self.stop_standby();
            }
        }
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

    /// Stops an active dictation session (called from hotkey stop, macOS notch stop, or floating pill stop).
    pub fn stop_dictation(&mut self) {
        if !self.listening {
            return;
        }
        self.listening = false;
        self.stop_meter();
        self.reader = None;
        if let Some(tx) = self.stop_tx.take() {
            self.transcribing = true;
            self.show_indicator(Phase::Transcribing);
            let _ = tx.send(());
        } else if let Some(s) = &self.standby {
            s.hands_free_stop.store(true, Ordering::Relaxed);
            self.transcribing = true;
            self.show_indicator(Phase::Transcribing);
        }
    }

    fn start_dictation(&mut self) {
        if !matches!(self.engine, EngineState::Ready(_)) {
            self.note = Some("engine is not ready yet".into());
            self.notch_message("Engine not ready");
            return;
        }
        if self.listening || self.transcribing || self.calibration != CalibrationState::Idle {
            return;
        }
        if let Some(s) = &self.standby {
            s.set_paused(true);
        }
        match capture::start(self.settings.microphone.as_deref()) {
            Ok(rec) => {
                self.note = self.hotkey_error.clone();
                let reader = rec.reader();
                #[cfg(target_os = "macos")]
                let rms_bits = reader.rms_bits();
                self.reader = Some(reader);
                self.listening = true;
                self.show_indicator(Phase::Recording);
                #[cfg(target_os = "macos")]
                self.start_meter(rms_bits);
                #[cfg(not(target_os = "macos"))]
                self.start_meter();
                let mgr = self.manager.clone();
                std::thread::spawn(move || mgr.warm());
                let (stop_tx, stop_rx) = channel();
                self.stop_tx = Some(stop_tx);
                let (language, manager, send) = (self.settings.language.clone(), self.manager.clone(), self.send());
                std::thread::spawn(move || run_utterance(rec, stop_rx, language, manager, send));
            }
            Err(e) => {
                if let Some(s) = &self.standby {
                    s.set_paused(false);
                }
                self.note = Some(format!("microphone: {e:#}"));
                self.notch_message("Microphone unavailable");
            }
        }
    }

    fn on_hotkey(&mut self, pressed: bool) {
        if self.capturing_hotkey {
            return;
        }
        let held = self.pressed_at.map(|t| t.elapsed()).unwrap_or_default();
        if pressed {
            self.pressed_at = Some(Instant::now());
        }
        match hotkey::on_key(self.settings.mode, self.listening, pressed, held) {
            Some(Action::Start) => self.start_dictation(),
            Some(Action::Stop) => self.stop_dictation(),
            None => {}
        }
    }

    fn handle_command(&mut self, cmd: Command, last: &mut Last) {
        let label = commands::label(&cmd);
        match cmd {
            Command::StopListening => {
                self.note = None;
                if self.settings.wake_word {
                    let mut next = self.settings.clone();
                    next.wake_word = false;
                    self.apply(next);
                }
                last.text = label;
            }
            Command::SwitchLanguage(lang) => {
                let mut next = self.settings.clone();
                next.language = lang;
                self.apply(next);
                last.text = label;
            }
            other => match insert::execute_command(&other, self.last_inserted.as_deref()) {
                Ok(outcome) => {
                    if let Some(updated) = outcome.updated_last_text {
                        self.last_inserted = if updated.is_empty() { None } else { Some(updated) };
                    }
                    if let Some((text, saved)) = outcome.clipboard_restore {
                        self.deadline.schedule_restore(insert::RESTORE_DELAY, text, saved);
                    }
                    last.text = label;
                }
                Err(e) => {
                    self.note = Some(format!("couldn't run command: {e:#}"));
                    self.notch_message("Couldn't run command");
                }
            },
        }
    }

    fn handle(&mut self, msg: Msg, app: &mut AppControl<'_>) {
        match msg {
            Msg::Menu(id) if id == "quit" => {
                self.stop_meter();
                self.deadline.flush_and_stop();
                app.quit();
            }
            Msg::Menu(_) => {
                self.microphones = capture::devices();
                app.open_window(Window::MAIN, window_options());
                app.focus_window(Window::MAIN);
                #[cfg(target_os = "macos")]
                bring_to_front();
            }
            other => self.handle_state(other),
        }
    }

    fn handle_state(&mut self, msg: Msg) {
        match msg {
            Msg::Menu(_) => {}
            Msg::Hotkey(pressed) => self.on_hotkey(pressed),
            Msg::StopRecording => self.stop_dictation(),
            Msg::DevicesChanged => self.microphones = capture::devices(),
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
                        h.set_paused(self.listening || self.transcribing || self.calibration != CalibrationState::Idle);
                        if self.settings.microphone != initial_mic {
                            h.bus.set_device(self.settings.microphone.as_deref());
                        }
                        *h.language.lock().unwrap() = self.settings.language.clone();
                        self.standby = Some(h);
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
                match res {
                    Ok(_) => {
                        self.note = self.hotkey_error.clone();
                        self.wake_calibrated = true;
                        if was_active {
                            if !self.settings.wake_word {
                                let mut next = self.settings.clone();
                                next.wake_word = true;
                                self.apply(next);
                            } else {
                                self.stop_standby();
                                self.start_standby();
                            }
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
            Msg::WakeTriggered => {
                if !self.listening && !self.transcribing && self.calibration == CalibrationState::Idle && matches!(self.engine, EngineState::Ready(_)) {
                    self.note = self.hotkey_error.clone();
                    self.listening = true;
                    self.show_indicator(Phase::Recording);
                    #[cfg(target_os = "macos")]
                    if let Some(s) = &self.standby {
                        self.start_meter(s.bus.rms_bits());
                    }
                    #[cfg(not(target_os = "macos"))]
                    self.start_meter();
                    let mgr = self.manager.clone();
                    std::thread::spawn(move || mgr.warm());
                }
            }
            Msg::WakeTranscribing => {
                self.listening = false;
                self.stop_meter();
                self.transcribing = true;
                self.show_indicator(Phase::Transcribing);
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
                                .or(swap_from.filter(|_| self.live_engine.is_some()));
                            if let Some(prev) = live {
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
                                self.engine = EngineState::Failed(e);
                            }
                        }
                    }
                }
            }
            Msg::Transcribed(result) => {
                self.listening = false;
                self.transcribing = false;
                self.stop_tx = None;
                self.reader = None;
                self.stop_meter();
                if let Some(s) = &self.standby {
                    s.set_paused(false);
                }
                match result {
                    Ok(mut last) => {
                        eprintln!("cadence_metric {}", serde_json::to_string(&last).unwrap_or_default());
                        self.hide_indicator();
                        let text = last.text.clone();
                        if self.settings.commands {
                            if let Some(cmd) = commands::parse(&text) {
                                self.handle_command(cmd, &mut last);
                                self.last = Some(last);
                                return;
                            }
                        }
                        self.last = Some(last);
                        // The keystroke on this (main) thread; the clipboard restore waits on the deadline worker.
                        match insert::paste(&text) {
                            Ok(Some(saved)) => {
                                self.last_inserted = Some(text.clone());
                                self.deadline.schedule_restore(insert::RESTORE_DELAY, text, saved);
                            }
                            Ok(None) => {}
                            Err(e) => self.handle_state(Msg::PasteFailed(format!("{e:#}"))),
                        }
                    }
                    Err(e) => {
                        self.note = Some(format!("transcription failed: {e}"));
                        self.notch_message("Transcription failed");
                    }
                }
            }
            Msg::PasteFailed(e) => {
                self.note = Some(format!("couldn't paste: {e}"));
                self.notch_message("Couldn't paste the text");
            }
            Msg::RestoreClipboard { text, saved } => {
                let _ = insert::restore(&text, saved);
            }
            Msg::HideNotchMessage(gen) => {
                if self.should_hide_notch_message(gen, self.indicator.as_ref()) {
                    self.hide_indicator();
                }
            }
        }
    }

    fn sync_tray_and_pill(&mut self, app: &mut AppControl<'_>) {
        let tip = self.tray_tip();
        let title = if self.listening { "●" } else { "" };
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
        match (&self.engine, self.listening, self.transcribing) {
            (_, true, _) => "Cadence: listening",
            (_, _, true) => "Cadence: transcribing",
            (EngineState::Ready(_), ..) => "Cadence: ready",
            (EngineState::Starting, ..) => "Cadence: starting",
            (EngineState::Failed(_), ..) => "Cadence: engine stopped",
        }
    }
}

impl Default for Cadence {
    fn default() -> Self {
        Self::new()
    }
}

fn transcribe_with_restart(manager: &EngineManager, audio: &[f32], language: Option<&str>) -> anyhow::Result<serde_json::Value> {
    match manager.transcribe(audio, language) {
        Ok(v) => Ok(v),
        Err(EngineError::Died(_)) => {
            manager.restart()?;
            Ok(manager.transcribe(audio, language)?)
        }
        Err(e) => Err(e.into()),
    }
}

/// Runs off the main thread: polls 16 kHz audio, segments at pauses while speaking, then finishes tail.
fn run_utterance(
    rec: capture::Recording,
    stop_rx: Receiver<()>,
    language: Option<String>,
    manager: Arc<EngineManager>,
    send: impl Fn(Msg),
) {
    let mut segmenter = Segmenter::new();
    let mut streamed = Vec::new();
    let mut consumed = 0usize;
    let mut texts: Vec<String> = Vec::new();
    let mut engine_ms = 0.0f64;
    let mut segments = 0usize;

    loop {
        match stop_rx.recv_timeout(Duration::from_millis(40)) {
            Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                let chunk = rec.drain_16k();
                if chunk.is_empty() {
                    continue;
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
                            send(Msg::Transcribed(Err(format!("{e:#}"))));
                            return;
                        }
                    }
                }
            }
        }
    }

    let stopped = Instant::now();
    let tail = rec.wait_for_quiet(Duration::from_millis(400));
    let result = rec.finish().and_then(|tail_audio| {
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
        Ok(Last {
            text,
            audio_s,
            engine_ms,
            stop_to_text_ms: stopped.elapsed().as_secs_f64() * 1000.0,
            tail_ms: tail.as_secs_f64() * 1000.0,
            segments: segments.max(1),
        })
    });
    send(Msg::Transcribed(result.map_err(|e| format!("{e:#}"))));
}

#[allow(clippy::too_many_arguments)]
fn run_standby(
    _bus: Arc<capture::AudioBus>,
    rx: Receiver<Vec<f32>>,
    mut detector: WakeWordDetector,
    mut endpointer: EndpointPipeline,
    manager: Arc<EngineManager>,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    hands_free_stop: Arc<AtomicBool>,
    engine_ready: Arc<AtomicBool>,
    language: Arc<Mutex<Option<String>>>,
    send: impl Fn(Msg),
) {
    const MAX_HF_SAMPLES: usize = 60 * capture::SR as usize;
    let mut active = false;
    let mut was_paused = false;
    let mut segmenter = Segmenter::new();
    let mut audio = Vec::new();
    let mut prev_cut = 0usize;
    let mut texts: Vec<String> = Vec::new();
    let mut engine_ms = 0.0f64;
    let mut segments = 0usize;

    while !stop.load(Ordering::Relaxed) {
        let Ok(chunk) = rx.recv_timeout(Duration::from_millis(50)) else {
            if active && hands_free_stop.swap(false, Ordering::Relaxed) {
                finish_hands_free(&mut active, &mut detector, &mut endpointer, &manager, &language, &audio, prev_cut, &mut texts, engine_ms, segments, &send);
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
                audio.clear();
                segmenter = Segmenter::new();
                prev_cut = 0;
                texts.clear();
                engine_ms = 0.0;
                segments = 0;
                endpointer.reset();
                send(Msg::WakeTriggered);
            }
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
                    send(Msg::Transcribed(Err(format!("{e:#}"))));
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
                send(Msg::Transcribed(Err(format!("endpointer: {e:#}"))));
                while rx.try_recv().is_ok() {}
                continue;
            }
        };
        if manual_stop || max_cap || ended {
            if !manual_stop {
                send(Msg::WakeTranscribing);
            }
            finish_hands_free(&mut active, &mut detector, &mut endpointer, &manager, &language, &audio, prev_cut, &mut texts, engine_ms, segments, &send);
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
        Ok(Last {
            text,
            audio_s: audio.len() as f64 / capture::SR as f64,
            engine_ms,
            stop_to_text_ms: stopped.elapsed().as_secs_f64() * 1000.0,
            tail_ms: 0.0,
            segments: segments.max(1),
        })
    })();
    *active = false;
    detector.reset();
    endpointer.reset();
    send(Msg::Transcribed(result.map_err(|e: anyhow::Error| format!("{e:#}"))));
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
        while let Ok(msg) = self.rx.try_recv() {
            self.handle(msg, app);
        }
        self.sync_tray_and_pill(app);
        // Overridden, so closing the window leaves the app running in the menu bar.
    }
}

fn window_options() -> Options {
    view::options(Options::new("Cadence").size(520, 660).resizable(false).centered())
}

#[cfg(not(target_os = "macos"))]
fn pill_options() -> Options {
    view::options(
        Options::new("Cadence")
            .size(220, 36)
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

pub fn run() -> Result<(), cpui::Error> {
    cpui::run_in_background(window_options(), Cadence::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_ignored_while_capturing_and_blocked_when_not_ready_or_transcribing() {
        let mut app = Cadence::new();
        app.engine = EngineState::Ready("nano-q4".into());

        // While recording a new shortcut in settings, global hotkey presses are ignored.
        app.capturing_hotkey = true;
        app.on_hotkey(true);
        assert!(!app.listening);
        assert!(app.note.is_none());
        app.capturing_hotkey = false;

        // When engine is not ready, hotkey press sets a note and does not start listening.
        app.engine = EngineState::Starting;
        app.on_hotkey(true);
        assert!(!app.listening);
        assert_eq!(app.note.as_deref(), Some("engine is not ready yet"));

        // When transcribing an earlier utterance, a new hotkey start is ignored.
        app.note = None;
        app.engine = EngineState::Ready("nano-q4".into());
        app.transcribing = true;
        app.on_hotkey(true);
        assert!(!app.listening);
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
        let (tx, _rx) = channel();
        app.listening = true;
        app.transcribing = true;
        app.stop_tx = Some(tx);
        app.indicator = Some(Phase::Recording);

        app.handle_state(Msg::Transcribed(Err("host crashed".into())));
        assert!(!app.listening);
        assert!(!app.transcribing);
        assert!(app.stop_tx.is_none());
        assert!(app.reader.is_none());
        assert_eq!(app.indicator, Some(Phase::Message("Transcription failed".into())));
        assert_eq!(app.note.as_deref(), Some("transcription failed: host crashed"));
    }

    #[test]
    fn calibration_blocks_ptt_and_ignores_stale_generation() {
        let mut app = Cadence::new();
        app.engine = EngineState::Ready("nano-q4".into());
        app.calibration = CalibrationState::Preparing;
        app.calibration_gen = 1;
        app.start_dictation();
        assert!(!app.listening);

        app.cancel_calibration();
        assert_eq!(app.calibration, CalibrationState::Idle);
        assert_eq!(app.calibration_gen, 2);

        app.handle_state(Msg::CalibrationDone(1, Ok(5)));
        assert!(!app.wake_calibrated);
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
}
