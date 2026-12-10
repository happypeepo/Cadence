//! Cadence desktop: a menu-bar dictation app. Hold the global hotkey and talk; on release the audio is
//! resampled to 16 kHz, transcribed by the engine host and pasted into the focused app.
//!
//! The UI is cpui (native, drawn on the CPU). cpui has no tray or global-shortcut support yet, so those come
//! from the standalone `tray-icon` and `global-hotkey` crates. Everything that touches them, AppKit or cpui
//! runs on the main thread in `App::update` / `App::ui`; worker threads only send a `Msg` and wake the app.

pub mod capture;
pub mod engine;
pub mod insert;
pub mod hotkey;
mod settings;
mod view;

use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpui::{App, AppControl, Options, Ui, Waker, Window};
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{TrayIcon, TrayIconBuilder};

use cadence_notch::{Notch, Phase};
use engine::EngineHost;
use hotkey::Action;
use settings::Settings;

pub const LANGUAGES: [&str; 14] = ["ar", "de", "el", "en", "es", "fr", "it", "ja", "ko", "nl", "pl", "pt", "vi", "zh"];

/// Where models.toml, the models and the engine hosts are.
struct Paths {
    manifest: PathBuf,
    models: PathBuf,
    hosts: PathBuf,
}

/// An installed package (desktop/Packager*.toml) ships models.toml beside the executable (Windows), in
/// ../Resources (macOS .app) or in ../lib/<package> (Linux), and the hosts beside the executable; models
/// download into the config dir. Anything else (cargo run, target/release) uses the repo.
fn paths() -> Paths {
    let exe_dir = std::env::current_exe().ok().and_then(|e| e.parent().map(PathBuf::from)).unwrap_or_default();
    let lib = std::fs::read_dir(exe_dir.join("../lib")).into_iter().flatten().filter_map(|e| e.ok()).map(|e| e.path());
    let bundled = [exe_dir.clone(), exe_dir.join("../Resources")].into_iter().chain(lib)
        .map(|d| d.join("models.toml")).find(|m| m.exists());
    match bundled {
        Some(manifest) => Paths { manifest, models: config_dir(), hosts: exe_dir },
        None => {
            let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
            Paths { manifest: repo.join("models.toml"), models: repo.clone(), hosts: repo.join("target/release") }
        }
    }
}

/// Engines this build can run, in manifest order.
fn runnable_engines() -> Vec<engine::Entry> {
    engine::manifest(&paths().manifest).map(|m| m.into_iter().filter(|e| e.runs_here()).collect()).unwrap_or_default()
}

/// Where settings.json lives; the same folder the Tauri build used on macOS, so settings carry over.
fn config_dir() -> PathBuf {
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
    /// Engine time for the whole utterance.
    pub engine_ms: f64,
    /// Hotkey stop to text available: the quiet tail, resampling, transcription and the socket round trip.
    pub stop_to_text_ms: f64,
    /// Recording kept going after the stop while the user finished the last word.
    pub tail_ms: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EngineState {
    Starting,
    Ready(String),
    Failed(String),
}

enum Msg {
    Hotkey(bool),
    Menu(String),
    Engine { id: String, result: Result<String, String> },
    /// Model download progress for engine `id`.
    Download { id: String, text: String },
    Transcribed(Result<Last, String>),
    PasteFailed(String),
    Meter,
    HideNotchMessage,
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

    host: Arc<Mutex<Option<EngineHost>>>,
    /// Counts engine starts; a start that a newer one replaced (say, mid-download) drops its host.
    starts: Arc<std::sync::atomic::AtomicU64>,
    recording: Option<capture::Recording>,
    metering: Arc<AtomicBool>,
    pressed_at: Option<Instant>,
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
            host: Arc::default(),
            starts: Arc::default(),
            recording: None,
            metering: Arc::default(),
            pressed_at: None,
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
        let (tx, waker) = (self.tx.clone(), self.waker.clone().expect("started"));
        move |m| {
            let _ = tx.send(m);
            waker.wake();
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

    /// Starts (or restarts) the engine host in the background.
    pub fn start_engine(&mut self) {
        *self.host.lock().unwrap() = None; // drops (shuts down) the old host first
        self.engine = EngineState::Starting;
        let (id, host, send) = (self.settings.engine.clone(), self.host.clone(), self.send());
        let (starts, me) = (self.starts.clone(), self.starts.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1);
        std::thread::spawn(move || {
            let p = paths();
            let result = (|| {
                let entry = runnable_engines().into_iter().find(|e| e.id == id)
                    .ok_or_else(|| anyhow::anyhow!("engine {id:?} is not available on this computer"))?;
                let mut last = None;
                entry.ensure_model(&p.models, |done, total| {
                    let mb = |b: u64| b / 1_000_000;
                    if last.replace(mb(done)) != Some(mb(done)) {
                        let text = format!("downloading the model: {} of {} MB", mb(done), mb(total));
                        send(Msg::Download { id: id.clone(), text });
                    }
                })?;
                let mut h = EngineHost::start(&entry, &p.models, &p.hosts, Duration::from_secs(120))?;
                let info = h.info()?;
                let mut slot = host.lock().unwrap();
                if starts.load(std::sync::atomic::Ordering::SeqCst) == me {
                    *slot = Some(h);
                }
                anyhow::Ok(info["id"].as_str().unwrap_or(&id).to_string())
            })();
            send(Msg::Engine { id, result: result.map_err(|e| format!("{e:#}")) });
        });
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
        let engine_changed = new.engine != self.settings.engine;
        if let Err(e) = new.save(&self.settings_path) {
            self.save_error = Some(format!("couldn't save settings: {e}"));
        }
        self.settings = new;
        if engine_changed {
            self.start_engine();
        }
    }

    fn notch(&mut self, f: impl FnOnce(&mut Notch)) {
        if self.notch.is_none() {
            self.notch = Notch::new();
        }
        if let Some(n) = self.notch.as_mut() {
            f(n);
        }
    }

    fn notch_message(&mut self, text: &str) {
        let text = text.to_string();
        self.notch(|n| n.show(Phase::Message(text)));
        let send = self.send();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(2500));
            send(Msg::HideNotchMessage);
        });
    }

    fn on_hotkey(&mut self, pressed: bool) {
        let held = self.pressed_at.map(|t| t.elapsed()).unwrap_or_default();
        if pressed {
            self.pressed_at = Some(Instant::now());
        }
        match hotkey::on_key(self.settings.mode, self.listening, pressed, held) {
            Some(Action::Start) => match capture::start(self.settings.microphone.as_deref()) {
                Ok(rec) => {
                    self.note = None;
                    self.recording = Some(rec);
                    self.listening = true;
                    self.notch(|n| n.show(Phase::Recording));
                    // Wake the app every 50 ms to feed the mic level to the indicator.
                    self.metering.store(true, Ordering::Relaxed);
                    let (on, send) = (self.metering.clone(), self.send());
                    std::thread::spawn(move || {
                        while on.load(Ordering::Relaxed) {
                            std::thread::sleep(Duration::from_millis(50));
                            send(Msg::Meter);
                        }
                    });
                }
                Err(e) => {
                    self.note = Some(format!("microphone: {e:#}"));
                    self.notch_message("Microphone unavailable");
                }
            },
            Some(Action::Stop) => {
                self.listening = false;
                self.metering.store(false, Ordering::Relaxed);
                if let Some(rec) = self.recording.take() {
                    self.transcribing = true;
                    self.notch(|n| n.show(Phase::Transcribing));
                    let (language, host, send) = (self.settings.language.clone(), self.host.clone(), self.send());
                    std::thread::spawn(move || finish(rec, language, host, send));
                }
            }
            None => {}
        }
    }

    fn handle(&mut self, msg: Msg, app: &mut AppControl<'_>) {
        match msg {
            Msg::Hotkey(pressed) => self.on_hotkey(pressed),
            Msg::Menu(id) if id == "quit" => app.quit(),
            Msg::Menu(_) => {
                self.microphones = capture::devices();
                app.open_window(Window::MAIN, window_options());
                app.focus_window(Window::MAIN);
                #[cfg(target_os = "macos")]
                bring_to_front();
            }
            // a download for an engine the user has since switched away from keeps going but stays quiet
            Msg::Download { id, text } => if id == self.settings.engine { self.note = Some(text) },
            Msg::Engine { id, result } => {
                if id == self.settings.engine {
                    self.note = None;
                    // ignore a start that a newer engine choice replaced
                    self.engine = match result {
                        Ok(id) => EngineState::Ready(id),
                        Err(e) => EngineState::Failed(e),
                    };
                }
            }
            Msg::Transcribed(result) => {
                self.transcribing = false;
                match result {
                    Ok(last) => {
                        eprintln!("cadence_metric {}", serde_json::to_string(&last).unwrap_or_default());
                        self.notch(|n| n.hide());
                        let text = last.text.clone();
                        self.last = Some(last);
                        // The keystroke on this (main) thread; the clipboard restore waits on a worker.
                        match insert::paste(&text) {
                            Ok(Some(saved)) => {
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
                if let Some(rms) = self.recording.as_ref().map(|r| r.rms()) {
                    self.notch(|n| n.set_level(cadence_notch::level_from_rms(rms)));
                }
            }
            Msg::HideNotchMessage => self.notch(|n| {
                if matches!(n.phase(), Some(Phase::Message(_))) {
                    n.hide()
                }
            }),
        }
        if let Some(tray) = &self.tray {
            let _ = tray.set_tooltip(Some(self.tray_tip()));
            #[cfg(target_os = "macos")]
            tray.set_title(Some(if self.listening { "●" } else { "" }));
        }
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

/// Off the main thread: wait out the quiet tail, resample, transcribe.
fn finish(rec: capture::Recording, language: Option<String>, host: Arc<Mutex<Option<EngineHost>>>, send: impl Fn(Msg)) {
    let stopped = Instant::now();
    let tail = rec.wait_for_quiet(Duration::from_millis(400));
    let result = rec.finish().and_then(|audio| {
        let audio_s = audio.len() as f64 / capture::SR as f64;
        let mut host = host.lock().unwrap();
        let host = host.as_mut().ok_or_else(|| anyhow::anyhow!("engine not ready"))?;
        let t = host.transcribe(&audio, language.as_deref())?;
        Ok(Last {
            text: t["text"].as_str().unwrap_or_default().to_string(),
            audio_s,
            engine_ms: t["latency_s"].as_f64().unwrap_or(0.0) * 1000.0,
            stop_to_text_ms: stopped.elapsed().as_secs_f64() * 1000.0,
            tail_ms: tail.as_secs_f64() * 1000.0,
        })
    });
    send(Msg::Transcribed(result.map_err(|e| format!("{e:#}"))));
}

impl App for Cadence {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        view::draw(self, ui);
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
    view::options(Options::new("Cadence").size(520, 620).resizable(false).centered())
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
