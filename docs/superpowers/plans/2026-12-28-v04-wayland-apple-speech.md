# v0.4 Wayland libei Input, Headless GNOME E2E Harness & Apple DictationTranscriber Fallback Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Port three high-ROI capabilities inspired by `khush-613/Trancend` as clean-room, original Cadence code: (1) Apple `DictationTranscriber` fallback for macOS 26 locales unsupported by `SpeechTranscriber`, (2) pure-Rust Linux Wayland `libei` (`reis`) keyboard delivery behind AT-SPI target verification, and (3) a throwaway headless GNOME Shell Wayland E2E test harness + CI wiring, consolidated on branch `v0.4`.

**Architecture:** All three features preserve Cadence's existing layers and privacy/safety invariants. Apple Speech adds a `TranscriberKind` dispatch inside `CadenceCore` (`SpeechTranscriber` preferred, `DictationTranscriber` fallback). Linux delivery keeps AT-SPI target verification (`focused(&bus) == Some(snapshot)`) as the single gatekeeper and only invokes the new `wayland_ei` module (XDG RemoteDesktop Portal or Mutter `ConnectToEIS` over `zbus` + `reis`) when AT-SPI `EditableText.InsertText` fails on Wayland. The headless GNOME harness lives alongside the existing X11 container harness in `tools/linux-test/` so Linux AT-SPI + Wayland insertion can be exercised without touching a live desktop.

**Tech Stack:** Swift 6.3 / macOS 26 `Speech` (`SpeechAnalyzer`, `SpeechTranscriber`, `DictationTranscriber`), Rust 1.95 (`zbus`, `reis 0.7`, `atspi-common`), Bash + Python unittest, GitHub Actions.

**Spec:** Clean-room design derived from the comparative feature audit in this conversation (Items 1, 3, and 4) and [docs/future-scope.md](../../future-scope.md).

## Global Constraints

- **Clean-room original code:** Do NOT copy source code from `khush-613/Trancend` (no `LICENSE` file in that repository). Implement all logic cleanly from public Apple/Freedesktop/libei specifications using Cadence's own conventions.
- **Verified-target delivery invariant:** Never send synthetic keystrokes unless AT-SPI (`focused(&bus) == Some(snapshot)`) confirms the exact original focused editable field is still active right before sending.
- **Privacy & permissions:** RemoteDesktop portal restore token MUST be written atomically with mode `0600` under `$XDG_STATE_HOME/cadence/` (or `$HOME/.local/state/cadence/`). Never log typed dictation text.
- **Cross-platform builds:** `desktop/Cargo.toml` adds `reis = "0.7"` strictly under `[target.'cfg(target_os = "linux")'.dependencies]`; pure logic modules compile and run unit tests on macOS, Windows, and Linux.
- **Locked CI parity:** Update `Cargo.lock` whenever `Cargo.toml` changes so `cargo build --locked` / `cargo test --locked` pass in CI.

## Review Focus

1. **Locale resolution ambiguity (macOS 26):** A locale supported by `SpeechTranscriber` (e.g. `en-US`, `fr-FR`) must NEVER silently downgrade to `DictationTranscriber`, while a `DictationTranscriber`-only locale (e.g. `ar-SA`, `hi-IN`, `nl-NL`, `pl-PL`, `el-GR`, `vi-VN`) must resolve, report installed status, install assets, fetch audio format, and transcribe consistently via `DictationTranscriber`.
2. **Non-ASCII & control-char safety on `libei`:** `wayland_ei` ASCII keycode mapping must reject control characters (`\n`, `\r`, `\0`, ESC) and fall back cleanly when text contains non-ASCII Unicode (using non-destructive `wl-copy` snapshot/restore + `Ctrl+V` over `libei`, or returning `DeliveryError::Unavailable` when `wl-copy` is absent).
3. **Focus drift before fallback keystrokes:** If `EditableText.InsertText` returns `Ok(false)` or `Err(_)`, `atspi::deliver` must re-verify `focused(&target.bus) == Some(s)` immediately before invoking `wayland_ei`, returning `DeliveryError::Changed` if focus moved.
4. **Restore-token file security & corruption:** Missing parent directories, unreadable/corrupt token files, or revoked portal tokens must never panic; saving a new token must enforce `0600` permissions on Unix.
5. **Headless GNOME harness cleanup:** `tools/linux-test/wayland-session.sh` must isolate `XDG_RUNTIME_DIR` (short path < 108 bytes for Wayland socket), unmount any portal FUSE dir (`fusermount3 -uz`), and terminate background `gnome-shell` / `at-spi` processes via `trap` even when the inner command fails.

---

### Task 1: Apple `DictationTranscriber` Fallback (Item 4)

**Files:**
- Modify: `apple/Sources/CadenceCore/Dictation.swift`
- Modify: `apple/Sources/cadence-apple-host/main.swift`
- Test: `apple/Tests/CadenceCoreTests/CadenceCoreTests.swift`

**Interfaces:**
- Produces in `CadenceCore`:
  - `public enum TranscriberBackend: String, Sendable, Equatable { case speech, dictation }`
  - `public struct ResolvedLocale: Sendable, Equatable { public let backend: TranscriberBackend; public let locale: Locale }`
  - `public static func resolveLocale(requested: Locale, speechSupported: [Locale], dictationSupported: [Locale], speechEquivalent: Locale?, dictationEquivalent: Locale?) -> ResolvedLocale?` (pure helper on `AppleSpeech` for deterministic unit tests)
  - `public static func installedLocales() async -> [Locale]`
  - Existing public API (`AppleSpeech.supportedLocales()`, `supported(_:)`, `status(_:)`, `install(_:progress:)`, `audioFormat(_:)`, `transcribe(...)`, `invalidateCache(for:)`) preserved with identical signatures, now seamlessly routing to `SpeechTranscriber` or `DictationTranscriber`.

- [ ] **Step 1: Write failing unit tests in `apple/Tests/CadenceCoreTests/CadenceCoreTests.swift`**

Add tests pinning:
- `resolveLocalePrefersSpeechTranscriberOverDictation`: when both lists contain `en-US` / `en-GB`, returns `.speech`.
- `resolveLocaleFallsBackToDictationTranscriber`: when only dictation list contains `hi-IN`, `ar-SA`, `nl-NL`, returns `.dictation` with the matched locale.
- `resolveLocaleReturnsNilWhenUnsupportedByBoth`: unsupported language (e.g. `zu-ZA`) returns `nil`.
- `supportedLocalesIncludesDictationFallbackLocalesOnMacOS26`: verifies `AppleSpeech.supportedLocales()` includes both `en-US` and a dictation-only locale (e.g. `hi-IN` or `ar-SA`) on macOS 26.

- [ ] **Step 2: Run Swift tests to verify failure**

Run: `swift test --package-path apple`
Expected: FAIL (compile error: `TranscriberBackend` / `resolveLocale` not defined).

- [ ] **Step 3: Implement `DictationTranscriber` fallback in `apple/Sources/CadenceCore/Dictation.swift` and wire `main.swift`**

- Add `TranscriberBackend`, `ResolvedLocale`, and pure `AppleSpeech.resolveLocale(...)`.
- Update `SpeechCache` to cache both `SpeechTranscriber` and `DictationTranscriber` supported locales, track resolved `(TranscriberBackend, Locale)` per requested locale and BCP-47 ID, check the matching module in `status(for:)`, `install(_:progress:)`, `audioFormat(for:)`, and `transcribe(...)` (`DictationTranscriber(locale: locale, preset: .longDictation)`).
- Update `apple/Sources/cadence-apple-host/main.swift`:
  - Expand `preferred` map with Nano's remaining languages + Hindi (`"ar": "ar-SA"`, `"el": "el-GR"`, `"hi": "hi-IN"`, `"nl": "nl-NL"`, `"pl": "pl-PL"`, `"vi": "vi-VN"`).
  - Use `AppleSpeech.installedLocales()` in `--status` instead of `SpeechTranscriber.installedLocales`.

- [ ] **Step 4: Run Swift tests and build release host**

Run: `swift test --package-path apple && swift build --package-path apple`
Expected: PASS (all tests green, `cadence-apple-host` compiles cleanly).

- [ ] **Step 5: Commit Task 1**

```bash
git add apple/Sources/CadenceCore/Dictation.swift apple/Sources/cadence-apple-host/main.swift apple/Tests/CadenceCoreTests/CadenceCoreTests.swift
git commit -m "feat(apple): add DictationTranscriber fallback for macOS 26 locales"
```

---

### Task 2: Wayland `libei` (`reis`) Verified Delivery Fallback (Item 1)

**Files:**
- Modify: `desktop/Cargo.toml` (add `reis = "0.7"` under `[target.'cfg(target_os = "linux")'.dependencies]`)
- Modify: `Cargo.lock`
- Create: `desktop/src/insert/wayland_ei.rs`
- Modify: `desktop/src/insert/atspi.rs`
- Modify: `desktop/src/insert/mod.rs`

**Interfaces:**
- Produces in `desktop/src/insert/wayland_ei.rs`:
  - `pub(crate) enum EiSessionMode { Portal, Mutter }`
  - `pub(crate) struct KeyStep { pub code: u32, pub shift: bool }`
  - `pub(crate) fn session_mode_from_env(override_val: Option<&str>) -> EiSessionMode`
  - `pub(crate) fn is_wayland_session(wayland_display: Option<&str>, session_type: Option<&str>) -> bool`
  - `pub(crate) fn token_path_from(xdg_state_home: Option<&str>, home: Option<&str>) -> Option<PathBuf>`
  - `pub(crate) fn save_restore_token(path: &Path, token: &str) -> std::io::Result<()>` (atomic write, `0600` on Unix)
  - `pub(crate) fn load_restore_token(path: &Path) -> Option<String>`
  - `pub(crate) fn encode_ascii_keys(text: &str) -> Option<Vec<KeyStep>>` (maps printable ASCII `0x20..=0x7E` to Linux evdev scancodes; returns `None` for control chars or non-ASCII)
  - `pub(crate) const EVDEV_LEFTCTRL: u32 = 29; pub(crate) const EVDEV_LEFTSHIFT: u32 = 42; pub(crate) const EVDEV_V: u32 = 47;`
  - On `#[cfg(target_os = "linux")]`:
    - `pub(crate) fn deliver_text(text: &str) -> Result<(), String>` (types pure ASCII directly over `libei`, or for non-ASCII uses non-destructive `wl-copy` snapshot/restore + `Ctrl+V` over `libei`).
- Consumes in `desktop/src/insert/atspi.rs`:
  - When `EditableText.InsertText` fails or returns `false` on a Wayland session (or `CADENCE_LINUX_INPUT=mutter`), re-verifies `focused(&target.bus).as_ref() == Some(s)`, calls `wayland_ei::deliver_text(text)`, and re-checks caret/length to confirm delivery.

- [ ] **Step 1: Write failing pure unit tests in `desktop/src/insert/wayland_ei.rs` (wired into `desktop/src/insert/mod.rs`)**

Pin:
- `session_mode_from_env` (`None` / `"portal"` -> `Portal`; `"mutter"` / `"MUTTER"` -> `Mutter`).
- `is_wayland_session` (`WAYLAND_DISPLAY="wayland-0"`, `XDG_SESSION_TYPE="wayland"`, empty/X11 false).
- `token_path_from` prefers `XDG_STATE_HOME`, falls back to `$HOME/.local/state`, returns `None` when both absent.
- `save_restore_token` + `load_restore_token` round-trips trimmed token, sets `0600` permissions on Unix, ignores blank/missing files.
- `encode_ascii_keys` encodes `"Hi 1!"` with expected evdev codes and shift flags, returns `None` on `"\n"`, `"\0"`, and `"café"`.

- [ ] **Step 2: Run unit tests to verify compilation/test failure**

Run: `cargo test -p cadence-desktop --lib insert::wayland_ei`
Expected: FAIL before implementation.

- [ ] **Step 3: Implement `desktop/src/insert/wayland_ei.rs`, add `reis = "0.7"` to `desktop/Cargo.toml`, and integrate fallback in `desktop/src/insert/atspi.rs`**

- Implement pure helpers + Linux runtime (`#[cfg(target_os = "linux")]`) using `zbus::blocking` (`org.freedesktop.portal.RemoteDesktop` with `persist_mode=2` + `restore_token`, and `org.gnome.Mutter.RemoteDesktop` when `CADENCE_LINUX_INPUT=mutter`) and `reis` (`EiEventConverter`, dedicated event thread answering pings, keyboard emulation with reconnect-once on session close).
- For non-ASCII Unicode strings, snapshot/set/restore clipboard via `wl-paste` / `wl-copy` (respecting `x-kde-passwordManagerHint` and `MAX_SNAPSHOT_BYTES`) and send `Ctrl+V` (`[EVDEV_LEFTCTRL, EVDEV_V]`) over `libei`.
- In `desktop/src/insert/atspi.rs`: keep `EditableText.InsertText` primary; on failure in a Wayland session, re-verify `focused(&target.bus) == Some(s)` (returning `DeliveryError::Changed` on drift), invoke `wayland_ei::deliver_text(text)`, and confirm caret/length progression.

- [ ] **Step 4: Run Rust tests (host macOS + check Linux crate resolution)**

Run: `cargo test -p cadence-desktop --lib insert`
Expected: PASS (all `insert::tests`, `insert::linux::tests`, `insert::wayland_ei::tests` pass, `Cargo.lock` updated).

- [ ] **Step 5: Commit Task 2**

```bash
git add desktop/Cargo.toml Cargo.lock desktop/src/insert/wayland_ei.rs desktop/src/insert/atspi.rs desktop/src/insert/mod.rs
git commit -m "feat(linux): add verified Wayland libei delivery fallback via RemoteDesktop portal"
```

---

### Task 3: Headless GNOME Shell Wayland E2E Test Harness & CI Wiring (Item 3)

**Files:**
- Create: `tools/linux-test/wayland-session.sh`
- Create: `tools/linux-test/wayland-e2e.sh`
- Create: `tools/linux-test/test_wayland_session.py`
- Create: `desktop/examples/insert_linux.rs` (small focused verification binary used by `wayland-e2e.sh` to exercise `insert::capture_target` + `insert::paste_to_target` against a live Wayland GTK entry)
- Modify: `.github/workflows/verify.yml`
- Modify: `tools/verify-checklist.md`

**Interfaces:**
- Produces:
  - `tools/linux-test/wayland-session.sh <cmd...>` — boots an isolated headless GNOME Shell (`gnome-shell --headless --wayland --no-x11 --virtual-monitor 1280x800`) with private D-Bus, AT-SPI (`toolkit-accessibility=true`), `WAYLAND_DISPLAY=wayland-0`, `CADENCE_EXPERIMENTAL_INSERT=1`, `CADENCE_LINUX_INPUT=mutter`, and full cleanup trap.
  - `tools/linux-test/wayland-e2e.sh` — runs inside `wayland-session.sh`, launches a minimal GTK3 text entry window, verifies `insert_linux` delivers text into the focused field, and asserts exact stdout match.
  - `tools/linux-test/test_wayland_session.py` — unittest suite validating shell syntax, required isolation env vars, socket path safety, cleanup traps, and CLI usage error path.

- [ ] **Step 1: Write failing contract tests in `tools/linux-test/test_wayland_session.py`**

Assert:
- Both scripts exist, are executable, and pass `bash -n`.
- `wayland-session.sh` fails cleanly with usage message when invoked with no command.
- `wayland-session.sh` configures isolated `XDG_RUNTIME_DIR`, `dbus-run-session`, `toolkit-accessibility=true`, `gnome-shell --headless --wayland`, `CADENCE_LINUX_INPUT=mutter`, and `trap` cleanup including `fusermount3`.
- `wayland-e2e.sh` sets `CADENCE_EXPERIMENTAL_INSERT=1` and verifies inserted text.

- [ ] **Step 2: Run test to verify failure**

Run: `python3 -m unittest discover -s tools/linux-test -p 'test_*.py'`
Expected: FAIL (scripts do not exist yet).

- [ ] **Step 3: Implement `wayland-session.sh`, `wayland-e2e.sh`, `desktop/examples/insert_linux.rs`, and update `.github/workflows/verify.yml` & `tools/verify-checklist.md`**

- Write clean, executable `tools/linux-test/wayland-session.sh` and `tools/linux-test/wayland-e2e.sh`.
- Add `desktop/examples/insert_linux.rs` (gated cleanly for Linux with helpful non-Linux exit message) so `wayland-e2e.sh` can invoke real `cadence_desktop_lib::insert` against a live GTK3 entry.
- Update `.github/workflows/verify.yml` to run:
  - `wayland-session.sh` / `wayland-e2e.sh` syntax + contract tests (`tools/linux-test/test_wayland_session.py`),
  - `cargo test --locked -p cadence-desktop --lib insert` (covering `insert::tests` and `insert::wayland_ei::tests`).
- Document the new headless Wayland E2E command in `tools/verify-checklist.md`.

- [ ] **Step 4: Run contract tests and Rust build check**

Run: `python3 -m unittest discover -s tools/linux-test -p 'test_*.py' && cargo test --locked -p cadence-desktop --lib insert`
Expected: PASS.

- [ ] **Step 5: Commit Task 3**

```bash
git add tools/linux-test/wayland-session.sh tools/linux-test/wayland-e2e.sh tools/linux-test/test_wayland_session.py desktop/examples/insert_linux.rs .github/workflows/verify.yml tools/verify-checklist.md
git commit -m "test(linux): add headless GNOME Wayland E2E harness and CI checks"
```

---

### Task 4: Consolidate `v0.4` Branch & Full Verification

**Files:**
- Modify: `CHANGELOG.md` (add `v0.4.0` unreleased/branch summary covering all post-`v0.3.0` changes + items 1, 3, 4)

- [ ] **Step 1: Verify `v0.4` branch contains all repo changes since `v0.3.0`**

Run: `git log --oneline v0.3.0..HEAD`
Expected: Includes all post-`v0.3.0` commits from `main` plus Tasks 1–3.

- [ ] **Step 2: Update `CHANGELOG.md` `[Unreleased]` / `v0.4` notes and commit**

- [ ] **Step 3: Run full local verification suite**

Run:
```bash
swift test --package-path apple
cargo test --locked -p cadence-desktop -p cadence-notch -p cadence-mcp -p cadence-gguf
python3 -m unittest discover -s tools/linux-test -p 'test_*.py'
python3 -m unittest discover -s desktop/scripts -p 'test_*.py'
```
Expected: All pass with 0 failures; `git status` clean on branch `v0.4`.
