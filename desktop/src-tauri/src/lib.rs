//! Cadence desktop: menu-bar app with a global push-to-talk hotkey, settings and a status view.
//! The hotkey records from the default microphone; on stop the audio is resampled to 16 kHz and transcribed by
//! the engine host, then pasted into the focused app (insert.rs) and shown in the window.

pub mod capture;
pub mod engine;
pub mod insert;
mod hotkey;
mod settings;

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

use cadence_notch::{Notch, Phase};
use engine::EngineHost;
use hotkey::Action;
use settings::Settings;

const LANGUAGES: [&str; 14] = ["ar", "de", "el", "en", "es", "fr", "it", "ja", "ko", "nl", "pl", "pt", "vi", "zh"];

/// Where models.toml, the models and the host binaries are. Dev builds use the repo (fixed at compile time);
/// release builds use models.toml bundled as a resource, models downloaded into the app data dir and the
/// hosts bundled as sidecars next to the app's executable.
struct Paths {
    manifest: PathBuf,
    models: PathBuf,
    hosts: PathBuf,
}

fn paths(app: &AppHandle) -> Paths {
    if cfg!(debug_assertions) {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        return Paths { manifest: repo.join("models.toml"), models: repo.clone(), hosts: repo.join("target/release") };
    }
    let exe_dir = std::env::current_exe().ok().and_then(|e| e.parent().map(PathBuf::from)).unwrap_or_default();
    Paths {
        manifest: app.path().resource_dir().unwrap_or_else(|_| exe_dir.clone()).join("models.toml"),
        models: app.path().app_data_dir().unwrap_or_else(|_| exe_dir.clone()),
        hosts: exe_dir,
    }
}

/// Engines this build can run, in manifest order.
fn engines(app: &AppHandle) -> Vec<engine::Entry> {
    engine::manifest(&paths(app).manifest).map(|m| m.into_iter().filter(|e| e.runs_here()).collect()).unwrap_or_default()
}

#[derive(Clone, Debug, Default, Serialize)]
struct Status {
    /// "starting" | "ready" | "error"
    engine: String,
    engine_info: Option<Value>,
    error: Option<String>,
    listening: bool,
    transcribing: bool,
    note: Option<String>,
    last: Option<Last>,
}

#[derive(Clone, Debug, Serialize)]
struct Last {
    text: String,
    audio_s: f64,
    /// Engine time for the whole utterance.
    engine_ms: f64,
    /// Hotkey stop to text available: the quiet tail, resampling, transcription and the socket round trip.
    stop_to_text_ms: f64,
    /// Recording kept going after the stop while the user finished the last word.
    tail_ms: f64,
}

struct Core {
    settings: Settings,
    settings_path: PathBuf,
    status: Status,
    recording: Option<capture::Recording>,
    pressed_at: Option<Instant>,
}

type Shared = Mutex<Core>;
/// Separate from Core so a transcription doesn't block hotkey events or the window.
type Host = Mutex<Option<EngineHost>>;

#[derive(Serialize)]
struct Snapshot {
    settings: Settings,
    status: Status,
    engines: Vec<String>,
    microphones: Vec<String>,
    languages: Vec<&'static str>,
}

fn publish(app: &AppHandle, status: &Status) {
    let _ = app.emit("status", status);
    if let Some(tray) = app.tray_by_id("main") {
        let tip = match (status.listening, status.engine.as_str()) {
            (true, _) => "Cadence: listening".to_string(),
            (false, _) if status.transcribing => "Cadence: transcribing".to_string(),
            (false, "ready") => "Cadence: ready".to_string(),
            (false, e) => format!("Cadence: engine {e}"),
        };
        let _ = tray.set_tooltip(Some(&tip));
        #[cfg(target_os = "macos")]
        let _ = tray.set_title(Some(if status.listening { "●" } else { "" }));
    }
}

thread_local! {
    /// AppKit objects live on the main thread only; created on first use.
    static NOTCH: RefCell<Option<Notch>> = const { RefCell::new(None) };
}

/// Runs `f` on the recording indicator, on the main thread.
fn notch(app: &AppHandle, f: impl FnOnce(&mut Notch) + Send + 'static) {
    let _ = app.run_on_main_thread(move || {
        NOTCH.with_borrow_mut(|n| {
            if n.is_none() {
                *n = Notch::new();
            }
            n.as_mut().map(f);
        })
    });
}

/// Shows a message in the indicator for a few seconds.
fn notch_message(app: &AppHandle, text: String) {
    notch(app, |n| n.show(Phase::Message(text)));
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(2500));
        notch(&app, |n| {
            if matches!(n.phase(), Some(Phase::Message(_))) {
                n.hide()
            }
        });
    });
}

/// Feeds the mic level to the indicator until recording stops.
fn meter(app: AppHandle) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(50));
        let rms = {
            let core = app.state::<Shared>();
            let c = core.lock().unwrap();
            match (&c.recording, c.status.listening) {
                (Some(r), true) => r.rms(),
                _ => return,
            }
        };
        notch(&app, move |n| n.set_level(cadence_notch::level_from_rms(rms)));
    });
}

/// Starts (or restarts) the engine host in the background; status goes "starting" -> "ready" | "error".
fn start_engine(app: AppHandle) {
    let id = {
        let core = app.state::<Shared>();
        *app.state::<Host>().lock().unwrap() = None; // drops (shuts down) the old host first
        let mut c = core.lock().unwrap();
        c.status = Status { engine: "starting".into(), last: c.status.last.take(), ..Default::default() };
        publish(&app, &c.status);
        c.settings.engine.clone()
    };
    std::thread::spawn(move || {
        let p = paths(&app);
        let result = (|| {
            let entry = engines(&app).into_iter().find(|e| e.id == id)
                .ok_or_else(|| anyhow::anyhow!("engine {id:?} is not available on this computer"))?;
            let mut last = None;
            entry.ensure_model(&p.models, |done, total| {
                let mb = |b: u64| b / 1_000_000;
                if last.replace(mb(done)) == Some(mb(done)) {
                    return; // one update per MB
                }
                let core = app.state::<Shared>();
                let mut c = core.lock().unwrap();
                c.status.note = Some(format!("Downloading the model: {} of {} MB", mb(done), mb(total)));
                publish(&app, &c.status);
            })?;
            let mut host = EngineHost::start(&entry, &p.models, &p.hosts, Duration::from_secs(120))?;
            let info = host.info()?;
            anyhow::Ok((host, info))
        })();
        let core = app.state::<Shared>();
        let mut c = core.lock().unwrap();
        if c.settings.engine != id {
            return; // settings changed while this one was starting; that start owns the status now
        }
        match result {
            Ok((host, info)) => {
                *app.state::<Host>().lock().unwrap() = Some(host);
                c.status.note = None;
                c.status.engine = "ready".into();
                c.status.engine_info = Some(info);
            }
            Err(e) => {
                c.status.engine = "error".into();
                c.status.error = Some(format!("{e:#}"));
            }
        }
        publish(&app, &c.status);
    });
}

fn on_hotkey(app: &AppHandle, pressed: bool) {
    let core = app.state::<Shared>();
    let mut c = core.lock().unwrap();
    let held = c.pressed_at.map(|t| t.elapsed()).unwrap_or_default();
    if pressed {
        c.pressed_at = Some(Instant::now());
    }
    match hotkey::on_key(c.settings.mode, c.status.listening, pressed, held) {
        Some(Action::Start) => match capture::start(c.settings.microphone.as_deref()) {
            Ok(rec) => {
                c.status.note = Some(format!("Recording from {}", rec.device));
                c.recording = Some(rec);
                c.status.listening = true;
                notch(app, |n| n.show(Phase::Recording));
                meter(app.clone());
            }
            Err(e) => {
                c.status.note = Some(format!("Microphone: {e:#}"));
                notch_message(app, "Microphone unavailable".into());
            }
        },
        Some(Action::Stop) => {
            c.status.listening = false;
            if let Some(rec) = c.recording.take() {
                c.status.transcribing = true;
                c.status.note = None;
                notch(app, |n| n.show(Phase::Transcribing));
                let language = c.settings.language.clone();
                let app = app.clone();
                std::thread::spawn(move || finish(app, rec, language));
            }
        }
        None => return,
    }
    publish(app, &c.status);
}

/// Runs off the hotkey thread: resample, transcribe, publish.
fn finish(app: AppHandle, rec: capture::Recording, language: Option<String>) {
    let stopped = Instant::now();
    let tail = rec.wait_for_quiet(Duration::from_millis(400));
    let result = rec.finish().and_then(|audio| {
        let audio_s = audio.len() as f64 / capture::SR as f64;
        let state = app.state::<Host>();
        let mut host = state.lock().unwrap();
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
    let core = app.state::<Shared>();
    let text = {
        let mut c = core.lock().unwrap();
        c.status.transcribing = false;
        let text = match result {
            Ok(last) => {
                eprintln!("cadence_metric {}", serde_json::to_string(&last).unwrap_or_default());
                let text = last.text.clone();
                c.status.last = Some(last);
                notch(&app, |n| n.hide());
                Some(text)
            }
            Err(e) => {
                c.status.note = Some(format!("Transcription failed: {e:#}"));
                notch_message(&app, "Transcription failed".into());
                None
            }
        };
        publish(&app, &c.status);
        text
    }; // unlocked: pasting takes ~350 ms
    if let Some(Err(e)) = text.map(|t| insert::insert(&t)) {
        let mut c = core.lock().unwrap();
        c.status.note = Some(format!("Couldn't paste: {e:#}"));
        notch_message(&app, "Couldn't paste the text".into());
        publish(&app, &c.status);
    }
}

fn register_hotkey(app: &AppHandle, accelerator: &str) -> Result<(), String> {
    let gs = app.global_shortcut();
    gs.unregister_all().map_err(|e| e.to_string())?;
    gs.register(accelerator).map_err(|e| format!("hotkey {accelerator:?}: {e}"))
}

#[tauri::command]
fn get_state(app: AppHandle, core: State<Shared>) -> Snapshot {
    let engines = engines(&app).into_iter().map(|e| e.id).collect();
    let c = core.lock().unwrap();
    Snapshot { settings: c.settings.clone(), status: c.status.clone(), engines, microphones: capture::devices(), languages: LANGUAGES.to_vec() }
}

#[tauri::command]
fn save_settings(app: AppHandle, core: State<Shared>, settings: Settings) -> Result<(), String> {
    let (old, path) = {
        let c = core.lock().unwrap();
        (c.settings.clone(), c.settings_path.clone())
    };
    if settings.hotkey != old.hotkey {
        if let Err(e) = register_hotkey(&app, &settings.hotkey) {
            let _ = register_hotkey(&app, &old.hotkey); // keep the old one working
            return Err(e);
        }
    }
    settings.save(&path).map_err(|e| e.to_string())?;
    let engine_changed = settings.engine != old.engine;
    core.lock().unwrap().settings = settings;
    if engine_changed {
        start_engine(app);
    }
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| on_hotkey(app, event.state() == ShortcutState::Pressed))
                .build(),
        )
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory); // menu-bar app: no Dock icon

            let settings_path = app.path().app_config_dir()?.join("settings.json");
            let settings = Settings::load(&settings_path);
            let accelerator = settings.hotkey.clone();
            app.manage(Mutex::new(Core { settings, settings_path, status: Status::default(), recording: None, pressed_at: None }));
            app.manage(Host::default());

            let show = MenuItem::with_id(app, "show", "Settings…", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit Cadence", true, None::<&str>)?;
            TrayIconBuilder::with_id("main")
                .icon(app.default_window_icon().cloned().expect("bundle icon"))
                .menu(&Menu::with_items(app, &[&show, &quit])?)
                .tooltip("Cadence")
                .on_menu_event(|app, e| match e.id.as_ref() {
                    "quit" => app.exit(0),
                    "show" => {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                    _ => {}
                })
                .build(app)?;

            if let Err(e) = register_hotkey(app.handle(), &accelerator) {
                let core = app.state::<Shared>();
                core.lock().unwrap().status.note = Some(e);
            }
            start_engine(app.handle().clone());
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close(); // closing the window keeps the app in the menu bar
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![get_state, save_settings])
        .run(tauri::generate_context!())
        .expect("error while running Cadence");
}
