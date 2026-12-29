# Cadence v0.4 Windows & Linux Comprehensive Testing Suite

Manual + CLI verification specification for **Windows x64**, **Linux x64 (X11)**, and **Linux x64 (Wayland)** targeting **`v0.4`**.

Organized into **8 self-contained test groups** mapped 1:1 to community testing issues on GitHub. Pick any single group — you do not need to run the entire suite at once.

See [README.md](README.md) for getting a build, running [`tools/testing/run_smoke.py`](../../tools/testing/run_smoke.py), and privacy rules.

> **Safe testing tip:** Run manual tests with an isolated profile so your everyday settings aren't affected:
> - **Linux:** `XDG_CONFIG_HOME=/tmp/cadence-test-profile XDG_STATE_HOME=/tmp/cadence-test-state cadence-desktop`
> - **Windows (PowerShell):** `$env:APPDATA = "$env:TEMP\cadence-test-profile"; .\cadence-desktop.exe`

---

## Group 1: Install, Startup, Tray, Default Hotkeys, Diagnostics & Power

**Scope:** First-run install, startup stability, Linux `ksni` system tray (GTK-free), default shortcuts, CLI flags, POSIX signals, bare-modifier push-to-talk, launch-at-login, `v0.4` diagnostic subcommands (`permissions`, `look`), and battery-aware throttling.

**Preconditions:** Fresh isolated profile (no `settings.json`).

| ID | Test Case | Steps | Expected Result | Platforms |
| --- | --- | --- | --- | --- |
| T1.1 | Version & help CLI | Run `cadence-desktop --version` and `cadence-desktop --help`. | Prints valid version (`0.4.x`), exits `0`, lists documented flags & subcommands (`--toggle`, `--cancel`, `--last`, `--dictate`, `--transcribe`, `--notes`, `--check-update`, `permissions`, `look`). | Win, X11, Wayland |
| T1.2 | Clean startup & tray icon | Launch `cadence-desktop` with empty profile. | Opens window with zero panic/crash; system tray icon renders and menu actions respond (Linux uses `ksni` backend with no GTK error). | Win, X11, Wayland |
| T1.3 | Default hotkey (no WM conflict) | Inspect *Settings → Hotkey* on fresh profile, then test saving a custom hotkey and restarting. | **Windows:** defaults to `Alt+Space`. **Linux:** defaults to `Control+Alt+Space` (avoids WM window-menu conflict). Custom saved hotkey persists across restarts. | Win, X11, Wayland |
| T1.4 | Upgraded profile hotkey preserved | Place a `settings.json` with `"hotkey": "Alt+Space"` in profile dir, launch app on Linux. | Existing user setting is preserved verbatim (never overwritten by new default). | Linux X11/Wayland |
| T1.5 | Bare-modifier PTT & `Esc` cancel | Switch hotkey to a bare modifier (e.g., Right Alt / Caps Lock where supported), hold to speak, press `Esc` mid-utterance. | Recording starts/stops cleanly; `Esc` cancels without saving or typing text. | Win, X11, Wayland |
| T1.6 | CLI control & signals | With app running, execute `--status`, `--toggle`, `--cancel`, `--last`; on Linux also send `SIGUSR1` (toggle) and `SIGUSR2` (cancel). Also test `--status --json` when app is stopped. | Commands reach running instance over local IPC/named pipe (`0600` socket on Linux) with no duplicate process launched; stopped app exits `2` cleanly. | Win, X11, Wayland |
| T1.7 | Launch at login & clean quit | Toggle *Launch at login* on and off; quit from tray menu. | Registers/removes autostart entry cleanly (keep off for portable Q3 builds); process exits promptly with no orphaned engine host process. | Win, X11, Wayland |
| T1.8 | Idle memory & auto-sleep | Leave app idle for 6+ minutes after one dictation (default 5 min sleep). | Engine host exits cleanly (drops host RAM/CPU to ~0) and wakes cleanly on next dictation. | Win, X11, Wayland |
| T1.9 | Diagnostic CLI (`permissions`, `look`) | Run `cadence-desktop permissions` and `cadence-desktop look` from terminal (without `--ask`). | Prints OS permission statuses and focused-field diagnostic (`focused_app`, `is_secure_field`, editable target status) non-interactively with exit code `0` and no modal hangs. | Win, X11, Wayland |
| T1.10 | Battery-aware throttling | On a laptop, unplug AC power (`AC` → `Battery`) and reconnect while observing engine idle auto-sleep and Notetaker visual-diff polling. | Detects battery power (`UPower`/sysfs on Linux, `GetSystemPowerStatus` on Windows); tightens idle sleep and slows Notetaker polling on battery; restores normal timings on AC. | Win, X11, Wayland |

**Platform notes:**
- **Linux Wayland:** Record whether `Control+Alt+Space` can be grabbed globally on your compositor (GNOME, KDE, Sway, Hyprland) or if binding `cadence-desktop --toggle` in compositor shortcuts is required.
- **Windows:** Note SmartScreen prompt wording and whether tray icon remains responsive after Sleep/Resume.

---

## Group 2: Core Dictation, Whisper Mode, Endpointing, Natural Commands & GPU/Catalog

**Scope:** Local GGUF transcription accuracy, GPU capability reporting (`vulkan`/`cuda`/`cpu`), vocabulary bias hints, opt-in Whisper `large-v3-turbo` / Parakeet V3 catalog entries, Whisper Mode across engines, dictation-tuned Smart Turn v3 endpointing, 14-language & natural voice commands with safe confirmation gating, and custom triggers.

**Preconditions:** Model installed (`nano-q4-gguf` or portable `v0.4` `nano-q3-gguf`). Microphone granted.

| ID | Test Case | Steps | Expected Result | Platforms |
| --- | --- | --- | --- | --- |
| T2.1 | Basic English dictation | Hold/toggle hotkey and say: `"The meeting is on Tuesday at three thirty PM."` | Live status banner updates; accurate punctuated transcript appears on Home; `Copy` works. | Win, X11, Wayland |
| T2.2 | Silence & background noise guard | Hold hotkey for 3 s in silence, then 3 s with fan/keyboard noise only. | Produces empty / `"no speech"` (no phantom hallucinations like `"Thank you for watching."`). | Win, X11, Wayland |
| T2.3 | Whisper Mode — soft speech | Enable *Whisper Mode* in Settings; speak softly (~arm's length or whispered) and compare against Whisper Mode off. | Lifts soft speech intelligibly across **all** engines (`nano-q3-gguf`, `nano-q4-gguf`), without clipping or amplifying pure silence into text. | Win, X11, Wayland |
| T2.4 | Legacy `quiet_gain` migration | Write `"quiet_gain": true` (no `"whisper_mode"`) into `settings.json` and launch. | App loads with *Whisper Mode* enabled seamlessly. | Win, X11, Wayland |
| T2.5 | Endpointing — mid-sentence pause | Enable wake/hands-free or live VAD; say `"Let's review the architecture"` → pause **~700–850 ms** → `"before shipping tomorrow."` | Dictation profile does **not** cut off mid-sentence during the brief thinking pause; combines cleanly. | Win, X11, Wayland |
| T2.6 | Endpointing — short command | Speak a short <1.5 s phrase (`"Stop listening"`) and go silent. | Endpoints promptly (~550–900 ms), without stalling until the hard timeout. | Win, X11, Wayland |
| T2.7 | 14-language voice commands | Enable *Voice commands*; switch to 3+ languages (e.g. `fr`, `de`, `es`, `ja`, `zh`, `ar`, `ko`) and test localized `"stop listening"`, `"new line"`, and `"switch to English"` with native punctuation. | Recognized cleanly as commands when spoken alone; ordinary sentences containing command words (e.g. `"Je vais envoyer le mail"`) are **not** intercepted. | Win, X11, Wayland |
| T2.8 | Custom command triggers | In *Settings → Voice commands*, add custom trigger `"take a break"` → *Stop listening* (and one language-scoped trigger). Restart and verify persistence. | Exact phrase triggers action; partial sentence `"let's take a break later"` dictates normally; trigger persists in `settings.json`. | Win, X11, Wayland |
| T2.9 | Bluetooth / audio device switch | Start a recording, disconnect/reconnect Bluetooth mic or switch default input device, then record again. | Recovers cleanly without crashing or permanently locking audio capture. | Win, X11, Wayland |
| T2.10 | Natural voice commands & safe confirmation gate | Enable natural voice commands; test (a) safe paraphrase (`"start a new paragraph"`), (b) destructive command (`"please send this"` / `"erase that last sentence"`), and (c) long prose sentence (> 8 words) containing `"send"` or `"delete"`. | Safe paraphrase acts cleanly; destructive commands **never** auto-act (always require explicit confirmation before firing, expiring after TTL if unconfirmed); long dictation sentences are never intercepted. | Win, X11, Wayland |
| T2.11 | GPU GGUF capability, vocab hints & expanded catalog | Inspect `cadence-gguf-host` `info` backend field (`vulkan`/`cuda`/`cpu`), test custom dictionary terms with GGUF dictation, and check opt-in Whisper `large-v3-turbo` / Parakeet V3 catalog entries in `models.toml`. | Host reports active GPU/CPU backend accurately; `hints_used` is strictly truthful; opt-in catalog entries load cleanly without breaking default engine selection. | Win, X11, Wayland |

---

## Group 3: Text Insertion, Wayland `libei` Layouts, Selection Rewrites, LLM Modes & Active-Repo Context

**Scope:** Safe clipboard fallback, experimental Windows UIA & Linux AT-SPI + Wayland `libei` non-US layout delivery, cross-OS selection rewrites (`Ctrl+Alt+R`), per-app writing-style overrides, opt-in local/BYOK LLM Modes, automatic active-repo context, spoken dev syntax prose safety, and explicit History *Learn Correction*.

**Preconditions:** Test in a plain text editor (Notepad / gedit / Kate) **and** a browser rich-text editor (Chrome/Edge/Firefox) — never test against important unsaved documents.

| ID | Test Case | Steps | Expected Result | Platforms |
| --- | --- | --- | --- | --- |
| T3.1 | Non-destructive clipboard copy | Copy `"KEEP_ME"` to clipboard; dictate a sentence; use `Copy` only when needed. | Dictating alone does not overwrite `"KEEP_ME"` in clipboard. | Win, X11, Wayland |
| T3.2 | Experimental direct insertion | Launch with `CADENCE_EXPERIMENTAL_INSERT=1`; dictate into plain text field AND browser rich-text editor. | Text inserts into the original focused field without clobbering unrelated windows; clear refusal message if target is unsupported/password. | Win (UIA), Linux (AT-SPI) |
| T3.3 | Wayland helper fallback messaging | On Wayland, test with and without `wl-copy` / `wl-paste` / `wtype` / `ydotool` / `dotool` installed. | Shows clear actionable message guiding user to use `Copy` or install helper when absent. | Linux Wayland |
| T3.4 | Selection rewrite capture & replace | Open *Tools → Selection rewrite*; click *Capture selection* (`Ctrl+Alt+R`), select text in editor, press `Ctrl+Alt+R`; edit preview; arm replace; return to unchanged selection and press `Ctrl+Alt+R`. | Captures selected text (≤ 6,000 bytes), previews change, and replaces in original field cleanly. | Win, X11, Wayland |
| T3.5 | Selection rewrite focus-change safety | Capture a selection, arm replace, then **switch to a different window or change selection** before pressing `Ctrl+Alt+R`. | Refuses replacement cleanly (`"The original field or selection changed. Use Copy."`) — never pastes into the wrong app. | Win, X11, Wayland |
| T3.6 | Per-app writing-style overrides | Bind an app ID (`Code.exe` on Win, `WM_CLASS` on Linux) to *Lowercase* or *Verbatim* and another editor to *Standard*. Dictate the same phrase in both. | Each app applies its own configured writing style override. | Win, X11, Wayland |
| T3.7 | Spoken dev syntax — code & prose safety | Enable *Dev syntax* + *Remove fillers* + *Standard* style. Dictate: (a) `"um open main dot rs"`, (b) `"cargo build dash dash release"`, (c) `"She looked at Google dot com."`, (d) `"He felt a fat arrow hit him."`, (e) `"These are not equals in my book."`, (f) `"Hash deface the wall."`, (g) `"Dash Dash Release."`, (h) French mode `"voir google dot com"`. | (a) `Open main.rs.`; (b) `cargo build --release` (no added period/cap); (c) no `looked@google.com`; (d–g) ordinary prose stays untouched; (h) untouched in French. | Win, X11, Wayland |
| T3.8 | Explicit History *Learn Correction* | Enable History, dictate a sentence, edit a single word in History. Test both **Dismiss** and **Learn**. Also corrupt `dictionary.toml` with invalid syntax and click **Learn**. | Never auto-learns silently; **Learn** adds rule only on click; invalid `dictionary.toml` refuses overwrite instead of wiping existing rules. | Win, X11, Wayland |
| T3.9 | Wayland `libei` & non-US layout fallback | On Wayland with `CADENCE_EXPERIMENTAL_INSERT=1`: (a) run `tools/linux-test/wayland-e2e.sh`; (b) switch keyboard layout to AZERTY (`fr`), QWERTZ (`de`), or Dvorak and dictate ASCII + accented text (`"café, naïve — 100%"`); (c) check restore token permissions. | US QWERTY uses direct ASCII `libei`; non-US layouts automatically route through non-destructive `wl-copy` snapshot/restore + `Ctrl+V` over `libei` with zero scrambled characters; AT-SPI re-verifies focus before keystrokes; token file is mode `0600`. | Linux Wayland |
| T3.10 | Opt-in Local / BYOK LLM Modes | Verify LLM Modes are **off by default**. Configure a local loopback server (Ollama / `llama.cpp` / local MLX) or HTTPS BYOK endpoint; test starter modes (Clean Prose / Concise Email / Technical Notes), a prompt-injection dictation, non-loopback HTTP rejection, and server-offline fallback. | Zero network traffic while disabled; rejects non-HTTPS remote endpoints and non-loopback local URLs; prompt-injection text is edited rather than executed; API key never logged; falls back to original transcript on timeout/error. | Win, X11, Wayland |
| T3.11 | Automatic active-repo context | Enable active-repo context; focus VS Code, Cursor, Zed, Ghostty, or Neovim in a git repo containing custom identifiers and a `.env` file; dictate those identifiers, then switch to another repo. | Detects repo root locally without MCP/IPC; injects bounded vocabulary (≤ 64 terms / 48 chars); excludes `.git/`, `target/`, `node_modules/`, and `.env`/secret files; cache refreshes on repo switch. | Win, X11, Wayland |

---

## Group 4: Cadence Draw Overlays, One Euro Smoothing & Screen Capture

**Scope:** Opt-in cross-platform Draw overlay (`Ctrl+Alt+D`), One Euro adaptive stroke smoothing, Windows DXGI/Win32 & Linux X11/Portal/PipeWire capture, shortcuts, multi-monitor & HiDPI scaling, History attachments, and `allow_notes_read` privacy gate.

**Preconditions:** Enable **Draw** in *Home → Screen & Notes*. Note your monitor count and display scale factor (100%, 125%, 150%, 200%).

| ID | Test Case | Steps | Expected Result | Platforms |
| --- | --- | --- | --- | --- |
| T4.1 | Draw disabled by default | Launch with fresh profile, press `Ctrl+Alt+D` or check Home; run `--history --json`. | Draw is off by default; no overlay or screen-capture permission prompt fires on startup; no Draw attachment paths leak. | Win, X11, Wayland |
| T4.2 | Launch overlay & draw strokes | Enable Draw, press `Ctrl+Alt+D`, circle an element on screen. | Transparent overlay appears over active app without crashing; anti-aliased stroke renders smoothly and is excluded from the captured background crop (no double-drawn stroke). | Win, X11, Wayland |
| T4.3 | In-overlay keyboard shortcuts | While overlay is open, press `1`–`4` (Amber/Coral/Mint/Sky), draw two strokes, press `Ctrl+Z` (undo), then `Return` (done) and retry with `Esc`. | Color switches, `Ctrl+Z` undoes last stroke, `Return` saves cleanly, `Esc` dismisses without leaving a stuck topmost window. Underlying app keeps focus if supported. | Win, X11, Wayland |
| T4.4 | Multi-monitor & HiDPI scaling | If using 2+ displays or fractional scaling (125%/150%/200%), move pointer to secondary monitor, press `Ctrl+Alt+D`, circle a small button. | Overlay opens on pointer's monitor; saved PNG crop matches the exact circled region with no offset/clipping. | Win, X11, Wayland |
| T4.5 | History attachment & `allow_notes_read` gate | Enable History + Draw, complete a dictation with a drawing; inspect History tab and run IPC `history` / `last_draw` with `allow_notes_read = false` then `true`. | Thumbnail displays inline in History & opens in Lightbox; IPC omits/redacts `attachments` paths when `allow_notes_read = false` and exposes them when `true`. | Win, X11, Wayland |
| T4.6 | One Euro adaptive stroke smoothing | Slowly trace a straight underline, then rapidly circle a UI control at full speed. | Slow strokes show visibly reduced hand jitter; rapid circles stay responsive with no rubber-band lag or corner cutting. | Win, X11, Wayland |

**Platform notes:**
- **Linux Wayland:** Record whether `xdg-desktop-portal` shows a capture prompt, whether PipeWire stream closes cleanly on `Esc`, and your compositor name/version.
- **Windows:** Test with maximized GPU-accelerated apps (Edge/Chrome/VS Code) to verify DXGI capture doesn't produce black frames.

---

## Group 5: Local Notetaker, Dual System Audio & Exports

**Scope:** Continuous local meeting recording, Windows WASAPI loopback / Linux PipeWire `.monitor` dual-channel capture, `Me`/`Remote` labeling, RMS speaker-bleed suppression, auto-screenshots, long-note stability, atomic non-ASCII Markdown export, and `0700` directory permissions.

**Preconditions:** Enable **Notes** in *Settings*. Prepare a test video/podcast audio clip to play as simulated remote speech (do not record unconsented real calls).

| ID | Test Case | Steps | Expected Result | Platforms |
| --- | --- | --- | --- | --- |
| T5.1 | Basic mic-only note | Start a note in **Notes** tab, speak for 60+ s, add text in *My thoughts*, stop. | Segments stream live, UI remains responsive (no disk-fsync stutter), word count & transcript persist after restarting Cadence. | Win, X11, Wayland |
| T5.2 | Dual system audio (`Me`/`Remote`) | Enable `notetaker_system_audio`; play remote speech via speakers **and** headphones (USB/Bluetooth if available) while speaking intermittently into mic. | Windows uses WASAPI loopback; Linux uses PipeWire/PulseAudio `.monitor` (`pactl list sources short`). Transcript shows distinct `Me` and `Remote` labels; speaker bleed does not duplicate loud remote audio as `Me`. | Win, X11, Wayland |
| T5.3 | Auto-screenshots & stability gate | During a note, switch slides/windows cleanly and scroll slowly past a page. | Captures distinct slide changes inline (settles after scroll stops), deduplicates unchanged frames, and does not silently stop at 120 shots. Click thumbnail to test Lightbox (`Prev`/`Next`/`Copy`/`Esc`). | Win, X11, Wayland |
| T5.4 | Mid-note quit & error recovery | Start a note, capture 2+ segments, then quit Cadence cleanly from tray (or force-disconnect mic). Reopen Cadence. | Previously captured segments and buffered tail are preserved on disk (never replaced by an empty placeholder). | Win, X11, Wayland |
| T5.5 | Atomic export & non-ASCII titles | Export two notes titled `"会議メモ"` and `"ミーティング"` to the same folder as `.md`. | Each export creates its own disambiguated `*_assets/` directory (no image overwrites); attempting to overwrite an existing `.md` fails safely; no partial file left behind on error. | Win, X11, Wayland |
| T5.6 | Note directory permissions (Linux) | Inspect permissions with `stat -c '%a %n' ~/.config/dev.cadence.desktop/notes ~/.config/dev.cadence.desktop/notes/*` (adjust if custom `XDG_CONFIG_HOME`). | Notes root and per-note directories are `700` (`0700`); PNG/Markdown files are `600`. | Linux X11/Wayland |
| T5.7 | Gated `--notes` CLI & privacy default | Run `cadence-desktop --notes --json` with `allow_notes_read = false` (default), then `true`. | Fails/refuses cleanly when `false`; returns valid JSON list when `true`. | Win, X11, Wayland |

---

## Group 6: Media File Transcription, VAD Subtitles & Diarization

**Scope:** General audio/video decoding via `ffmpeg`, non-zero exit & stderr propagation, actionable missing-`ffmpeg` error, SRT/VTT escaping, Silero VAD speech-aligned cues, and `--diarize` CLI flag.

**Preconditions:** Test with a short non-private `.wav`, `.mp3`, `.m4a`, `.mp4`, `.mkv`, `.flac`, `.ogg`, or `.webm` clip.

| ID | Test Case | Steps | Expected Result | Platforms |
| --- | --- | --- | --- | --- |
| T6.1 | 16 kHz mono WAV (no `ffmpeg`) | Transcribe a 16 kHz mono PCM16 `.wav` via *Tools* tab and via `--transcribe test.wav --engine nano-q4-gguf`. | Works with zero `ffmpeg` subprocess; accurate text output. | Win, X11, Wayland |
| T6.2 | General audio/video formats | Transcribe `.mp3`, `.m4a`, `.mp4`, `.mov`, `.flac`, `.ogg`, `.webm`, `.mkv` with `ffmpeg` installed. | Decodes via `ffmpeg` streaming with no huge temp files; outputs clean transcript. | Win, X11, Wayland |
| T6.3 | Missing `ffmpeg` error message | Temporarily hide `ffmpeg` from `PATH` and try transcribing an `.mp3` or `.mp4`. | Displays clear actionable error mentioning **Install ffmpeg** (e.g., `sudo apt install ffmpeg` on Ubuntu/Debian) — never `"Empty audio"`. | Win, X11, Wayland |
| T6.4 | Truncated / corrupt media error | Create a deliberately truncated `.mp4` (smoke harness does this automatically) and transcribe it. | Returns **non-zero exit** with `ffmpeg` exit status and stderr snippet — never silently succeeds with partial text. | Win, X11, Wayland |
| T6.5 | Export formats & SRT/VTT escaping | Export results to `.txt`, `.md`, `.srt`, `.vtt`, `.json`. Test/inspect cue text containing `<`, `>`, `&`, `-->`, and blank lines. | Files never overwrite existing paths; SRT/VTT cues remain valid in VLC/mpv (blank lines collapsed, `-->` neutralized, VTT escapes `&`/`<`/`>`). | Win, X11, Wayland |
| T6.6 | UI copy & timing accuracy | Inspect *Tools* file transcription UI copy; transcribe a clip with 2 s leading silence, speech, 3 s gap, speech. | Copy lists WAV/MP3/M4A/MP4/MOV/FLAC/OGG/WebM/MKV & `.srt`/`.vtt` exports. With Silero VAD installed, cues start/end tightly around speech (`timing_mode: "vad"` in JSON); without VAD, falls back cleanly to 6–30 s chunks. | Win, X11, Wayland |
| T6.7 | `--diarize` flag | Run `--transcribe clip.wav --engine nano-q4-gguf --diarize` with no speaker-embedding model installed (and optionally with one installed). | Fails with a clear, actionable message when optional embedding model is absent (never crashes/panics). | Win, X11, Wayland |

---

## Group 7: Wake Word, 60s Enrollment, Privacy Blacklist & Universal Password-Field Guard

**Scope:** Bundled `hey_cadence.onnx` offline loading, 60-second custom wake-phrase enrollment, per-app / private-browser privacy blacklist, and the `v0.4` universal password-field privacy guard across dictation, wake word, Notetaker, History, and LLM Modes/rewrites.

**Preconditions:** Microphone active; a password manager (e.g., KeePassXC / Bitwarden / 1Password) or test app + browser with Incognito/Private window and a page containing `<input type="password">`.

| ID | Test Case | Steps | Expected Result | Platforms |
| --- | --- | --- | --- | --- |
| T7.1 | Bundled `hey_cadence.onnx` | Enable wake word offline; say `"hey cadence"` followed by a short sentence. | Built-in model loads with zero download/missing-model error and triggers listening reliably; unrelated speech stays ignored. | Win, X11, Wayland |
| T7.2 | 60s custom phrase enrollment | Run **60s voice enrollment** in *Settings* with a custom 2–3 word phrase, then test 5 triggers + 5 non-trigger sentences. | Enrollment completes without timeout/crash, persists locally across restart, triggers on enrolled phrase, rejects unrelated speech. | Win, X11, Wayland |
| T7.3 | Built-in password manager block | With `privacy_blacklist_enabled = true`, focus KeePassXC / Bitwarden / 1Password while wake word and Notetaker are active. | App detects focused window ID (`exe` on Win, `WM_CLASS` on Linux), pauses wake word & Notetaker capture, skips History, blocks LLM/AI rewrites, and resumes when focus leaves. | Win, X11, Wayland |
| T7.4 | Private/Incognito browser block | Open an Incognito / Private window in Chrome, Edge, or Firefox with `privacy_block_private_windows = true`. | Pauses listening/recording while private window is focused; resumes on normal browser window. | Win, X11, Wayland |
| T7.5 | Custom blacklist entry | Add a plain test app (e.g., `notepad.exe` or `gnome-text-editor` / `kate`) to `privacy_blacklist`, focus it, and remove it. | Blocks while listed and focused; normal operation returns immediately after removing or defocusing. | Win, X11, Wayland |
| T7.6 | Universal password-field privacy guard & `look` | Focus an `<input type="password">` inside a **normal (non-incognito)** browser tab or native app login dialog while wake word / Notetaker / LLM Modes are enabled; also inspect via `cadence-desktop look`. | `is_secure_field` reports `true` (AT-SPI `Role::PasswordText` on Linux, UIA `IsPassword` on Windows); pauses dictation/wake word/Notetaker, skips History, blocks LLM/AI rewrites, and refuses insertion regardless of app name; resumes immediately upon leaving the password field. | Win, X11, Wayland |

**Platform notes:**
- **Linux Wayland:** Active window detection (`WM_CLASS` / title) depends on compositor support (e.g., XWayland vs native Wayland), while AT-SPI `Role::PasswordText` provides secure-field detection when accessibility is enabled. Please explicitly report your compositor and `cadence-desktop look` output!

---

## Group 8: Auto-Updater, Package Manifests & Portable Q3 `v0.4` Bundle

**Scope:** `--check-update` CLI & GUI flow, fail-closed SHA-256 verification, package manager manifests (Winget, Scoop, `.deb`, AUR, Flatpak), and the refreshed `v0.4` portable Q3 archive integrity.

**Preconditions:** Internet access for live update check (use `--skip-network` in `run_smoke.py` for offline checks).

| ID | Test Case | Steps | Expected Result | Platforms |
| --- | --- | --- | --- | --- |
| T8.1 | Update check CLI | Run `cadence-desktop --check-update` and `cadence-desktop --check-update --json`. | Exits `0` with clear up-to-date or available release info; JSON output parses cleanly with version/asset fields. | Win, X11, Wayland |
| T8.2 | Automatic update check off by default | Launch fresh profile; inspect *Settings → Updates*. | Background auto-check is **off** until explicitly enabled by the user. | Win, X11, Wayland |
| T8.3 | SHA-256 fail-closed verification | Verify downloaded release artifact against attached `.sha256`; test updater/verifier with a tampered checksum or missing manifest (never execute tampered file). | Matching digest passes; tampered digest or missing `.sha256` fails closed with clear error and refuses to install/open. | Win, X11, Wayland |
| T8.4 | Package manifest sanity | Inspect/validate relevant manifest under `packaging/`: `winget/`, `scoop/`, `aur/`, `flatpak/`, or install/uninstall the `.deb` on Ubuntu/Debian. | Manifest schema validates cleanly; `.deb` installs dependencies (`libxdo`, ALSA, etc.) and uninstalls cleanly leaving no stray files under `/usr`. | Win, Linux |
| T8.5 | Portable Q3 `v0.4` bundle integrity | Extract portable `v0.4` Q3 archive into a writable folder; run `sha256sum -c Cadence-*-Q3.sha256` (Win: `Get-FileHash`) and internal `SHA256SUMS`; launch via `Start Cadence Q3.cmd` / `./start-cadence-q3.sh`. | All SHA-256 digests pass; `profile/` stays isolated inside extracted folder; `nano-Q3_K_M-text.gguf` and bundled `bin/hey_cadence.onnx` load offline with no missing files. | Win, Linux |
| T8.6 | Custom `package.py` check (devs) | Run `python3 -m unittest discover -s tools/gguf-q3 -p 'test_*.py'`. | All tests pass (`--version`, `v0.4` metadata, SHA manifest, `hey_cadence.onnx` bundling). | Win, Linux |

---

## Copy-Paste Test Report Template

```markdown
### Environment
- **Build / commit:** (e.g. `v0.4.0` or commit hash)
- **OS & version:** (e.g. Windows 11 24H2 / Ubuntu 24.04.1 LTS)
- **Desktop / display server:** (e.g. Explorer / GNOME 46 Wayland / KDE Plasma 6 X11)
- **Keyboard layout:** (e.g. US QWERTY / FR AZERTY / DE QWERTZ)
- **Audio stack & devices:** (e.g. WASAPI USB headset / PipeWire 1.0.5 Bluetooth + built-in)
- **Hardware & power:** (CPU, RAM, GPU, AC/Battery, monitor count & scaling)

### Results
| Test ID | Status (`Pass` / `Fail` / `Partial` / `N/A`) | Notes |
| --- | --- | --- |
| T#.# | | |

### Smoke Harness Output (`run_smoke.py`)
<details><summary>Output</summary>

```text
(paste run_smoke.py markdown or terminal output here — redact any personal paths/info)
```

</details>

### Bugs / Edge Cases / UX Friction
- ...
```
