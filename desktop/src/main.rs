// No console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;
use std::time::Duration;

use cadence_desktop_lib::config_dir;
use cadence_desktop_lib::ipc::{self, IpcClient, IpcMethod};

const EXIT_OK: u8 = 0;
const EXIT_ERR: u8 = 1;
const EXIT_NOT_RUNNING: u8 = 2;
const EXIT_CANCELLED: u8 = 3;

#[derive(Debug, PartialEq, Eq)]
enum CliCmd {
    RunGui,
    Transcribe {
        input: String,
        engine: String,
        language: Option<String>,
        format: String,
        diarize: bool,
    },
    Help,
    Version,
    CheckUpdate {
        json: bool,
    },
    Control(IpcMethod),
    Status {
        json: bool,
    },
    Last,
    History {
        limit: usize,
        json: bool,
    },
    Notes {
        limit: usize,
        json: bool,
    },
    Dictate {
        no_paste: bool,
        language: Option<String>,
        timeout_s: u64,
    },
    Permissions {
        ask: bool,
        json: bool,
    },
    Look {
        json: bool,
    },
}

fn parse_args(args: &[String]) -> Result<CliCmd, String> {
    let filtered: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| !a.starts_with("-psn_"))
        .collect();

    if filtered.is_empty() {
        return Ok(CliCmd::RunGui);
    }

    match filtered[0] {
        "--help" | "-h" => {
            if filtered.len() > 1 {
                return Err("unexpected extra arguments after --help".into());
            }
            Ok(CliCmd::Help)
        }
        "--version" | "-V" => {
            if filtered.len() > 1 {
                return Err("unexpected extra arguments after --version".into());
            }
            Ok(CliCmd::Version)
        }
        "--check-update" => {
            let mut json = false;
            for &arg in &filtered[1..] {
                match arg {
                    "--json" => json = true,
                    other => return Err(format!("unknown flag for --check-update: {other}")),
                }
            }
            Ok(CliCmd::CheckUpdate { json })
        }
        "--toggle" => expect_no_extra(&filtered[1..], CliCmd::Control(IpcMethod::Toggle)),
        "--start" => expect_no_extra(&filtered[1..], CliCmd::Control(IpcMethod::Start)),
        "--stop" => expect_no_extra(&filtered[1..], CliCmd::Control(IpcMethod::Stop)),
        "--cancel" => expect_no_extra(&filtered[1..], CliCmd::Control(IpcMethod::Cancel)),
        "--transcribe" => {
            let input = filtered.get(1).filter(|s| !s.starts_with("--")).ok_or("Missing audio/video file or - for PCM")?;
            let mut args = filtered[2..].iter().copied();
            let mut language = None;
            let mut engine = None;
            let mut format: Option<String> = None;
            let mut diarize = false;
            while let Some(flag) = args.next() {
                match flag {
                    "--lang" if language.is_none() => language = Some(args.next().filter(|v| !v.starts_with('-')).ok_or("Missing language")?.into()),
                    "--engine" if engine.is_none() => engine = Some(args.next().filter(|v| !v.starts_with('-')).ok_or("Missing engine")?.into()),
                    "--json" if format.is_none() => format = Some("json".into()),
                    "--format" if format.is_none() => {
                        let f = args.next().filter(|v| matches!(*v, "text" | "srt" | "vtt" | "md" | "json"))
                            .ok_or("Expected --format text|srt|vtt|md|json")?;
                        format = Some(f.into());
                    }
                    "--diarize" if !diarize => diarize = true,
                    _ => return Err(format!("Unexpected file option {flag}")),
                }
            }
            Ok(CliCmd::Transcribe {
                input: input.to_string(),
                engine: engine.ok_or("Specify --engine MODEL")?,
                language,
                format: format.unwrap_or_else(|| "text".into()),
                diarize,
            })
        }
        "--last" => expect_no_extra(&filtered[1..], CliCmd::Last),
        "--status" => {
            let mut json = false;
            for &arg in &filtered[1..] {
                match arg {
                    "--json" => json = true,
                    other => return Err(format!("unknown flag for --status: {other}")),
                }
            }
            Ok(CliCmd::Status { json })
        }
        "--history" => {
            let mut limit = 20usize;
            let mut saw_limit = false;
            let mut json = false;
            for &arg in &filtered[1..] {
                if arg == "--json" {
                    json = true;
                } else if !arg.starts_with('-') && !saw_limit {
                    limit = arg
                        .parse::<usize>()
                        .map_err(|_| format!("invalid history count `{arg}`"))?;
                    saw_limit = true;
                } else {
                    return Err(format!("unknown argument for --history: {arg}"));
                }
            }
            Ok(CliCmd::History { limit, json })
        }
        "--notes" => {
            let mut limit = 20usize;
            let mut saw_limit = false;
            let mut json = false;
            for &arg in &filtered[1..] {
                if arg == "--json" {
                    json = true;
                } else if !arg.starts_with('-') && !saw_limit {
                    limit = arg
                        .parse::<usize>()
                        .map_err(|_| format!("invalid notes count `{arg}`"))?;
                    saw_limit = true;
                } else {
                    return Err(format!("unknown argument for --notes: {arg}"));
                }
            }
            Ok(CliCmd::Notes { limit, json })
        }
        "--dictate" => {
            let mut no_paste = false;
            let mut language: Option<String> = None;
            let mut timeout_s: u64 = 30;
            let mut i = 1usize;
            while i < filtered.len() {
                let arg = filtered[i];
                if arg == "--no-paste" {
                    no_paste = true;
                } else if arg == "--lang" {
                    i += 1;
                    let val = filtered
                        .get(i)
                        .ok_or_else(|| "missing value after --lang".to_string())?;
                    language = Some((*val).to_string());
                } else if let Some(val) = arg.strip_prefix("--lang=") {
                    if val.is_empty() {
                        return Err("--lang value cannot be empty".into());
                    }
                    language = Some(val.to_string());
                } else if arg == "--timeout" {
                    i += 1;
                    let val = filtered
                        .get(i)
                        .ok_or_else(|| "missing value after --timeout".to_string())?;
                    timeout_s = val
                        .parse::<u64>()
                        .map_err(|_| format!("invalid timeout seconds `{val}`"))?;
                } else if let Some(val) = arg.strip_prefix("--timeout=") {
                    timeout_s = val
                        .parse::<u64>()
                        .map_err(|_| format!("invalid timeout seconds `{val}`"))?;
                } else {
                    return Err(format!("unknown flag for --dictate: {arg}"));
                }
                i += 1;
            }
            if !(1..=300).contains(&timeout_s) {
                return Err("--timeout must be between 1 and 300 seconds".into());
            }
            if language.as_deref().is_some_and(|l| !ipc::valid_language(l)) {
                return Err("--lang requires a language code".into());
            }
            Ok(CliCmd::Dictate { no_paste, language, timeout_s })
        }
        "permissions" => {
            let mut ask = false;
            let mut json = false;
            for &arg in &filtered[1..] {
                match arg {
                    "--ask" => ask = true,
                    "--json" => json = true,
                    other => return Err(format!("unknown flag for permissions: {other}")),
                }
            }
            Ok(CliCmd::Permissions { ask, json })
        }
        "look" => {
            let mut json = false;
            for &arg in &filtered[1..] {
                match arg {
                    "--json" => json = true,
                    other => return Err(format!("unknown flag for look: {other}")),
                }
            }
            Ok(CliCmd::Look { json })
        }
        other => Err(format!("unknown option `{other}` (run with --help for usage)")),
    }
}

fn expect_no_extra(rest: &[&str], cmd: CliCmd) -> Result<CliCmd, String> {
    if rest.is_empty() {
        Ok(cmd)
    } else {
        Err(format!("unexpected argument `{}`", rest[0]))
    }
}

fn print_help() {
    println!(
        "cadence-desktop {} — local offline dictation\n\n\
         USAGE:\n\
         \tcadence-desktop [OPTIONS]\n\n\
         OPTIONS:\n\
         \t--toggle                          Toggle an external dictation session\n\
         \t--start                           Start dictation on the running app\n\
         \t--stop                            Stop dictation and transcribe\n\
         \t--cancel                          Cancel active dictation without transcribing\n\
         \t--status [--json]                 Show app/engine status\n\
         \t--transcribe FILE --engine MODEL [--lang CODE] [--format text|srt|vtt|md|json] [--diarize] [--json]\n\
         \t                                  Local audio/video file (.wav, .mp3, .m4a, .mp4, .mov, ...) or - for PCM stdin\n\
         \t--last                            Print the most recent saved text\n\
         \t--history [N] [--json]            Show recent N dictation entries (default 20)\n\
         \t--notes [N] [--json]              Show recent N Notetaker sessions (default 20)\n\
         \t--check-update [--json]           Check GitHub Releases for a verified update\n\
         \t--dictate [--no-paste] [--lang CODE] [--timeout SECS]\n\
         \t                                  Record one utterance with external mic permission\n\
         \tpermissions [--ask] [--json]      Print OS permission statuses (optionally trigger prompts on macOS)\n\
         \tlook [--json]                     Inspect focused app, password-field status, and editable field detection\n\
         \t-h, --help                        Print this help\n\
         \t-V, --version                     Print version",
        env!("CARGO_PKG_VERSION")
    );
}

fn classify_ipc_error(err: &anyhow::Error) -> u8 {
    let msg = format!("{err:#}");
    if msg.contains("not running")
        || msg.contains("failed to connect")
        || msg.contains("failed to open pipe")
    {
        EXIT_NOT_RUNNING
    } else if msg.contains("cancelled") || msg.contains("(-32002)") {
        EXIT_CANCELLED
    } else {
        EXIT_ERR
    }
}

fn run_cli(cmd: CliCmd) -> u8 {
    let sock = ipc::default_socket_path(&config_dir());
    let client = IpcClient::new(&sock);

    match cmd {
        CliCmd::RunGui => {
            if client
                .clone()
                .with_timeout(Duration::from_secs(2))
                .call(&IpcMethod::Focus)
                .is_ok()
            {
                return EXIT_OK;
            }
            match cadence_desktop_lib::run() {
                Ok(()) => EXIT_OK,
                Err(e) => {
                    eprintln!("cadence: {e}");
                    EXIT_ERR
                }
            }
        }
        CliCmd::Transcribe { input, engine, language, format, diarize } => {
            match cadence_desktop_lib::files::transcribe_timed_with_options(&input, &engine, language.as_deref(), diarize) {
                Ok(tr) => {
                    match format.as_str() {
                        "json" => println!("{}", serde_json::json!({
                            "text": tr.text,
                            "segments": tr.segments,
                            "timing_mode": tr.timing_mode,
                            "diarized": diarize,
                            "engine": engine,
                            "language": language,
                        })),
                        "srt" => print!("{}", cadence_desktop_lib::files::format_srt(&tr.segments)),
                        "vtt" => print!("{}", cadence_desktop_lib::files::format_vtt(&tr.segments)),
                        "md" => {
                            let title = std::path::Path::new(&input).file_stem().and_then(|s| s.to_str()).unwrap_or("transcript");
                            print!("{}", cadence_desktop_lib::files::format_markdown(&tr, title));
                        }
                        _ => println!("{}", tr.text),
                    }
                    EXIT_OK
                }
                Err(e) => { eprintln!("cadence: {e:#}"); EXIT_ERR }
            }
        }
        CliCmd::Help => {
            print_help();
            EXIT_OK
        }
        CliCmd::Version => {
            println!("cadence-desktop {}", env!("CARGO_PKG_VERSION"));
            EXIT_OK
        }
        CliCmd::CheckUpdate { json } => {
            let cur = env!("CARGO_PKG_VERSION");
            match cadence_desktop_lib::updater::check_latest_release(cur) {
                Ok(cadence_desktop_lib::updater::UpdateCheck::UpToDate { current, latest }) => {
                    if json {
                        println!("{}", serde_json::json!({ "status": "up_to_date", "current": current, "latest": latest }));
                    } else {
                        println!("Cadence {current} is up to date (latest: {latest}).");
                    }
                    EXIT_OK
                }
                Ok(cadence_desktop_lib::updater::UpdateCheck::Available(info)) => {
                    if json {
                        println!("{}", serde_json::json!({ "status": "available", "current": cur, "release": info }));
                    } else {
                        println!("Update available: {} (current: {}) -> {}", info.tag, cur, info.asset.url);
                    }
                    EXIT_OK
                }
                Err(e) => {
                    eprintln!("cadence: {e:#}");
                    EXIT_ERR
                }
            }
        }
        CliCmd::Control(method) => match client.call(&method) {
            Ok(_) => EXIT_OK,
            Err(e) => {
                eprintln!("{e:#}");
                classify_ipc_error(&e)
            }
        },
        CliCmd::Status { json } => match client.call(&IpcMethod::Status) {
            Ok(val) => {
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string())
                    );
                } else {
                    let state = val["state"].as_str().unwrap_or("unknown");
                    let engine = val["engine"].as_str().unwrap_or("unknown");
                    let engine_state = val["engine_state"].as_str().unwrap_or("unknown");
                    let lang = val["language"].as_str().or_else(|| val["language_mode"].as_str()).unwrap_or("auto");
                    let hotkey = val["hotkey"].as_str().unwrap_or("");
                    let mode = val["mode"].as_str().unwrap_or("");
                    println!("state: {state}");
                    println!("engine: {engine} ({engine_state})");
                    println!("language: {lang}");
                    println!("hotkey: {hotkey} ({mode})");
                }
                EXIT_OK
            }
            Err(e) => {
                eprintln!("{e:#}");
                classify_ipc_error(&e)
            }
        },
        CliCmd::Last => match client.call(&IpcMethod::Last) {
            Ok(val) => {
                if let Some(text) = val["text"].as_str().filter(|t| !t.is_empty()) {
                    println!("{text}");
                } else {
                    println!("(no dictation yet)");
                }
                EXIT_OK
            }
            Err(e) => {
                eprintln!("{e:#}");
                classify_ipc_error(&e)
            }
        },
        CliCmd::History { limit, json } => {
            match client.call(&IpcMethod::History { query: None, limit }) {
                Ok(val) => {
                    if json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string())
                        );
                    } else if let Some(entries) = val["entries"].as_array() {
                        for entry in entries {
                            let text = entry["text"].as_str().unwrap_or("");
                            let engine = entry["engine"].as_str().unwrap_or("");
                            println!("[{engine}] {text}");
                        }
                    }
                    EXIT_OK
                }
                Err(e) => {
                    eprintln!("{e:#}");
                    classify_ipc_error(&e)
                }
            }
        }
        CliCmd::Notes { limit, json } => {
            match client.call(&IpcMethod::NotesList { query: None, limit }) {
                Ok(val) => {
                    if json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string())
                        );
                    } else if let Some(notes) = val["notes"].as_array() {
                        for note in notes {
                            let id = note["id"].as_str().unwrap_or("");
                            let title = note["title"].as_str().unwrap_or("Untitled");
                            let shots = note["screenshot_count"].as_u64().unwrap_or(0);
                            println!("{id}: {title} ({shots} shots)");
                        }
                    }
                    EXIT_OK
                }
                Err(e) => {
                    eprintln!("{e:#}");
                    classify_ipc_error(&e)
                }
            }
        }
        CliCmd::Dictate {
            no_paste,
            language,
            timeout_s,
        } => {
            match client.call(&IpcMethod::Dictate {
                no_paste,
                language,
                timeout_s,
                source: "cli".into(),
            }) {
                Ok(val) => {
                    println!("{}", val["text"].as_str().unwrap_or(""));
                    EXIT_OK
                }
                Err(e) => {
                    eprintln!("{e:#}");
                    classify_ipc_error(&e)
                }
            }
        }
        CliCmd::Permissions { ask, json } => {
            let accessibility = {
                let granted = cadence_desktop_lib::insert::accessibility_trusted();
                #[cfg(target_os = "macos")]
                if ask && !granted {
                    cadence_desktop_lib::insert::request_accessibility()
                } else {
                    granted
                }
                #[cfg(not(target_os = "macos"))]
                {
                    let _ = ask;
                    granted
                }
            };
            let screen_recording = {
                let granted = cadence_desktop_lib::screen::has_screen_permission();
                #[cfg(target_os = "macos")]
                if ask && !granted {
                    cadence_desktop_lib::screen::request_screen_permission()
                } else {
                    granted
                }
                #[cfg(not(target_os = "macos"))]
                {
                    granted
                }
            };
            let mics = cadence_desktop_lib::capture::devices();
            if json {
                let ax_val = if cfg!(target_os = "macos") {
                    serde_json::json!(accessibility)
                } else {
                    serde_json::Value::Null
                };
                println!(
                    "{}",
                    serde_json::json!({
                        "platform": std::env::consts::OS,
                        "accessibility": ax_val,
                        "screen_recording": screen_recording,
                        "microphone_devices": mics.len(),
                    })
                );
            } else {
                let ax_label = if cfg!(target_os = "macos") {
                    if accessibility { "granted" } else { "denied" }
                } else {
                    "n/a"
                };
                let sr_label = if screen_recording { "granted" } else { "denied" };
                println!("platform: {}", std::env::consts::OS);
                println!("accessibility: {ax_label}");
                println!("screen_recording: {sr_label}");
                println!("microphone_devices: {}", mics.len());
            }
            EXIT_OK
        }
        CliCmd::Look { json } => {
            let info = cadence_desktop_lib::privacy::focused_app_info();
            let verified_editable = cadence_desktop_lib::insert::capture_target().is_some();
            let app_id = info.as_ref().and_then(|i| i.app_id.as_deref());
            let app_name = info.as_ref().and_then(|i| i.app_name.as_deref());
            let window_title = info.as_ref().and_then(|i| i.window_title.as_deref());
            let is_secure_field = info.as_ref().is_some_and(|i| i.is_secure_field);
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "app_id": app_id,
                        "app_name": app_name,
                        "window_title": window_title,
                        "is_secure_field": is_secure_field,
                        "verified_editable_field": verified_editable,
                    })
                );
            } else {
                println!("app_id: {}", app_id.unwrap_or("(none)"));
                println!("app_name: {}", app_name.unwrap_or("(none)"));
                println!("window_title: {}", window_title.unwrap_or("(none)"));
                println!("is_secure_field: {is_secure_field}");
                println!("verified_editable_field: {verified_editable}");
                #[cfg(target_os = "macos")]
                if !cadence_desktop_lib::insert::accessibility_trusted() {
                    println!("note: Accessibility permission is not granted (run `cadence-desktop permissions --ask`)");
                }
                #[cfg(any(target_os = "linux", windows))]
                if std::env::var_os("CADENCE_EXPERIMENTAL_INSERT").as_deref()
                    != Some(std::ffi::OsStr::new("1"))
                {
                    println!("note: set CADENCE_EXPERIMENTAL_INSERT=1 to probe experimental AT-SPI/UIA editable targets");
                }
            }
            EXIT_OK
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match parse_args(&args) {
        Ok(cmd) => run_cli(cmd),
        Err(msg) => {
            eprintln!("error: {msg}");
            EXIT_ERR
        }
    };
    ExitCode::from(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|x| (*x).to_string()).collect()
    }

    #[test]
    fn file_options_require_an_engine_and_never_route_to_dictation() {
        assert!(parse_args(&s(&["--transcribe","audio.wav"])).is_err());
        assert!(parse_args(&s(&["--transcribe","-","--engine","nano-q3","--start"])).is_err());
        assert!(matches!(parse_args(&s(&["--transcribe","-","--engine","nano-q3","--lang","en","--json"])),Ok(CliCmd::Transcribe {ref format,..}) if format == "json"));
        assert!(matches!(parse_args(&s(&["--transcribe","clip.mp4","--engine","nano-q3","--format","srt"])),Ok(CliCmd::Transcribe {ref format, diarize: false, ..}) if format == "srt"));
        assert!(matches!(parse_args(&s(&["--transcribe","clip.mp4","--engine","nano-q3","--format","vtt","--diarize"])),Ok(CliCmd::Transcribe {ref format, diarize: true, ..}) if format == "vtt"));
        assert!(parse_args(&s(&["--transcribe","clip.mp4","--engine","nano-q3","--diarize","--diarize"])).is_err());
    }

    #[test]
    fn parses_all_cli_commands_and_flags() {
        assert_eq!(parse_args(&s(&[])), Ok(CliCmd::RunGui));
        assert_eq!(parse_args(&s(&["-psn_0_12345"])), Ok(CliCmd::RunGui));
        assert_eq!(parse_args(&s(&["--help"])), Ok(CliCmd::Help));
        assert_eq!(parse_args(&s(&["--version"])), Ok(CliCmd::Version));
        assert_eq!(parse_args(&s(&["--check-update"])), Ok(CliCmd::CheckUpdate { json: false }));
        assert_eq!(parse_args(&s(&["--check-update", "--json"])), Ok(CliCmd::CheckUpdate { json: true }));
        assert!(parse_args(&s(&["--mcp"])).is_err());
        assert_eq!(
            parse_args(&s(&["--toggle"])),
            Ok(CliCmd::Control(IpcMethod::Toggle))
        );
        assert_eq!(
            parse_args(&s(&["--start"])),
            Ok(CliCmd::Control(IpcMethod::Start))
        );
        assert_eq!(
            parse_args(&s(&["--stop"])),
            Ok(CliCmd::Control(IpcMethod::Stop))
        );
        assert_eq!(
            parse_args(&s(&["--cancel"])),
            Ok(CliCmd::Control(IpcMethod::Cancel))
        );
        assert_eq!(parse_args(&s(&["--status"])), Ok(CliCmd::Status { json: false }));
        assert_eq!(
            parse_args(&s(&["--status", "--json"])),
            Ok(CliCmd::Status { json: true })
        );
        assert_eq!(parse_args(&s(&["--last"])), Ok(CliCmd::Last));
        assert_eq!(
            parse_args(&s(&["--history"])),
            Ok(CliCmd::History {
                limit: 20,
                json: false
            })
        );
        assert_eq!(
            parse_args(&s(&["--history", "5", "--json"])),
            Ok(CliCmd::History {
                limit: 5,
                json: true
            })
        );
        assert_eq!(
            parse_args(&s(&[
                "--dictate",
                "--no-paste",
                "--lang",
                "de",
                "--timeout",
                "45"
            ])),
            Ok(CliCmd::Dictate {
                no_paste: true,
                language: Some("de".into()),
                timeout_s: 45
            })
        );
        assert!(parse_args(&s(&["--install-plugin", "claude", "--dry-run"])).is_err());
        assert!(parse_args(&s(&["--bogus"])).is_err());
        assert!(parse_args(&s(&["--install-plugin"])).is_err());
        assert_eq!(
            parse_args(&s(&["permissions"])),
            Ok(CliCmd::Permissions { ask: false, json: false })
        );
        assert_eq!(
            parse_args(&s(&["permissions", "--ask"])),
            Ok(CliCmd::Permissions { ask: true, json: false })
        );
        assert_eq!(
            parse_args(&s(&["permissions", "--ask", "--json"])),
            Ok(CliCmd::Permissions { ask: true, json: true })
        );
        assert!(parse_args(&s(&["permissions", "--bogus"])).is_err());
        assert_eq!(
            parse_args(&s(&["look"])),
            Ok(CliCmd::Look { json: false })
        );
        assert_eq!(
            parse_args(&s(&["look", "--json"])),
            Ok(CliCmd::Look { json: true })
        );
        assert!(parse_args(&s(&["look", "--bogus"])).is_err());
    }

    #[test]
    fn rejects_invalid_recording_parameters_before_connecting() {
        for flag in ["--timeout=0", "--timeout=301", "--lang=italian", "--lang=en--GB"] {
            assert!(parse_args(&s(&["--dictate", flag])).is_err());
        }
        for flag in ["--timeout=1", "--timeout=300", "--lang=en"] {
            assert!(parse_args(&s(&["--dictate", flag])).is_ok());
        }
    }

    #[test]
    fn classifies_ipc_exit_codes() {
        assert_eq!(
            classify_ipc_error(&anyhow::anyhow!(
                "Cadence desktop app is not running (failed to connect)"
            )),
            EXIT_NOT_RUNNING
        );
        assert_eq!(
            classify_ipc_error(&anyhow::anyhow!("IPC error (-32002): dictation cancelled")),
            EXIT_CANCELLED
        );
        assert_eq!(
            classify_ipc_error(&anyhow::anyhow!("IPC error (-32000): engine not ready")),
            EXIT_ERR
        );
    }
}
