//! Cadence desktop: menu-bar app with a global push-to-talk hotkey, settings and a status view.
//! Skeleton (docs/plan.md step 3, item 1b): the hotkey opens and closes an utterance, but there is no audio
//! capture yet (item 2), so nothing is transcribed. The engine host is started and health-checked with `info`.

mod engine;
mod hotkey;
mod settings;

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

use engine::EngineHost;
use hotkey::Action;
use settings::Settings;

const LANGUAGES: [&str; 14] = ["ar", "de", "el", "en", "es", "fr", "it", "ja", "ko", "nl", "pl", "pt", "vi", "zh"];

/// shortcut: dev builds only; the repo root (models.toml, models/, the Rust host) is fixed at compile time.
/// Packaging (step 2 measures its size) will move these into the app bundle.
fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[derive(Clone, Debug, Default, Serialize)]
struct Status {
    /// "starting" | "ready" | "error"
    engine: String,
    engine_info: Option<Value>,
    error: Option<String>,
    listening: bool,
    note: Option<String>,
}

struct Core {
    settings: Settings,
    settings_path: PathBuf,
    status: Status,
    host: Option<EngineHost>,
    pressed_at: Option<Instant>,
}

type Shared = Mutex<Core>;

#[derive(Serialize)]
struct Snapshot {
    settings: Settings,
    status: Status,
    engines: Vec<String>,
    languages: Vec<&'static str>,
}

fn publish(app: &AppHandle, status: &Status) {
    let _ = app.emit("status", status);
    if let Some(tray) = app.tray_by_id("main") {
        let tip = match (status.listening, status.engine.as_str()) {
            (true, _) => "Cadence: listening".to_string(),
            (false, "ready") => "Cadence: ready".to_string(),
            (false, e) => format!("Cadence: engine {e}"),
        };
        let _ = tray.set_tooltip(Some(&tip));
        #[cfg(target_os = "macos")]
        let _ = tray.set_title(Some(if status.listening { "●" } else { "" }));
    }
}

/// Starts (or restarts) the engine host in the background; status goes "starting" -> "ready" | "error".
fn start_engine(app: AppHandle) {
    let id = {
        let core = app.state::<Shared>();
        let mut c = core.lock().unwrap();
        c.host = None; // drops (shuts down) the old host first
        c.status = Status { engine: "starting".into(), ..Default::default() };
        publish(&app, &c.status);
        c.settings.engine.clone()
    };
    std::thread::spawn(move || {
        let root = repo_root();
        let result = engine::manifest(&root.join("models.toml")).and_then(|m| {
            let entry = m.into_iter().find(|e| e.id == id).ok_or_else(|| anyhow::anyhow!("unknown engine {id:?}"))?;
            let bin = std::env::var_os("CADENCE_NANO_HOST").map(PathBuf::from)
                .unwrap_or_else(|| root.join("target/release/cadence-engine-host"));
            let mut host = EngineHost::start(&entry, &root, &bin, Duration::from_secs(120))?;
            let info = host.info()?;
            Ok((host, info))
        });
        let core = app.state::<Shared>();
        let mut c = core.lock().unwrap();
        if c.settings.engine != id {
            return; // settings changed while this one was starting; that start owns the status now
        }
        match result {
            Ok((host, info)) => {
                c.host = Some(host);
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
        Some(Action::Start) => {
            c.status.listening = true;
            c.status.note = None;
        }
        Some(Action::Stop) => {
            c.status.listening = false;
            c.status.note = Some("No audio capture yet (step 3.2), so nothing was transcribed.".into());
        }
        None => return,
    }
    publish(app, &c.status);
}

fn register_hotkey(app: &AppHandle, accelerator: &str) -> Result<(), String> {
    let gs = app.global_shortcut();
    gs.unregister_all().map_err(|e| e.to_string())?;
    gs.register(accelerator).map_err(|e| format!("hotkey {accelerator:?}: {e}"))
}

#[tauri::command]
fn get_state(core: State<Shared>) -> Snapshot {
    let c = core.lock().unwrap();
    let engines = engine::manifest(&repo_root().join("models.toml"))
        .map(|m| m.into_iter().map(|e| e.id).collect())
        .unwrap_or_default();
    Snapshot { settings: c.settings.clone(), status: c.status.clone(), engines, languages: LANGUAGES.to_vec() }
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
            app.manage(Mutex::new(Core { settings, settings_path, status: Status::default(), host: None, pressed_at: None }));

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
