//! Idempotent MCP & script plugin installer for AI coding agents and launchers.
//!
//! Supported targets: `claude`, `antigravity`, `cursor`, `codex`, `windsurf`, `zed`, `vscode`, `raycast`.
//! Preserves existing servers/settings and creates a `.bak` backup before modifying existing files.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Claude,
    Antigravity,
    Cursor,
    Codex,
    Windsurf,
    Zed,
    VsCode,
    Raycast,
}

impl Target {
    fn parse(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-code" => Ok(Self::Claude),
            "antigravity" => Ok(Self::Antigravity),
            "cursor" => Ok(Self::Cursor),
            "codex" => Ok(Self::Codex),
            "windsurf" => Ok(Self::Windsurf),
            "zed" => Ok(Self::Zed),
            "vscode" | "vs-code" => Ok(Self::VsCode),
            "raycast" => Ok(Self::Raycast),
            other => bail!(
                "unknown plugin target `{other}`; supported: claude, antigravity, cursor, codex, windsurf, zed, vscode, raycast"
            ),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Antigravity => "antigravity",
            Self::Cursor => "cursor",
            Self::Codex => "codex",
            Self::Windsurf => "windsurf",
            Self::Zed => "zed",
            Self::VsCode => "vscode",
            Self::Raycast => "raycast",
        }
    }
}

/// Installs or previews the Cadence MCP / script integration for `target`.
pub fn install_plugin(target: &str, exe_path: &Path, dry_run: bool) -> Result<String> {
    let home = default_home_dir();
    let app_data = default_app_data_dir(&home);
    install_plugin_in(target, exe_path, &home, &app_data, dry_run)
}

pub(crate) fn install_plugin_in(
    target: &str,
    exe_path: &Path,
    home: &Path,
    app_data: &Path,
    dry_run: bool,
) -> Result<String> {
    let target = Target::parse(target)?;
    let exe_str = exe_path
        .to_str()
        .context("executable path is not valid UTF-8")?;

    match target {
        Target::Claude => merge_json_file(
            target.name(),
            &home.join(".claude.json"),
            "mcpServers",
            "cadence",
            json!({ "command": exe_str, "args": [] }),
            dry_run,
        ),
        Target::Antigravity => merge_json_file(
            target.name(),
            &home.join(".gemini/antigravity/mcp_config.json"),
            "mcpServers",
            "cadence",
            json!({ "command": exe_str, "args": [] }),
            dry_run,
        ),
        Target::Cursor => merge_json_file(
            target.name(),
            &home.join(".cursor/mcp.json"),
            "mcpServers",
            "cadence",
            json!({ "command": exe_str, "args": [] }),
            dry_run,
        ),
        Target::Windsurf => merge_json_file(
            target.name(),
            &home.join(".codeium/windsurf/mcp_config.json"),
            "mcpServers",
            "cadence",
            json!({ "command": exe_str, "args": [] }),
            dry_run,
        ),
        Target::Zed => {
            let rel = if cfg!(target_os = "macos") {
                "Zed/settings.json"
            } else {
                "zed/settings.json"
            };
            merge_json_file(
                target.name(),
                &app_data.join(rel),
                "context_servers",
                "cadence",
                json!({ "source": "custom", "command": exe_str, "args": [] }),
                dry_run,
            )
        }
        Target::VsCode => merge_json_file(
            target.name(),
            &app_data.join("Code/User/mcp.json"),
            "servers",
            "cadence",
            json!({ "type": "stdio", "command": exe_str, "args": [] }),
            dry_run,
        ),
        Target::Codex => merge_codex_toml(&home.join(".codex/config.toml"), exe_str, dry_run),
        Target::Raycast => {
            let dir = if cfg!(target_os = "macos") {
                app_data.join("Raycast/scripts")
            } else {
                app_data.join("raycast/scripts")
            };
            let desktop_exe = desktop_exe_for_scripts(exe_path);
            install_raycast_scripts(&dir, &desktop_exe, dry_run)
        }
    }
}

fn default_home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default()
}

fn default_app_data_dir(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else if cfg!(windows) {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData/Roaming"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"))
    }
}

fn merge_json_file(
    target_name: &str,
    path: &Path,
    container_key: &str,
    server_key: &str,
    entry: Value,
    dry_run: bool,
) -> Result<String> {
    let mut root = if path.exists() {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("reading existing config {}", path.display()))?;
        if raw.trim().is_empty() {
            Map::new()
        } else {
            let parsed: Value = serde_json::from_str(&raw)
                .with_context(|| format!("parsing existing JSON in {}", path.display()))?;
            match parsed {
                Value::Object(map) => map,
                _ => bail!("expected JSON object at root of {}", path.display()),
            }
        }
    } else {
        Map::new()
    };

    let servers_val = root
        .entry(container_key.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    let servers = servers_val.as_object_mut().with_context(|| {
        format!(
            "expected `{container_key}` to be a JSON object in {}",
            path.display()
        )
    })?;

    if servers.get(server_key) == Some(&entry) {
        return Ok(format!(
            "{target_name}: already configured at {}",
            path.display()
        ));
    }

    servers.insert(server_key.to_string(), entry);
    let mut out = serde_json::to_string_pretty(&Value::Object(root))?;
    out.push('\n');

    write_with_backup(target_name, path, out.as_bytes(), dry_run)
}

fn merge_codex_toml(path: &Path, exe_str: &str, dry_run: bool) -> Result<String> {
    let mut root: toml::Table = if path.exists() {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("reading existing config {}", path.display()))?;
        if raw.trim().is_empty() {
            toml::Table::new()
        } else {
            toml::from_str(&raw)
                .with_context(|| format!("parsing existing TOML in {}", path.display()))?
        }
    } else {
        toml::Table::new()
    };

    let mut cadence_tbl = toml::Table::new();
    cadence_tbl.insert("command".into(), toml::Value::String(exe_str.to_string()));
    cadence_tbl.insert("args".into(), toml::Value::Array(Vec::new()));
    let desired = toml::Value::Table(cadence_tbl);

    let servers_val = root
        .entry("mcp_servers".to_string())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    let servers = servers_val.as_table_mut().with_context(|| {
        format!("expected `[mcp_servers]` to be a TOML table in {}", path.display())
    })?;

    if servers.get("cadence") == Some(&desired) {
        return Ok(format!("codex: already configured at {}", path.display()));
    }

    servers.insert("cadence".into(), desired);
    let mut out = toml::to_string_pretty(&root)?;
    if !out.ends_with('\n') {
        out.push('\n');
    }

    write_with_backup("codex", path, out.as_bytes(), dry_run)
}

fn desktop_exe_for_scripts(mcp_exe: &Path) -> String {
    let bin_name = if cfg!(windows) {
        "cadence-desktop.exe"
    } else {
        "cadence-desktop"
    };
    let sibling = mcp_exe.with_file_name(bin_name);
    if sibling.exists() {
        return sibling.to_string_lossy().into_owned();
    }
    if cfg!(target_os = "macos") {
        let app_bin = Path::new("/Applications/Cadence.app/Contents/MacOS/cadence-desktop");
        if app_bin.exists() {
            return app_bin.to_string_lossy().into_owned();
        }
    }
    "cadence-desktop".to_string()
}

fn install_raycast_scripts(dir: &Path, exe_str: &str, dry_run: bool) -> Result<String> {
    let quoted_exe = posix_single_quote(exe_str);
    let scripts = [
        (
            "cadence-toggle.sh",
            "Cadence Toggle Dictation",
            "silent",
            "--toggle",
        ),
        (
            "cadence-cancel.sh",
            "Cadence Cancel Dictation",
            "silent",
            "--cancel",
        ),
        (
            "cadence-last.sh",
            "Cadence Last Dictation",
            "compact",
            "--last",
        ),
    ];

    let mut summaries = Vec::with_capacity(scripts.len());
    for (filename, title, mode, flag) in scripts {
        let path = dir.join(filename);
        let content = format!(
            "#!/usr/bin/env bash\n\
             # @raycast.schemaVersion 1\n\
             # @raycast.title {title}\n\
             # @raycast.mode {mode}\n\
             # @raycast.packageName Cadence\n\n\
             exec {quoted_exe} {flag}\n"
        );
        if path.exists() && std::fs::read(&path).ok().as_deref() == Some(content.as_bytes()) {
            summaries.push(format!("unchanged: {}", path.display()));
            continue;
        }
        let msg = write_with_backup("raycast", &path, content.as_bytes(), dry_run)?;
        #[cfg(unix)]
        if !dry_run {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                .with_context(|| format!("setting executable mode on {}", path.display()))?;
        }
        summaries.push(msg);
    }
    Ok(summaries.join("\n"))
}

fn posix_single_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

fn backup_path(path: &Path) -> PathBuf {
    let mut raw: OsString = path.as_os_str().to_os_string();
    raw.push(".bak");
    PathBuf::from(raw)
}

fn write_with_backup(
    target_name: &str,
    path: &Path,
    bytes: &[u8],
    dry_run: bool,
) -> Result<String> {
    if dry_run {
        let preview = String::from_utf8_lossy(bytes);
        return Ok(format!(
            "[dry-run] {target_name}: would write {}\n{preview}",
            path.display()
        ));
    }

    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating config directory {}", parent.display()))?;
    }

    let mut backed_up = false;
    if path.exists() {
        let bak = backup_path(path);
        std::fs::copy(path, &bak)
            .with_context(|| format!("creating backup {}", bak.display()))?;
        backed_up = true;
    }

    let tmp = {
        let mut raw: OsString = path.as_os_str().to_os_string();
        raw.push(format!(".{}.tmp", std::process::id()));
        PathBuf::from(raw)
    };
    std::fs::write(&tmp, bytes).with_context(|| format!("writing temp file {}", tmp.display()))?;
    std::fs::rename(&tmp, path)
        .with_context(|| format!("installing config file {}", path.display()))?;

    if backed_up {
        Ok(format!(
            "{target_name}: updated {} (backup at {})",
            path.display(),
            backup_path(path).display()
        ))
    } else {
        Ok(format!("{target_name}: wrote {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dirs(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("cad-plug-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let app_data = root.join("appdata");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&app_data).unwrap();
        (root, home, app_data)
    }

    #[test]
    fn json_merge_is_idempotent_preserves_servers_and_creates_backup() {
        let (root, home, app_data) = temp_dirs("json");
        let exe = Path::new("/usr/local/bin/cadence-mcp");
        let claude_path = home.join(".claude.json");

        std::fs::write(
            &claude_path,
            r#"{
  "theme": "dark",
  "mcpServers": {
    "github": { "command": "npx", "args": ["-y", "github-mcp"] }
  }
}
"#,
        )
        .unwrap();

        // Dry run must not alter the file or create a backup.
        let dry = install_plugin_in("claude", exe, &home, &app_data, true).unwrap();
        assert!(dry.contains("[dry-run]"));
        assert!(!backup_path(&claude_path).exists());

        // Real write creates .bak and preserves "github" + "theme".
        let res1 = install_plugin_in("claude", exe, &home, &app_data, false).unwrap();
        assert!(res1.contains("updated"));
        assert!(backup_path(&claude_path).exists());

        let parsed: Value =
            serde_json::from_str(&std::fs::read_to_string(&claude_path).unwrap()).unwrap();
        assert_eq!(parsed["theme"], "dark");
        assert_eq!(parsed["mcpServers"]["github"]["command"], "npx");
        assert_eq!(
            parsed["mcpServers"]["cadence"]["command"],
            exe.to_string_lossy().as_ref()
        );
        assert_eq!(parsed["mcpServers"]["cadence"]["args"], json!([]));

        // Second run is idempotent and does not touch .bak.
        std::fs::write(backup_path(&claude_path), b"sentinel-bak").unwrap();
        let res2 = install_plugin_in("claude", exe, &home, &app_data, false).unwrap();
        assert!(res2.contains("already configured"));
        assert_eq!(
            std::fs::read(backup_path(&claude_path)).unwrap(),
            b"sentinel-bak"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn codex_toml_merge_is_idempotent_and_preserves_existing_servers() {
        let (root, home, app_data) = temp_dirs("codex");
        let exe = Path::new("/usr/local/bin/cadence-mcp");
        let codex_path = home.join(".codex/config.toml");
        std::fs::create_dir_all(codex_path.parent().unwrap()).unwrap();
        std::fs::write(
            &codex_path,
            "model = \"o3\"\n\n[mcp_servers.other]\ncommand = \"other-mcp\"\n",
        )
        .unwrap();

        let res1 = install_plugin_in("codex", exe, &home, &app_data, false).unwrap();
        assert!(res1.contains("updated"));
        assert!(backup_path(&codex_path).exists());

        let tbl: toml::Table =
            toml::from_str(&std::fs::read_to_string(&codex_path).unwrap()).unwrap();
        assert_eq!(tbl["model"].as_str(), Some("o3"));
        assert_eq!(
            tbl["mcp_servers"]["other"]["command"].as_str(),
            Some("other-mcp")
        );
        assert_eq!(
            tbl["mcp_servers"]["cadence"]["command"].as_str(),
            Some("/usr/local/bin/cadence-mcp")
        );
        assert_eq!(tbl["mcp_servers"]["cadence"]["args"].as_array().map(Vec::len), Some(0));

        let res2 = install_plugin_in("codex", exe, &home, &app_data, false).unwrap();
        assert!(res2.contains("already configured"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn installs_all_supported_targets_and_rejects_unknown() {
        let (root, home, app_data) = temp_dirs("all");
        let exe = Path::new("/tmp/My App/cadence-mcp");

        for target in [
            "claude",
            "antigravity",
            "cursor",
            "codex",
            "windsurf",
            "zed",
            "vscode",
            "raycast",
        ] {
            let out = install_plugin_in(target, exe, &home, &app_data, false).unwrap();
            assert!(!out.is_empty());
        }

        // Verify VS Code uses "servers" with "type": "stdio", Zed uses "context_servers".
        let vscode: Value = serde_json::from_str(
            &std::fs::read_to_string(app_data.join("Code/User/mcp.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(vscode["servers"]["cadence"]["type"], "stdio");

        let zed_rel = if cfg!(target_os = "macos") {
            "Zed/settings.json"
        } else {
            "zed/settings.json"
        };
        let zed: Value =
            serde_json::from_str(&std::fs::read_to_string(app_data.join(zed_rel)).unwrap())
                .unwrap();
        assert_eq!(zed["context_servers"]["cadence"]["source"], "custom");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let raycast_dir = if cfg!(target_os = "macos") {
                app_data.join("Raycast/scripts")
            } else {
                app_data.join("raycast/scripts")
            };
            let script = raycast_dir.join("cadence-toggle.sh");
            let mode = std::fs::metadata(&script).unwrap().permissions().mode() & 0o111;
            assert_ne!(mode, 0);
            let body = std::fs::read_to_string(&script).unwrap();
            assert!(body.contains("--toggle"));
            assert!(!body.contains("cadence-mcp"));
        }

        assert!(install_plugin_in("nonexistent", exe, &home, &app_data, true).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }
}
