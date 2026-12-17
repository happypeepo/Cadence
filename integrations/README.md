# Cadence Integrations & Quick-Start Guide

Cadence (`v0.2.2`) exposes local **CLI control flags** and **Unix signals** (`SIGUSR1` / `SIGUSR2`) on `cadence-desktop`, plus an **optional separate MCP add-on binary** (`cadence-mcp`, not bundled in the main desktop installers) so coding agents, editors, launchers, and Linux Wayland compositors can drive offline dictation through a local connection. A connected app or agent may forward what it receives to its own provider.

## Choose access in Cadence

External controls are off by default. Bringing an already-running window forward works even when other commands are disabled. These grants cover local clients under the same user account, including CLI scripts and MCP. There is no per-agent isolation. Enable only the operations you intend to use.

| Task | Required in addition to external controls |
|---|---|
| Check status | No content permission. Status excludes dictated text. |
| Return speech as text with `cadence_dictate` or `--dictate --no-paste` | External microphone. Text-only requests never dispatch commands or read clipboard content. |
| Start or toggle a recording, including via Raycast or a Unix signal | External microphone and external insertion. Automatic insertion also depends on a verifiable target. |
| Stop or cancel an external recording | External microphone. A local hotkey or wake session cannot be controlled this way. |
| Retrieve saved text with Last or History | Text history and external history access |
| Read vocabulary or snippets | External vocabulary read |
| Change vocabulary, snippets, engine or language | External vocabulary write |

Check these permissions again after upgrading. If a grant is denied, use the desktop settings. A client cannot grant itself access.

## Prerequisites

1. **Cadence desktop app is running** (from `/Applications/Cadence.app`, your OS package, or `cadence-desktop`).
2. **For Raycast / Wayland CLI shortcuts, `cadence-desktop` is on your `PATH`** (or replace `"cadence-desktop"` with the full path):
   - **macOS (`.app` bundle):** `/Applications/Cadence.app/Contents/MacOS/cadence-desktop`
     ```bash
     sudo ln -sf /Applications/Cadence.app/Contents/MacOS/cadence-desktop /usr/local/bin/cadence-desktop
     ```
   - **Linux:** `/usr/bin/cadence-desktop` (`.deb`) or wherever you unpacked `cadence-desktop`.
   - **Windows:** `%LOCALAPPDATA%\Programs\Cadence\cadence-desktop.exe` (or add its folder to `PATH`).
3. **For coding-agent MCP integrations (`cadence-mcp`, optional download):**
   - Use a matching published standalone archive if available, or install directly from source.
     ```bash
     cargo install --path crates/cadence-mcp
     ```
   - Configure any supported editor/agent automatically with:
     ```bash
     cadence-mcp --install-plugin <claude|antigravity|cursor|codex|windsurf|zed|vscode|raycast> [--dry-run]
     ```

### Available MCP Tools & Resources

When launched (`cadence-mcp` / `cadence-mcp --stdio`), the optional MCP server speaks JSON-RPC 2.0 over stdio and bridges to the running `cadence-desktop` app over the local Unix socket / Windows named pipe:

| Tool / Resource | Purpose |
|---|---|
| `cadence_status` | Engine readiness, active language, recording state |
| `cadence_dictate` | Record and return transcript (`no_paste: true` by default so text goes straight to the agent) |
| `cadence_get_last` | Fetch the most recent saved utterance |
| `cadence_search_history` | Search recent local transcripts (`history.jsonl`) |
| `cadence_sync_workspace_vocab` | Locally index repo filenames, stems, and crates into Cadence's workspace vocabulary overlay |
| `cadence_add_dictionary_term` | Add a persistent replacement rule to `dictionary.toml` |
| `cadence_list_snippets` / `cadence_add_snippet` | List or add voice-triggered text expansion snippets |
| `cadence_control` | Trigger `toggle`, `start`, `stop`, `cancel`, or `focus` |
| `cadence://status`, `cadence://history/recent`, `cadence://dictionary` | Read-only MCP resources |

---

## 1. Claude Code

This repo ships a ready-to-use plugin under [`integrations/claude-code/`](claude-code/):

- **Add via CLI:**
  ```bash
  claude mcp add cadence -- cadence-mcp
  ```
- **Or load the plugin bundle directly:**
  Point Claude Code at `integrations/claude-code` (contains `.claude-plugin/plugin.json`, `.mcp.json`, and skills `/voice`, `/voice-sync`, `/voice-history`), or copy `integrations/claude-code/skills/*` into `~/.claude/skills/`.

## 2. Antigravity

[`integrations/antigravity/`](antigravity/) packages `plugin.json`, `mcp_config.json`, and `skills/cadence-voice/SKILL.md`:

- **Project-scoped:** copy `integrations/antigravity/` to `.agents/plugins/cadence/` in your repository.
- **Global:** copy `integrations/antigravity/` to `~/.gemini/config/plugins/cadence/`.
- **MCP-only:** add the `"cadence"` entry from [`integrations/antigravity/mcp_config.json`](antigravity/mcp_config.json) into `~/.gemini/config/mcp_config.json`.

## 3. Cursor

1. Copy [`integrations/cursor/mcp.json`](cursor/mcp.json) to `.cursor/mcp.json` (project) or merge its `"cadence"` entry into `~/.cursor/mcp.json` (global):
   ```json
   {
     "mcpServers": {
       "cadence": {
         "command": "cadence-mcp",
         "args": []
       }
     }
   }
   ```
2. Copy [`integrations/cursor/rules/cadence-voice.mdc`](cursor/rules/cadence-voice.mdc) into `.cursor/rules/cadence-voice.mdc`.

## 4. Codex CLI

1. Append [`integrations/codex/config.toml`](codex/config.toml) to `~/.codex/config.toml`:
   ```toml
   [mcp_servers.cadence]
   command = "cadence-mcp"
   args = []
   ```
2. Copy [`integrations/codex/skills/cadence-voice/SKILL.md`](codex/skills/cadence-voice/SKILL.md) to `~/.codex/skills/cadence-voice/SKILL.md` (or `.agents/skills/cadence-voice/SKILL.md`).

## 5. Windsurf

Add Cadence to `~/.codeium/windsurf/mcp_config.json`:

```json
{
  "mcpServers": {
    "cadence": {
      "command": "cadence-mcp",
      "args": []
    }
  }
}
```

## 6. Zed

Add Cadence to `~/.config/zed/settings.json` under `context_servers`:

```json
{
  "context_servers": {
    "cadence": {
      "command": "cadence-mcp",
      "args": []
    }
  }
}
```

## 7. VS Code

Add Cadence to `.vscode/mcp.json` (workspace) or your VS Code user `mcp.json`:

```json
{
  "servers": {
    "cadence": {
      "type": "stdio",
      "command": "cadence-mcp",
      "args": []
    }
  }
}
```

## 8. Raycast (macOS)

[`integrations/raycast/`](raycast/) provides three executable Script Commands:

- `cadence-toggle.sh` — Start or stop dictation (`cadence-desktop --toggle`)
- `cadence-cancel.sh` — Cancel active recording without pasting (`cadence-desktop --cancel`)
- `cadence-last.sh` — Fetch the latest transcript (`cadence-desktop --last`) and copy it to the macOS pasteboard

**Setup:** Open **Raycast Settings → Extensions → Script Commands → Add Directories** and select `integrations/raycast/`. Bind hotkeys to each command in Raycast as desired.

## 9. Linux Wayland (Hyprland, Sway, GNOME)

Wayland compositors restrict global X11 key grabbing, so bind compositor shortcuts directly to Cadence's CLI flags (`--toggle`, `--cancel`) or Unix signals (`SIGUSR1` = toggle, `SIGUSR2` = cancel).

For Wayland clipboard & paste insertion, install `wl-clipboard` (`wl-copy` / `wl-paste`) plus one of `wtype`, `ydotool`, or `dotool`.

### Hyprland (`~/.config/hypr/hyprland.conf`)

```ini
bind = ALT, SPACE, exec, cadence-desktop --toggle
bind = ALT SHIFT, SPACE, exec, cadence-desktop --cancel
```

Or with Unix signals (using the PID file written at `${XDG_CONFIG_HOME:-$HOME/.config}/dev.cadence.desktop/cadence.pid`):

```ini
bind = ALT, SPACE, exec, kill -USR1 "$(cat "${XDG_CONFIG_HOME:-$HOME/.config}/dev.cadence.desktop/cadence.pid")"
bind = ALT SHIFT, SPACE, exec, kill -USR2 "$(cat "${XDG_CONFIG_HOME:-$HOME/.config}/dev.cadence.desktop/cadence.pid")"
```

### Sway (`~/.config/sway/config`)

```ini
bindsym Mod1+space exec cadence-desktop --toggle
bindsym Mod1+Shift+space exec cadence-desktop --cancel
```

Signal variant:

```ini
bindsym Mod1+space exec pkill -USR1 -x cadence-desktop
bindsym Mod1+Shift+space exec pkill -USR2 -x cadence-desktop
```

### GNOME

Open **Settings → Keyboard → View and Customize Shortcuts → Custom Shortcuts** and add:

- **Toggle Cadence Dictation:** Command `cadence-desktop --toggle` (e.g. `Super+Alt+Space`)
- **Cancel Cadence Dictation:** Command `cadence-desktop --cancel` (e.g. `Super+Escape`)

Or via `gsettings` / signal:

```bash
kill -USR1 "$(cat "${XDG_CONFIG_HOME:-$HOME/.config}/dev.cadence.desktop/cadence.pid")"
kill -USR2 "$(cat "${XDG_CONFIG_HOME:-$HOME/.config}/dev.cadence.desktop/cadence.pid")"
```
