//! Optional standalone MCP server, workspace vocabulary scanner, and agent plugin installer
//! for Cadence. Bridges to the running `cadence-desktop` app over its local IPC socket/pipe.

use std::path::PathBuf;

#[allow(dead_code)]
#[path = "../../../desktop/src/ipc.rs"]
pub mod ipc;
pub mod mcp;
pub mod plugin_install;
pub mod vocab;

/// Returns Cadence's config directory (`dev.cadence.desktop`), matching `cadence-desktop`.
pub fn config_dir() -> PathBuf {
    let home = || PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let base = if cfg!(target_os = "macos") {
        home().join("Library/Application Support")
    } else if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default())
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home().join(".config"))
    };
    base.join("dev.cadence.desktop")
}
