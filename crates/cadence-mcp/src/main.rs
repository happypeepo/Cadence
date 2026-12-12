use std::path::PathBuf;
use std::process::ExitCode;

use cadence_mcp::{config_dir, ipc, mcp, plugin_install};

const EXIT_OK: u8 = 0;
const EXIT_ERR: u8 = 1;

#[derive(Debug, PartialEq, Eq)]
enum Cmd {
    Stdio,
    InstallPlugin { target: String, dry_run: bool },
    Help,
    Version,
}

fn parse_args(args: &[String]) -> Result<Cmd, String> {
    if args.is_empty() {
        return Ok(Cmd::Stdio);
    }
    match args[0].as_str() {
        "--stdio" => {
            if args.len() > 1 {
                return Err(format!("unexpected argument `{}`", args[1]));
            }
            Ok(Cmd::Stdio)
        }
        "-h" | "--help" => {
            if args.len() > 1 {
                return Err("unexpected extra arguments after --help".into());
            }
            Ok(Cmd::Help)
        }
        "-V" | "--version" => {
            if args.len() > 1 {
                return Err("unexpected extra arguments after --version".into());
            }
            Ok(Cmd::Version)
        }
        "--install-plugin" => {
            let mut target: Option<String> = None;
            let mut dry_run = false;
            for arg in &args[1..] {
                if arg == "--dry-run" {
                    dry_run = true;
                } else if !arg.starts_with('-') && target.is_none() {
                    target = Some(arg.clone());
                } else {
                    return Err(format!("unknown argument for --install-plugin: {arg}"));
                }
            }
            let target = target.ok_or_else(|| {
                "missing target after --install-plugin (e.g. claude, antigravity, cursor, codex, windsurf, zed, vscode, raycast)".to_string()
            })?;
            Ok(Cmd::InstallPlugin { target, dry_run })
        }
        other => Err(format!("unknown option `{other}` (run with --help for usage)")),
    }
}

fn print_help() {
    println!(
        "cadence-mcp {} — optional stdio MCP server & plugin installer for Cadence\n\n\
         USAGE:\n\
         \tcadence-mcp [OPTIONS]\n\n\
         OPTIONS:\n\
         \t--stdio                           Run stdio MCP server (default)\n\
         \t--install-plugin <target> [--dry-run]\n\
         \t                                  Configure MCP/script integration (claude, antigravity, cursor, codex, windsurf, zed, vscode, raycast)\n\
         \t-h, --help                        Print this help\n\
         \t-V, --version                     Print version",
        env!("CARGO_PKG_VERSION")
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match parse_args(&args) {
        Ok(Cmd::Stdio) => {
            let sock = ipc::default_socket_path(&config_dir());
            match mcp::run_stdio(&sock) {
                Ok(()) => EXIT_OK,
                Err(e) => {
                    eprintln!("cadence-mcp: {e:#}");
                    EXIT_ERR
                }
            }
        }
        Ok(Cmd::InstallPlugin { target, dry_run }) => {
            let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("cadence-mcp"));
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
        Ok(Cmd::Help) => {
            print_help();
            EXIT_OK
        }
        Ok(Cmd::Version) => {
            println!("cadence-mcp {}", env!("CARGO_PKG_VERSION"));
            EXIT_OK
        }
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
    fn parses_cli_flags() {
        assert_eq!(parse_args(&s(&[])), Ok(Cmd::Stdio));
        assert_eq!(parse_args(&s(&["--stdio"])), Ok(Cmd::Stdio));
        assert_eq!(parse_args(&s(&["--help"])), Ok(Cmd::Help));
        assert_eq!(parse_args(&s(&["--version"])), Ok(Cmd::Version));
        assert_eq!(
            parse_args(&s(&["--install-plugin", "claude", "--dry-run"])),
            Ok(Cmd::InstallPlugin {
                target: "claude".into(),
                dry_run: true,
            })
        );
        assert!(parse_args(&s(&["--install-plugin"])).is_err());
        assert!(parse_args(&s(&["--bogus"])).is_err());
    }
}
