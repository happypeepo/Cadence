# Changelog

All notable changes to Cadence are documented in this file.

## [0.4.0] - 2026-12-29

**License:** PolyForm Noncommercial 1.0.0 · **Tag:** `v0.4.0`

Cadence `v0.4.0` expands local speech engines (**Nano Q3 MLX encoder speedups**, **GPU GGUF `vulkan`/`cuda` backend reporting**, opt-in **Whisper `large-v3-turbo` & Parakeet V3 GGUF** catalog + vocabulary hints, and **Apple Speech 54 locales** via `DictationTranscriber`), adds **opt-in local/BYOK LLM Modes**, **automatic active-repo context**, **natural voice commands with a confirmation gate** (plus 14-language + custom triggers), **WeSpeaker ONNX speaker diarization** with Notetaker device-only & per-browser audio capture, **Linux Wayland verified `libei` delivery** (including non-US keyboard layouts), **universal password-field privacy guard**, **battery-aware throttling**, **One Euro Draw smoothing**, and cross-OS editing & testing harnesses.

### Added
- **Nano Q3 MLX encoder speedups (`crates/cadence-nano`):** Load-time `gate/up` and `q/k/v` projection fusion (quantized + dense), load-time BatchNorm folding into `depthwise_conv`, compiled SwiGLU / Conformer GLU / half-step residual chains, and `async_eval` pipelining with zero extra steady-state RAM.
- **Expanded GGUF engine catalog, GPU reporting & vocabulary hints (`crates/cadence-gguf`, `models.toml`):** Optional `vulkan` and `cuda` build features with truthful active-backend reporting (`metal`/`vulkan`/`cuda`/`cpu`), opt-in pinned **Whisper `large-v3-turbo`** (`whisper-large-v3-turbo-gguf`) and **Parakeet TDT 0.6B v3** (`parakeet-v3-gguf`) catalog entries, native `RunOptions::vocabulary` biasing for Whisper/Parakeet, and conservative post-decode vocabulary correction for Cohere Nano v2 (preserving verbatim multi-word spans) with truthful `hints_used` telemetry.
- **Portable Q3 GGUF `v0.4` packaging (`tools/gguf-q3`):** Updated portable Windows/Linux Q3 packager for `v0.4` with bundled `hey_cadence.onnx` (`HEY_CADENCE_SHA256` verified), internal `SHA256SUMS`, and isolated profile launchers.
- **Opt-in local / BYOK LLM Modes (`desktop/src/llm_modes.rs`):** Strictly opt-in (`settings.llm_modes.enabled = false`) post-dictation cleanup supporting local Ollama, `llama.cpp`, local MLX, and HTTPS BYOK endpoints with loopback/HTTPS URL validation, prompt-injection boundaries, secret redaction, privacy-blacklist gating, and safe fallback to the original transcript.
- **Opt-in automatic active-repo context (`desktop/src/repo_context.rs`):** Local editor/terminal window detection (VS Code, Cursor, Zed, Ghostty, iTerm2, Terminal, Neovim) and bounded `.git` walk with secret/env exclusions and TTL caching (`< 1 ms` cache hits), merging workspace terms into ASR vocabulary hints when `settings.auto_repo_context` is enabled and the app is not privacy-blacklisted.
- **Opt-in natural voice commands & confirmation gate (`desktop/src/intent.rs`, `desktop/src/commands.rs`):** Pluggable `LexicalIntentClassifier` + optional local int8 ONNX `OnnxIntentClassifier` behind a calibrated `ConfidenceGate` and expiring `PendingConfirmation` TTL so destructive intents (`Send`, `DeleteThat`, risky `Undo`) never auto-act without explicit confirmation.
- **Universal password-field guard, non-US Wayland layout routing & battery throttling (`desktop/src/privacy.rs`, `desktop/src/insert/`, `desktop/src/power.rs`):** Cross-OS `is_secure_field` detection (macOS `AXSecureTextField`, Linux AT-SPI `PasswordText`, Windows UIA `IsPassword`) that pauses capture and blocks delivery/AI regardless of app name; automatic clipboard snapshot/restore + `Ctrl+V` fallback over Wayland `libei` for non-US keyboard layouts (AZERTY/QWERTZ/Dvorak); battery-aware engine idle-sleep and Notetaker screenshot-poll throttling (`settings.battery_throttling = true`); One Euro stroke smoothing in Cadence Draw; and diagnostic CLI flags (`--diagnose` / `--verify-setup`).
- **Apple Speech `DictationTranscriber` fallback (macOS 26):** `CadenceCore` prefers `SpeechTranscriber` and falls back to `DictationTranscriber` for locales only supported there (expanding `apple-speech` from 30 to 54 locales, including Arabic, Greek, Hindi, Dutch, Polish, and Vietnamese).
- **Linux Wayland verified `libei` delivery fallback:** Pure-Rust `reis` + `zbus` client (`desktop/src/insert/wayland_ei.rs`) connecting via XDG RemoteDesktop Portal (with `0600` saved restore token) or Mutter EIS (`CADENCE_LINUX_INPUT=mutter`) as a fallback behind AT-SPI focus verification when `EditableText.InsertText` fails on Wayland.
- **Headless GNOME Shell Wayland E2E harness & unified `v0.4` QA/CI matrix:** Isolated `tools/linux-test/wayland-session.sh` and `tools/linux-test/wayland-e2e.sh` (plus `desktop/examples/insert_linux.rs`), unified `v0.4` roadmap plan (`docs/superpowers/plans/2026-12-29-v04-full-roadmap.md`), expanded cross-OS CI checks, and updated native Windows/Linux checklists.
- **Speaker diarization & Notetaker device-only capture:** Pinned WeSpeaker ONNX acoustic diarizer wired into Notetaker and Tools, plus Notetaker device-only mode, per-browser/app audio capture, and Bluetooth tap sample-rate fallback.
- **Voice commands, endpointing & Whisper Mode:** 14-language voice commands with custom triggers, dictation-tuned endpointing, cross-engine Whisper Mode, and VAD speech-aligned SRT/VTT subtitle cues.
- **Cross-platform editing & testing suite:** Cross-OS per-app writing-style overrides and Windows/Linux selection rewrites, plus the contributor Windows/Linux testing suite and CLI smoke harness (`tools/testing/run_smoke.py`).

### Fixed
- **macOS Electron/Chromium text box discovery:** Dictation now finds the text box in Electron and Chromium desktop apps such as Claude and Codex by asking each app to expose its text fields on activation.
- **v0.3.x hardening:** Eliminated `dev_syntax` prose false positives, hardened bias-hint trie roots/caching and Apple Speech `contextualStrings`, bounded Notetaker PCM buffers with atomic Markdown export and `0700` note dirs, propagated `ffmpeg` exit failures with SRT/VTT escaping, and switched Linux's default hotkey to `Control+Alt+Space`.

### Privacy & Known Limits
- **Private by default:** `llm_modes.enabled`, `auto_repo_context`, `natural_commands`, `draw_enabled`, `notetaker_enabled`, `notetaker_system_audio`, `allow_notes_read`, `dev_syntax`, automatic update checks, and Windows experimental insert all default to `false`. The universal password-field guard and `battery_throttling` are on by default.
- **Signing & hardware sign-off:** Apple Silicon macOS is verified end-to-end (ad hoc signed, no Apple notarization). Windows x64 and Linux x64 builds are unsigned; Wayland `libei`, Windows UIA, Draw, Notes, system audio, and CLI diagnostics are covered by CI/automated harnesses, with physical Windows/Linux desktop hardware sign-off still pending.

## [0.3.0] - 2026-12-18

**License:** PolyForm Noncommercial 1.0.0 · **Tag:** `v0.3.0` (`9cd6904`, merged to `main` at `b50ccf9`)

Cadence `v0.3.0` adds **100% local visual dictation & meeting notes** (Cadence Draw + Local Notetaker with dual system-audio `Me`/`Remote` labels), **higher technical-writing accuracy** (BPE prefix-trie bias hints, opt-in spoken dev syntax, explicit Learn Correction), **per-app privacy blacklist**, **bundled `hey_cadence.onnx` + 60s custom wake-word enrollment**, **verified auto-updater & package manager manifests**, a **Linux startup crash fix**, and **expanded Windows UIA field insertion**.

### Added
- **Cadence Draw (100% local, opt-in):**
  - Press `Control+Option+D` (customizable in *Home → Screen & Notes*) before or during dictation to annotate directly over any app (`Amber`, `Coral`, `Mint`, `Sky`, `⌘Z` undo, `Esc` done).
  - Multi-display support on macOS: opens the overlay, shot dock, and Notetaker captures on the screen under the pointer, keeping the dock above the overlay.
  - Native Windows DXGI/Win32 and Linux X11/Portal/PipeWire capture & overlay implementations (`x11rb` build fix included).
  - Anti-aliased halo strokes (`0600` pure-Rust PNGs), native macOS draggable thumbnail dock (`NSDraggingSource`), inline Home/History galleries, and full-screen Lightbox zoom.
- **Local Notetaker with Auto-Screenshots & Dual System Audio (100% local, opt-in):**
  - New **Notes** tab for continuous offline meeting/lecture recording reusing `capture`, `Segmenter`, and `EngineManager`.
  - Dual system / meeting audio capture (`desktop/src/system_audio.rs`, opt-in `notetaker_system_audio = false`): macOS 14.2+ CoreAudio Process Tap (`NSAudioCaptureUsageDescription` declared in `Info.plist`) with virtual loopback fallback, Windows WASAPI loopback, and Linux PipeWire/PulseAudio `.monitor` source.
  - Separate mic and system-audio segmenters with an RMS speaker-bleed gate for **`Me`** / **`Remote`** labels in Notes and Markdown exports.
  - Deterministic visual change detector (`desktop/src/visual_diff.rs`) with `64×36` luma tile MAD + 64-bit `dHash`, stability gating, and perceptual deduplication.
  - Inline transcript-aligned screenshots, **My thoughts** editor, **Screenshots** gallery, Lightbox, Markdown + `_assets/` export, optional macOS 26 local summaries, and gated CLI `--notes`, IPC (`notes_list`, `note_get`, `last_draw`), and MCP tools (`cadence_list_notes`, `cadence_get_note`).
- **General Media File Transcription & Subtitles:**
  - Extended local file transcription beyond 16 kHz mono WAV to `.mp3`, `.m4a`, `.mp4`, `.mov`, `.aac`, `.flac`, `.ogg`, `.opus`, `.webm`, `.mkv` using macOS `afconvert` with `ffmpeg` streaming fallback (checks `/opt/homebrew/bin` and `/usr/local/bin` on macOS for Finder-launched apps).
  - Exports to `.srt`, `.vtt`, `.md`, `.txt`, and `.json` in both the app and CLI (`--transcribe FILE --engine MODEL [--format ...]`).
- **Engine Vocabulary Bias Hints (Nano MLX):**
  - Zero-allocation BPE prefix-trie logit biasing (`crates/cadence-nano/src/bias.rs`, `β = 2.0`) fed from `dictionary.toml` targets and workspace vocabulary (capped at 64 terms / 48 chars), plus Python engine host `vocabulary` hint handling fix.
- **Spoken Dev Syntax (opt-in, pure Rust):**
  - Deterministic formatter (`desktop/src/dev_syntax.rs`) gated behind `settings.dev_syntax = false` covering casing directives, CLI flags, files/paths/emails, code symbols, and hex colors while preserving `raw_text` in history.
- **Explicit "Learn Correction" in History:**
  - Word-level LCS diff extractor (`desktop/src/learn.rs`) suggests 1–3 word substitutions only after explicit user confirmation (`Learn` / `Dismiss`), with a `dictionary.toml` parse-failure guard so corrupted files are never silently overwritten.
- **Per-App Privacy Blacklist:**
  - Default-blocks password managers and private browser windows (plus user-added apps): pauses wake word, skips history/notes, and blocks AI rewrites.
- **Wake Word Enrollment & Bundling:**
  - Bundles `hey_cadence.onnx` and adds 60-second in-app few-shot custom wake-phrase enrollment.
- **Verified Auto-Updater & Package Manifests:**
  - Built-in SHA-256 verified update checker (`--check-update`, opt-in background check) plus Homebrew Cask, Winget, Scoop, AUR, and Flatpak manifest templates & CI generator (`packaging/`, `desktop/scripts/gen_manifests.py`).
- **Quantization Holdout Evals:**
  - Published Q3/Q2/Q1 holdout benchmark results in [`docs/quant_report.md`](docs/quant_report.md) and `results/quant_*.{json,jsonl}`, removing stale `v0.1`/Q4 reports.

### Fixed
- **Linux startup crash:** Switched `tray-icon` to the `ksni` backend and removed GTK from `Cargo.lock`.
- **Linux Draw overlay build:** Fixed `x11rb::COPY_DEPTH_FROM_PARENT` type in `desktop/src/draw_overlay.rs`.
- **Windows field insertion (experimental):** Added opt-in Windows UI Automation typing (`CADENCE_EXPERIMENTAL_INSERT=1`) with browser rich-text support and longer confirmation windows.
- **System audio & macOS permissions:** Fixed `StreamResampler::push_into` buffer loss, matched CoreAudio tap device by UID, added `NSAudioCaptureUsageDescription`, and resolved Homebrew `ffmpeg` outside `PATH`.
- **Draw capture:** Fixed click-through (`setIgnoresMouseEvents(false)`), screen-recording settings fallback when macOS won't re-prompt, and multi-display pointer-screen selection.

### Privacy & Known Limits
- **Private by default:** `draw_enabled`, `notetaker_enabled`, `notetaker_system_audio`, `allow_notes_read`, `dev_syntax`, automatic update checks, and Windows experimental insert all default to `false`.
- **macOS vs Win/Linux testing:** Draw, Notes, system audio, and the auto-updater are verified on macOS; Windows and Linux have passed CI/automated tests, with native desktop hardware verification still pending.
- **Portable Q3 builds:** The `228 MB` portable Windows/Linux Q3 bundles have not been rebuilt for `v0.3.0` yet (`v0.3.0` installers download the `335 MB` Q4 GGUF model on first use; `v0.2.2` portable Q3 builds still work).
- **Deferred:** Opt-in local/BYOK LLM Modes, cross-OS selection rewrites, and automatic active-repo context remain on the [roadmap](docs/future-scope.md).

## [0.2.2] - 2026-12-17
- Redesigned Threshold desktop UI with live words on Home, settings on Home, and macOS notch stop button.
- Added 228 MB text-only portable Nano Q3 GGUF builds for Windows and Linux x64 (`6.48%` 14-language FLEURS average).
- Added opt-in English writing styles, filler/false-start cleanup, macOS selection rewrites, quiet-speech gain boost, Bluetooth audio-glitch recovery, and local WAV / stdin CLI transcription (`--transcribe`).
- Shipped the `heycadence.xyz` product site with in-browser WebGPU Nano Q3 playground.

## [0.2.1] - 2026-12-14
- Privacy-by-default onboarding (history, audio saving, wake word, commands, clipboard variables, and external controls default off).
- Verified complete-clip audio saving, original-text restoration on retry preview, retired legacy cache cleanup, and [Apple Silicon validation report](docs/v0.2.1.md).

## [0.2.0] - 2026-12-13
- Custom dictionary, voice snippets, workspace vocabulary overlay, searchable local history with WAV replay, and timed WAV retention.
- Compact Nano Q3 MLX (219 MB), idle auto-sleep/pre-wake, digital-silence guards, and SHA-256 verification/repair.
- Non-destructive clipboard, cross-OS insertion, media ducking/auto-pause, modifier-only PTT, CLI & `SIGUSR1/2`, local IPC, and standalone `cadence-mcp`.
