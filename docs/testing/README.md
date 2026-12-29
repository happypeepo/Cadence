# Cadence Windows & Linux Community Testing Guide

Cadence is developed primarily on Apple Silicon macOS, so **native Windows x64 and Linux x64 (X11 + Wayland) testing** is one of the highest-impact ways to contribute. You do not need to write Rust to help — picking up one test group, running it on your machine, and posting your results on its GitHub issue is genuinely huge.

- **Full test matrix (8 groups):** [windows-linux-suite.md](windows-linux-suite.md)
- **Automated CLI smoke harness:** [`tools/testing/run_smoke.py`](../../tools/testing/run_smoke.py) (pure Python 3 stdlib, zero external deps, isolated temp profile)
- **Quick release matrix:** [verify-checklist.md](../../tools/verify-checklist.md)
- **Build from source:** [CONTRIBUTING.md](../../CONTRIBUTING.md)

---

## 1. Pick a Build to Test

**Option A — Prebuilt Release (fastest)**
Download the latest build from [GitHub Releases](https://github.com/happypeepo/Cadence/releases/latest):
- **Windows x64:** `cadence-desktop_*_x64-setup.exe` (downloads the 335 MB Q4 GGUF model on first run) or the `v0.4` portable Q3 `.zip` (228 MB bundled, includes `hey_cadence.onnx`).
- **Ubuntu / Debian x64:** `cadence-desktop_*_amd64.deb`
- **Other Linux x64:** `Cadence_*_x86_64-linux.tar.gz`

> Unsigned public preview: Windows SmartScreen may ask you to click **More info → Run anyway**.

**Option B — Build from `v0.4` / `main` (tests latest `v0.4` changes)**
Requires Rust 1.95 and platform audio/GUI libraries listed in [CONTRIBUTING.md](../../CONTRIBUTING.md):

```bash
cargo build --release -p cadence-desktop -p cadence-gguf
# Binary: target/release/cadence-desktop (Windows: target\release\cadence-desktop.exe)
```

---

## 2. Run the Automated CLI Smoke Harness (2 minutes)

The smoke harness runs safe, non-destructive CLI checks (`--version`, `--help`, `--status`, `permissions`, `look`, Draw/Notetaker/privacy defaults, `--transcribe` error/diarize paths, and updater checks) using a **temporary isolated profile** (`XDG_CONFIG_HOME` / `XDG_STATE_HOME` / `APPDATA`). It never modifies your real Cadence settings, history, notes, or Wayland restore tokens, and cleans up all temporary files on exit.

**Linux (bash):**
```bash
python3 tools/testing/run_smoke.py --bin ./target/release/cadence-desktop
```

**Windows (PowerShell):**
```powershell
python tools/testing/run_smoke.py --bin .\target\release\cadence-desktop.exe
```

Useful flags:
- `--groups 1,4,5,6,7,8` — run only specific test groups (default: `all`).
- `--skip-network` — skip `--check-update --json` when testing fully offline.
- `--md-out report.md` — save a copy-ready Markdown report for pasting into a GitHub issue comment.
- `--json-out report.json` — save machine-readable results.

---

## 3. Collect Sanitized Environment Info

The smoke harness prints this automatically. If you want to collect it manually without running Python:

**Linux (bash):**
```bash
echo "OS: $(. /etc/os-release 2>/dev/null && echo "$PRETTY_NAME" || uname -sr)"
echo "Arch: $(uname -m)"
echo "Session: ${XDG_SESSION_TYPE:-unknown} | Wayland: ${WAYLAND_DISPLAY:-none} | X11: ${DISPLAY:-none}"
echo "Desktop: ${XDG_CURRENT_DESKTOP:-unknown}"
echo "ffmpeg: $(command -v ffmpeg >/dev/null 2>&1 && ffmpeg -version | head -n1 || echo missing)"
echo "Monitor sources: $(command -v pactl >/dev/null 2>&1 && pactl list sources short | grep -c '\.monitor' || echo unknown)"
```

**Windows (PowerShell):**
```powershell
Get-ComputerInfo OsName, OsVersion, OsArchitecture
if (Get-Command ffmpeg -ErrorAction SilentlyContinue) { ffmpeg -version | Select-Object -First 1 } else { "ffmpeg: missing" }
```

---

## 4. Pick a Test Group & Report Results

1. Browse the open **`testing`** issues (or start at the Windows & Linux Community Verification Tracker issue).
2. Comment on the issue to say which OS/DE you are testing (e.g., *"Testing on Ubuntu 24.04 Wayland / GNOME 46"* or *"Testing on Windows 11 24H2 x64"*).
3. Run the numbered checks in [windows-linux-suite.md](windows-linux-suite.md) for that group and mark each **Pass**, **Fail**, **Partial**, or **N/A**.
4. Paste the Markdown report block (from `run_smoke.py` or the template in the issue).
5. Found a real bug? Open a separate issue using the **Bug Report** template and link it back to the test group issue.

> **Privacy rule:** Never attach personal microphone recordings, private meeting transcripts, screenshots showing private apps/tokens, or your `profile/` directory to a public GitHub issue. Redact usernames/hostnames from logs.
