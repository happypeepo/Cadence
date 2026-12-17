# Cadence v0.3 Release Notes

**Branch:** `v0.3` (from `v0.2.2` / `f3341e1`)  
**Date:** 2026-12-18  
**License:** PolyForm Noncommercial 1.0.0

Cadence `v0.3` brings **100% local visual dictation & meeting notes** (Cadence Draw + Local Notetaker), **higher technical-writing accuracy** (engine-level BPE prefix-trie bias hints, opt-in spoken dev syntax, and explicit Learn Correction), a **critical Linux startup crash fix**, and **expanded Windows UI Automation field insertion**.

---

## Highlights & New Features

### 1. Cadence Draw (100% Local, Opt-In)
- Press `Control+Option+D` (customizable in *Home → Screen & Notes*) before or during dictation to annotate directly over any app (`Amber`, `Coral`, `Mint`, `Sky`, `⌘Z` undo, `Esc` done).
- Automatically pads and clamps crop bounds, merges rapid nearby strokes into one composite (`600 ms` / `40 pt` window), excludes the overlay during capture so strokes never double-capture, composites anti-aliased capsules with a dark contrast halo (`0.11–0.80 ms` on Apple M4), and writes `0600` PNGs in pure Rust with zero new dependencies.
- Native macOS draggable thumbnail dock (`NSDraggingSource` + `public.png` & `public.file-url`), inline Home/History galleries, and full-screen Lightbox zoom.

### 2. Local Notetaker with Auto-Screenshots, Dual System Audio & Me/Remote Labels (100% Local, Opt-In)
- New **Notes** tab for continuous offline meeting and lecture recording (Google Meet, Zoom, Teams, etc.), reusing Cadence's existing `capture`, `Segmenter`, and `EngineManager`.
- **Dual system / meeting audio capture (`desktop/src/system_audio.rs`, opt-in `notetaker_system_audio = false` by default):**
  - **macOS 14.2+:** native CoreAudio Process Tap (`AudioHardwareCreateProcessTap` + private aggregate device, captures remote callers even on headphones) with automatic fallback to virtual loopback devices (`BlackHole 2ch`, `Loopback Audio`, `Soundflower`).
  - **Windows:** native `cpal` WASAPI loopback on the default output device.
  - **Linux:** PipeWire / PulseAudio `.monitor` input source.
  - **Zero-ML `Me` vs `Remote` speaker attribution:** runs separate mic and system-audio segmenters with an RMS speaker-bleed gate (`should_suppress_mic_bleed`) so speaker playback doesn't duplicate remote callers as `Me`. Renders `Me` / `Remote` badges in Notes and exports `**[MM:SS] Me:**` / `**[MM:SS] Remote:**` in Markdown, with a clear consent reminder banner.
- Zero-ML deterministic visual change detector (`desktop/src/visual_diff.rs`): `64×36` luma probes at `0.5 Hz` via `8×6` tile MAD + 64-bit `dHash`, `500 ms` scroll/animation stability gating, and 5-frame perceptual deduplication (`100%` TPR, `0%` FPR on 30-scenario benchmark, `0.074%` CPU at `0.5 Hz`).
- Inline transcript-aligned screenshots, **My thoughts** editor, **Screenshots** gallery, click-to-zoom Lightbox (`Prev`/`Next`/`Copy`/`Esc`), atomic `.md` + sibling `_assets/` export, and optional macOS 26 local summaries (`cadence-apple-host --rewrite`).
- New CLI `--notes [N] [--json]`, IPC routes (`notes_list`, `note_get`, `last_draw`), and MCP tools (`cadence_list_notes`, `cadence_get_note`) gated behind `allow_notes_read = false` by default.

### 3. General Media File Transcription & SRT/VTT Timestamps
- Extended local file transcription (`desktop/src/files.rs`, `tools.rs`, `main.rs`) beyond 16 kHz mono WAV to general audio and video files (`.mp3`, `.m4a`, `.mp4`, `.mov`, `.aac`, `.flac`, `.ogg`, `.opus`, `.webm`, `.mkv`, and stereo/non-16k WAVs) using native macOS `afconvert` with automatic `ffmpeg` streaming fallback (zero temp files for video).
- Captures segment-level timestamps (`TimedSegment`) and supports safe non-overwriting exports to **`.srt`**, **`.vtt`**, **`.md`**, **`.txt`**, and **`.json`** in both the desktop app and CLI (`--transcribe FILE --engine MODEL [--format text|srt|vtt|md|json]`).

### 4. Engine Vocabulary Bias Hints (BPE Prefix-Trie Logit Biasing)
- Feeds user `dictionary.toml` targets and active workspace vocabulary (capped at 64 terms / 48 chars; never snippet bodies) directly into `cadence-nano` via `hints.vocabulary`.
- Implements zero-allocation BPE prefix-trie logit biasing (`crates/cadence-nano/src/bias.rs`, `β = 2.0`) inside `Nano::decode` — empirically selected over `<|startofcontext|>` text injection (which degraded `nano-q3` to `88.17%` WER).
- **Measured Gate 0 impact on `nano-q3`:** lifted critical technical-term recall from **7.7% → 30.8% (+23.1 pp)** with **+0.00% FLEURS English WER regression** and **0 hallucinated terms**.
- `cadence-engine-host` reports `"vocabulary"` in `hints_used` only when applied; `cadence-gguf-host` accepts `hints.vocabulary` cleanly and keeps `hints_used` honest.

### 5. Spoken Dev Syntax (Opt-In, Pure Rust)
- New deterministic formatter (`desktop/src/dev_syntax.rs`, `< 1 ms`, zero LLM) gated behind `settings.dev_syntax` (default `false`), running before `dictionary.apply` while preserving `raw_text` in history:
  - **Prefix & suffix casing directives:** `camel case ...`, `pascal case ...`, `snake case ...`, `screaming snake ...`, `kebab case ...`, and `<words> in snake/camel/pascal/kebab case`.
  - **CLI flags, files, paths & emails:** `dash dash release` → `--release`, guarded `<cmd> ... dash i` → `-i`, `main dot rs` → `main.rs`, `docs dot cadence dot dev slash setup` → `docs.cadence.dev/setup`, `support at cadence dot dev` → `support@cadence.dev`.
  - **Unambiguous code symbols & hex:** `double colon` → `::`, `fat arrow` → `=>`, `thin arrow` → `->`, `double equals` → `==`, `not equals` → `!=`, `hash ff5733` → `#ff5733`.
- Verified with 31 unit tests including negative prose checks so normal English sentences remain untouched.

### 6. Explicit "Learn Correction" in History
- New word-level LCS diff extractor (`desktop/src/learn.rs`) extracts 1–3 word substitution candidates (`misheard → corrected`) when you edit a transcript in the History tab, filtering stopwords, punctuation/whitespace-only edits, numeric-only edits, and duplicates.
- Strictly **explicit user confirmation** (`Learn <from> → <to>` / `Dismiss` buttons in History) — never silently auto-promotes edits into `dictionary.toml`.

---

## Platform Fixes & Reliability

### Linux
- **Fixed immediate startup crash from `v0.2.1` / `v0.2.2`:** Switched `tray-icon` to the `ksni` backend and removed GTK from `Cargo.lock`, eliminating the panic caused by `Menu::new` running without GTK initialization.
- Added containerized Linux startup smoke-test scaffolding (`tools/linux-test/Dockerfile`, `tools/linux-test/session.sh`) and updated CI (`verify.yml`, `release.yml`) and `CONTRIBUTING.md`.

### Windows
- **UI Automation (UIA) field insertion (opt-in):** Added Windows UIA text typing (`desktop/src/insert/win_edit.rs`, `desktop/examples/insert_windows.rs`, `.github/workflows/windows-insert.yml`) with support for browser rich-text editors, longer confirmation windows for slow machines, and clearer refusal diagnostics.
- Remains gated behind `CADENCE_EXPERIMENTAL_INSERT=1` while native field testing continues.

### Docs & Roadmap
- Updated `docs/future-scope.md` to reflect `v0.2.2` shipments and current benchmarks.

---

## Privacy, Performance & Verification
- **Private by default:** `draw_enabled`, `notetaker_enabled`, `notetaker_system_audio`, `allow_notes_read`, `dev_syntax`, and Windows experimental insert all default to `false`. macOS Screen Recording is never prompted automatically (`CGPreflightScreenCaptureAccess()` preflight only).
- **Zero idle overhead:** No background capture timers or overlays run when inactive; zero new ML models added.
- **Test suite (macOS Apple M4, `v0.3`):**
  - `cargo test -p cadence-nano`: **17 passed, 0 failed**
  - `cargo test -p cadence-gguf`: **8 passed, 0 failed**
  - `cargo test -p cadence-desktop --lib`: **223 passed, 0 failed**
  - `cargo test -p cadence-desktop --bin cadence-desktop`: **4 passed, 0 failed**

---

## Known Caveats & Pending Checks
- **Linux default hotkey:** `Alt+Space` is commonly reserved by Linux window managers (consider switching to a custom shortcut such as `Ctrl+Alt+Space`).
- **Windows field insertion:** Opt-in only (`CADENCE_EXPERIMENTAL_INSERT=1`); `.github/workflows/windows-insert.yml` currently triggers on `feat/windows-insert` pushes.
- **Native Win/Linux builds of `v0.3`:** Combined `v0.3` branch has been built and tested on Apple Silicon macOS; native Windows and Linux CI/hardware verification of the merged branch is pending.
- **Deferred for later:** Opt-in local/BYOK LLM Modes (#8), cross-OS selection rewrites (#9), and automatic active-repo context (#10) were intentionally held back from `v0.3`.
