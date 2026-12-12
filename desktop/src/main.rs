// No console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use cadence_desktop_lib::ipc::{self, IpcClient, IpcMethod};
use cadence_desktop_lib::{config_dir, mcp, plugin_install};

const EXIT_OK: u8 = 0;
const EXIT_ERR: u8 = 1;
const EXIT_NOT_RUNNING: u8 = 2;
const EXIT_CANCELLED: u8 = 3;

#[derive(Debug, PartialEq, Eq)]
enum CliCmd {
    RunGui,
    Help,
    Version,
    Mcp,
    InstallPlugin {
        target: String,
        dry_run: bool,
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
    Dictate {
        no_paste: bool,
        language: Option<String>,
        timeout_s: u64,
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
        "--mcp" => {
            if filtered.len() > 1 {
                return Err("unexpected extra arguments after --mcp".into());
            }
            Ok(CliCmd::Mcp)
        }
        "--toggle" => expect_no_extra(&filtered[1..], CliCmd::Control(IpcMethod::Toggle)),
        "--start" => expect_no_extra(&filtered[1..], CliCmd::Control(IpcMethod::Start)),
        "--stop" => expect_no_extra(&filtered[1..], CliCmd::Control(IpcMethod::Stop)),
        "--cancel" => expect_no_extra(&filtered[1..], CliCmd::Control(IpcMethod::Cancel)),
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
            Ok(CliCmd::Dictate {
                no_paste,
                language,
                timeout_s: timeout_s.clamp(1, 300),
            })
        }
        "--install-plugin" => {
            let mut target: Option<String> = None;
            let mut dry_run = false;
            for &arg in &filtered[1..] {
                if arg == "--dry-run" {
                    dry_run = true;
                } else if !arg.starts_with('-') && target.is_none() {
                    target = Some(arg.to_string());
                } else {
                    return Err(format!("unknown argument for --install-plugin: {arg}"));
                }
            }
            let target = target.ok_or_else(|| {
                "missing target after --install-plugin (e.g. claude, antigravity, cursor, codex, windsurf, zed, vscode, raycast)".to_string()
            })?;
            Ok(CliCmd::InstallPlugin { target, dry_run })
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
         \t--toggle                          Toggle active dictation on the running app\n\
         \t--start                           Start dictation on the running app\n\
         \t--stop                            Stop dictation and transcribe\n\
         \t--cancel                          Cancel active dictation without transcribing\n\
         \t--status [--json]                 Show app/engine status\n\
         \t--last                            Print the most recent dictated text\n\
         \t--history [N] [--json]            Show recent N dictation entries (default 20)\n\
         \t--dictate [--no-paste] [--lang CODE] [--timeout SECS]\n\
         \t                                  Capture one utterance and print transcript\n\
         \t--mcp                             Run stdio MCP server (JSON-RPC 2.0)\n\
         \t--install-plugin <target> [--dry-run]\n\
         \t                                  Install MCP/script integration (claude, antigravity, cursor, codex, windsurf, zed, vscode, raycast)\n\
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
        CliCmd::Help => {
            print_help();
            EXIT_OK
        }
        CliCmd::Version => {
            println!("cadence-desktop {}", env!("CARGO_PKG_VERSION"));
            EXIT_OK
        }
        CliCmd::Mcp => match mcp::run_stdio(&sock) {
            Ok(()) => EXIT_OK,
            Err(e) => {
                eprintln!("cadence mcp: {e:#}");
                EXIT_ERR
            }
        },
        CliCmd::InstallPlugin { target, dry_run } => {
            let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("cadence-desktop"));
            match plugin_install::install_plugin(&target, &exe, dry_run) {
                Ok(msg) => {
                    println!("{msg}");
                    EXIT_OK
                }
                Err(e) => {
                    eprintln!("install-plugin error: {e:#}");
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
                    let lang = val["language"].as_str().unwrap_or("auto");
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
        CliCmd::Dictate {
            no_paste,
            language,
            timeout_s,
        } => {
            let timed = client.with_timeout(Duration::from_secs(timeout_s.saturating_add(15)));
            match timed.call(&IpcMethod::Dictate {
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
    fn parses_all_cli_commands_and_flags() {
        assert_eq!(parse_args(&s(&[])), Ok(CliCmd::RunGui));
        assert_eq!(parse_args(&s(&["-psn_0_12345"])), Ok(CliCmd::RunGui));
        assert_eq!(parse_args(&s(&["--help"])), Ok(CliCmd::Help));
        assert_eq!(parse_args(&s(&["--version"])), Ok(CliCmd::Version));
        assert_eq!(parse_args(&s(&["--mcp"])), Ok(CliCmd::Mcp));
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
        assert_eq!(
            parse_args(&s(&["--install-plugin", "claude", "--dry-run"])),
            Ok(CliCmd::InstallPlugin {
                target: "claude".into(),
                dry_run: true
            })
        );
        assert!(parse_args(&s(&["--bogus"])).is_err());
        assert!(parse_args(&s(&["--install-plugin"])).is_err());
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
