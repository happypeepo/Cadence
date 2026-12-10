//! Cadence desktop: a menu-bar dictation app. Hold the global hotkey (or say "hey cadence" when wake word
//! is enabled) and talk; audio is resampled to 16 kHz, segmented at pauses, transcribed by the engine host
//! and pasted into the focused app.
//!
//! The UI is cpui (native, drawn on the CPU). cpui has no tray or global-shortcut support yet, so those come
//! from the standalone `tray-icon` and `global-hotkey` crates. Everything that touches them, AppKit or cpui
//! runs on the main thread in `App::update` / `App::ui`; worker threads only send a `Msg` and wake the app.

pub mod capture;
pub mod commands;
pub mod engine;
pub mod insert;
pub mod hotkey;
pub mod segment;
pub mod vad;
pub mod wakeword;
mod settings;
mod view;

use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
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
use vad::{EndpointPipeline, TurnConfig, TurnEvent};
use wakeword::{WakeWordConfig, WakeWordDetector};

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
fn paths() -> Paths {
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
}

/// Engines this build can run, in manifest order.
fn runnable_engines() -> Vec<Entry> {
    engine::manifest(&paths().manifest).map(|m| m.into_iter().filter(|e| e.runs_here()).collect()).unwrap_or_default()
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
    Engine { id: String, swap_from: Option<String>, result: Result<String, String> },
    /// Model download progress for engine `id`.
    Download { id: String, text: String },
    /// Pipeline download or non-fatal note, shown as the note.
    Note(Option<String>),
    StandbyStarted(Result<StandbyHandle, String>),
    WakeTriggered,
    WakeTranscribing,
    DevicesChanged,
    Transcribed(Result<Last, String>),
    PasteFailed(String),
    Meter,
    HideNotchMessage(u64),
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

    manager: Arc<EngineManager>,
    /// Counts engine starts; a start that a newer one replaced (say, mid-download) exits without swapping.
    starts: Arc<std::sync::atomic::AtomicU64>,
    reader: Option<capture::AudioReader>,
    stop_tx: Option<Sender<()>>,
    standby: Option<StandbyHandle>,
    standby_starting: bool,
    metering: Arc<AtomicBool>,
    pressed_at: Option<Instant>,
    last_inserted: Option<String>,
    notch_msg_gen: u64,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    waker: Option<Waker>,
    started: bool,
    tray: Option<TrayIcon>,
    hotkeys: Option<GlobalHotKeyManager>,
    hotkey: Option<HotKey>,
    notch: Option<Notch>,
}

impl Cadence {
    pub fn new() -> Self {
        let settings_path = config_dir().join("settings.json");
        let (tx, rx) = channel();
        Self {
            settings: Settings::load(&settings_path),
            settings_path,
            engines: runnable_engines().into_iter().map(|e| e.id).collect(),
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
            manager: Arc::new(EngineManager::new(None, Duration::from_secs(120))),
            starts: Arc::default(),
            reader: None,
            stop_tx: None,
            standby: None,
            standby_starting: false,
            metering: Arc::default(),
            pressed_at: None,
            last_inserted: None,
            notch_msg_gen: 0,
            tx,
            rx,
            waker: None,
            started: false,
            tray: None,
            hotkeys: None,
            hotkey: None,
            notch: None,
        }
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
        self.waker = Some(app.waker());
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
        Ok(())
    }

    /// Starts (or swaps to) the configured engine host in the background.
    pub fn start_engine(&mut self) {
        self.launch_engine(None);
    }

    fn launch_engine(&mut self, swap_from: Option<String>) {
        if swap_from.is_none() {
            self.engine = EngineState::Starting;
        }
        if let Some(s) = &self.standby {
            s.engine_ready.store(false, Ordering::Relaxed);
        }
        let (id, manager, send) = (self.settings.engine.clone(), self.manager.clone(), self.send());
        let (starts, me) = (self.starts.clone(), self.starts.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1);
        let is_swap = swap_from.is_some();
        std::thread::spawn(move || {
            let p = paths();
            let result = (|| {
                let entry = runnable_engines()
                    .into_iter()
                    .find(|e| e.id == id)
                    .ok_or_else(|| anyhow::anyhow!("engine {id:?} is not available on this computer"))?;
                let mut last = None;
                entry.ensure_model(&p.models, |done, total| {
                    let mb = |b: u64| b / 1_000_000;
                    if last.replace(mb(done)) != Some(mb(done)) {
                        let text = format!("downloading the model: {} of {} MB", mb(done), mb(total));
                        send(Msg::Download { id: id.clone(), text });
                    }
                })?;
                if starts.load(std::sync::atomic::Ordering::SeqCst) != me {
                    return anyhow::Ok(id.clone());
                }
                let info = if is_swap {
                    manager.swap(&entry, &p.models, &p.hosts)?
                } else {
                    manager.start(&entry, &p.models, &p.hosts)?
                };
                anyhow::Ok(info["id"].as_str().unwrap_or(&id).to_string())
            })();
            send(Msg::Engine { id, swap_from, result: result.map_err(|e| format!("{e:#}")) });
        });
    }

    fn start_standby(&mut self) {
        if self.standby.is_some() || self.standby_starting {
            return;
        }
        self.standby_starting = true;
        let mic = self.settings.microphone.clone();
        let lang = self.settings.language.clone();
        let engine_is_ready = matches!(self.engine, EngineState::Ready(_));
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
                let detector = WakeWordDetector::load(&pp.mel, &pp.emb, &pp.wake_word, WakeWordConfig::default())?;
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
            send(Msg::StandbyStarted(res.map_err(|e| format!("{e:#}"))));
        });
    }

    fn stop_standby(&mut self) {
        self.standby_starting = false;
        self.standby = None;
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
        if self.notch.is_none() {
            let send = self.send();
            self.notch = Notch::new_with_stop(Some(Arc::new(move || send(Msg::StopRecording))));
        }
    }

    fn show_indicator(&mut self, phase: Phase) {
        self.indicator = Some(phase.clone());
        self.ensure_notch();
        if let Some(n) = self.notch.as_mut() {
            n.show(phase);
        }
    }

    fn hide_indicator(&mut self) {
        self.indicator = None;
        self.indicator_level = 0.0;
        if let Some(n) = self.notch.as_mut() {
            n.hide();
        }
    }

    fn notch_message(&mut self, text: &str) {
        self.notch_msg_gen += 1;
        let gen = self.notch_msg_gen;
        self.show_indicator(Phase::Message(text.to_string()));
        let send = self.send();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(2500));
            send(Msg::HideNotchMessage(gen));
        });
    }

    fn should_hide_notch_message(&self, gen: u64, phase: Option<&Phase>) -> bool {
        gen == self.notch_msg_gen && matches!(phase, Some(Phase::Message(_)))
    }

    fn spawn_meter(&self) {
        self.metering.store(true, Ordering::Relaxed);
        let (on, send) = (self.metering.clone(), self.send());
        std::thread::spawn(move || {
            while on.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(50));
                send(Msg::Meter);
            }
        });
    }

    /// Stops an active dictation session (called from hotkey stop, macOS notch stop, or floating pill stop).
    pub fn stop_dictation(&mut self) {
        if !self.listening {
            return;
        }
        self.listening = false;
        self.metering.store(false, Ordering::Relaxed);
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
        if self.listening || self.transcribing {
            return;
        }
        if let Some(s) = &self.standby {
            s.paused.store(true, Ordering::Relaxed);
        }
        match capture::start(self.settings.microphone.as_deref()) {
            Ok(rec) => {
                self.note = None;
                self.reader = Some(rec.reader());
                self.listening = true;
                self.show_indicator(Phase::Recording);
                self.spawn_meter();
                let (stop_tx, stop_rx) = channel();
                self.stop_tx = Some(stop_tx);
                let (language, manager, send) = (self.settings.language.clone(), self.manager.clone(), self.send());
                std::thread::spawn(move || run_utterance(rec, stop_rx, language, manager, send));
            }
            Err(e) => {
                if let Some(s) = &self.standby {
                    s.paused.store(false, Ordering::Relaxed);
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
                        std::thread::spawn(move || {
                            std::thread::sleep(insert::RESTORE_DELAY);
                            let _ = insert::restore(&text, saved);
                        });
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
            Msg::Hotkey(pressed) => self.on_hotkey(pressed),
            Msg::StopRecording => self.stop_dictation(),
            Msg::Menu(id) if id == "quit" => app.quit(),
            Msg::Menu(_) => {
                self.microphones = capture::devices();
                app.open_window(Window::MAIN, window_options());
                app.focus_window(Window::MAIN);
                #[cfg(target_os = "macos")]
                bring_to_front();
            }
            Msg::DevicesChanged => self.microphones = capture::devices(),
            Msg::Note(note) => self.note = note,
            // a download for an engine the user has since switched away from keeps going but stays quiet
            Msg::Download { id, text } => if id == self.settings.engine { self.note = Some(text); },
            Msg::StandbyStarted(res) => {
                self.standby_starting = false;
                self.note = None;
                match res {
                    Ok(h) => {
                        if self.settings.wake_word {
                            h.engine_ready.store(matches!(self.engine, EngineState::Ready(_)), Ordering::Relaxed);
                            self.standby = Some(h);
                        }
                    }
                    Err(e) => {
                        self.note = Some(format!("wake word unavailable: {e}"));
                        let mut next = self.settings.clone();
                        next.wake_word = false;
                        self.apply(next);
                    }
                }
            }
            Msg::WakeTriggered => {
                if !self.listening && !self.transcribing && matches!(self.engine, EngineState::Ready(_)) {
                    self.note = None;
                    self.listening = true;
                    self.show_indicator(Phase::Recording);
                    self.spawn_meter();
                }
            }
            Msg::WakeTranscribing => {
                self.listening = false;
                self.metering.store(false, Ordering::Relaxed);
                self.transcribing = true;
                self.show_indicator(Phase::Transcribing);
            }
            Msg::Engine { id, swap_from, result } => {
                if id == self.settings.engine {
                    self.note = None;
                    match result {
                        Ok(ready_id) => {
                            self.engine = EngineState::Ready(ready_id);
                            if let Some(s) = &self.standby {
                                s.engine_ready.store(true, Ordering::Relaxed);
                            }
                        }
                        Err(e) => {
                            if let Some(prev) = swap_from {
                                // Hot-swap failed: keep old engine running and revert setting.
                                self.save_error = Some(format!("couldn't switch engine: {e}"));
                                self.settings.engine = prev.clone();
                                let _ = self.settings.save(&self.settings_path);
                                self.engine = EngineState::Ready(prev);
                                if let Some(s) = &self.standby {
                                    s.engine_ready.store(true, Ordering::Relaxed);
                                }
                            } else {
                                self.engine = EngineState::Failed(e);
                            }
                        }
                    }
                }
            }
            Msg::Transcribed(result) => {
                self.transcribing = false;
                if let Some(s) = &self.standby {
                    s.paused.store(false, Ordering::Relaxed);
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
                                self.sync_tray_and_pill(app);
                                return;
                            }
                        }
                        self.last = Some(last);
                        // The keystroke on this (main) thread; the clipboard restore waits on a worker.
                        match insert::paste(&text) {
                            Ok(Some(saved)) => {
                                self.last_inserted = Some(text.clone());
                                std::thread::spawn(move || {
                                    std::thread::sleep(insert::RESTORE_DELAY);
                                    let _ = insert::restore(&text, saved);
                                });
                            }
                            Ok(None) => {}
                            Err(e) => self.handle(Msg::PasteFailed(format!("{e:#}")), app),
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
            Msg::Meter => {
                let rms = self.reader.as_ref().map(|r| r.rms()).or_else(|| self.standby.as_ref().map(|s| s.bus.rms()));
                if let Some(rms) = rms {
                    self.indicator_level = rms;
                    if let Some(n) = self.notch.as_mut() {
                        n.set_level(cadence_notch::level_from_rms(rms));
                    }
                }
            }
            Msg::HideNotchMessage(gen) => {
                if self.should_hide_notch_message(gen, self.indicator.as_ref()) {
                    self.hide_indicator();
                }
            }
        }
        self.sync_tray_and_pill(app);
    }

    fn sync_tray_and_pill(&self, app: &mut AppControl<'_>) {
        if let Some(tray) = &self.tray {
            let _ = tray.set_tooltip(Some(self.tray_tip()));
            #[cfg(target_os = "macos")]
            tray.set_title(Some(if self.listening { "●" } else { "" }));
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
    let mut prev_cut = 0usize;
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
                    match transcribe_with_restart(&manager, &streamed[prev_cut..cut], language.as_deref()) {
                        Ok(t) => {
                            engine_ms += t["latency_s"].as_f64().unwrap_or(0.0) * 1000.0;
                            texts.push(t["text"].as_str().unwrap_or_default().to_string());
                            prev_cut = cut;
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
    let result = rec.finish().and_then(|audio| {
        let audio_s = audio.len() as f64 / capture::SR as f64;
        if prev_cut < audio.len() {
            let t = transcribe_with_restart(&manager, &audio[prev_cut..], language.as_deref())?;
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
    bus: Arc<capture::AudioBus>,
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
    const PRE_ROLL_KEEP: usize = 3200; // 200 ms tail after wake trigger to avoid clipping the first word
    let mut active = false;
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
            }
            continue;
        };
        if paused.load(Ordering::Relaxed) {
            if active {
                active = false;
                audio.clear();
            }
            detector.reset();
            endpointer.reset();
            continue;
        }
        if !active {
            if !engine_ready.load(Ordering::Relaxed) {
                continue;
            }
            if let Ok(Some(_score)) = detector.push(&chunk) {
                active = true;
                hands_free_stop.store(false, Ordering::Relaxed);
                audio.clear();
                let pre = bus.pre_roll();
                let keep_from = pre.len().saturating_sub(PRE_ROLL_KEEP);
                audio.extend_from_slice(&pre[keep_from..]);
                segmenter = Segmenter::new();
                prev_cut = 0;
                texts.clear();
                engine_ms = 0.0;
                segments = 0;
                endpointer.reset();
                let _ = endpointer.push(&audio, &audio);
                send(Msg::WakeTriggered);
            }
            continue;
        }

        audio.extend_from_slice(&chunk);
        let lang = language.lock().unwrap().clone();
        let mut failed = false;
        for cut in segmenter.push(&chunk) {
            match transcribe_with_restart(&manager, &audio[prev_cut..cut], lang.as_deref()) {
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
        let ended = endpointer
            .push(&chunk, &audio)
            .map(|ev| ev.iter().any(|e| matches!(e, TurnEvent::SpeechEnded { .. })))
            .unwrap_or(false);
        if manual_stop || max_cap || ended {
            if !manual_stop {
                send(Msg::WakeTranscribing);
            }
            finish_hands_free(&mut active, &mut detector, &mut endpointer, &manager, &language, &audio, prev_cut, &mut texts, engine_ms, segments, &send);
        }
    }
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
}
