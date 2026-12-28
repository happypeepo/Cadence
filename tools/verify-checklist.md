# Cadence v0.3.x Native Platform Verification Checklist

Manual pass/fail matrix for native **Windows x64** and **Linux x64 (X11 + Wayland)** verification before cutting a release.

> Looking for the full **8-group contributor testing suite** and automated CLI smoke harness? See [`docs/testing/README.md`](../docs/testing/README.md), [`docs/testing/windows-linux-suite.md`](../docs/testing/windows-linux-suite.md), and [`tools/testing/run_smoke.py`](testing/run_smoke.py).

Record the exact build commit, OS version, desktop environment / display server, and audio stack for each run.

| Field | Windows x64 | Linux X11 | Linux Wayland |
| --- | --- | --- | --- |
| Build commit / version | | | |
| OS & DE / compositor | | | |
| Audio backend | WASAPI | PipeWire / PulseAudio | PipeWire / PulseAudio |
| Tester / date | | | |

---

## Pass / Fail Matrix

| # | Area | Verification steps | Expected result | Win x64 | Linux X11 | Linux Wayland | Notes |
| --- | --- | --- | --- | :---: | :---: | :---: | --- |
| 1 | Default hotkey | Launch with fresh profile (`settings.json` absent). | Windows defaults to `Alt+Space`; Linux defaults to `Control+Alt+Space` (no window-menu conflict). Existing saved `hotkey` values remain unchanged. | [ ] Pass / [ ] Fail | [ ] Pass / [ ] Fail | [ ] Pass / [ ] Fail | |
| 2 | Core dictation & Q3 pack | Launch via `Start Cadence Q3.cmd` / `./start-cadence-q3.sh`; hold/release hotkey and dictate a short sentence. | Launcher isolates `profile/`; bundled `nano-Q3_K_M-text.gguf` loads; text appears and copies cleanly. | [ ] Pass / [ ] Fail | [ ] Pass / [ ] Fail | [ ] Pass / [ ] Fail | |
| 3 | Cadence Draw overlay | Enable Draw in Settings; trigger `Control+Alt+KeyD`; draw strokes, undo, switch colors, save/export, and press `Esc`. | Overlay renders cleanly over active apps without crashing; strokes capture, undo/color switch work, `Esc` dismisses cleanly. | [ ] Pass / [ ] Fail | [ ] Pass / [ ] Fail | [ ] Pass / [ ] Fail | |
| 4 | Notetaker core | Enable Notetaker, start a session, speak for 60+ s, change slides/windows to trigger auto-screenshots, stop, export Markdown. | Segments persist across window changes; auto-screenshots attach; exported `.md` and `_assets/` contain valid images; UI remains responsive. | [ ] Pass / [ ] Fail | [ ] Pass / [ ] Fail | [ ] Pass / [ ] Fail | |
| 5 | System audio & speaker labels | Enable `notetaker_system_audio` in Settings; play remote speech while speaking into mic during a Notetaker session. | Windows captures WASAPI loopback on default output; Linux captures PipeWire/PulseAudio `.monitor` source. Transcript distinguishes `Me` (mic) and `Remote` (system audio) labels. | [ ] Pass / [ ] Fail | [ ] Pass / [ ] Fail | [ ] Pass / [ ] Fail | |
| 6 | Bundled wake word (`hey_cadence.onnx`) | Verify `bin/hey_cadence.onnx` exists in portable bundle (and matches `SHA256SUMS`); enable wake word and say "hey cadence". | Built-in model loads offline with no missing-model error and triggers listening reliably. | [ ] Pass / [ ] Fail | [ ] Pass / [ ] Fail | [ ] Pass / [ ] Fail | |
| 7 | 60s wake-word enrollment | Run **60s voice enrollment** in Settings using a custom phrase, then enable wake word and test trigger + non-trigger speech. | Enrollment completes without timeout/crash, saves local profile, triggers on enrolled phrase, rejects unrelated speech. | [ ] Pass / [ ] Fail | [ ] Pass / [ ] Fail | [ ] Pass / [ ] Fail | |
| 8 | Privacy blacklist | Keep `privacy_blacklist_enabled` on; add a test app (e.g. Notepad / gedit / 1Password) to `privacy_blacklist`; focus it while Notetaker and dictation are active. | Capture pauses while blacklisted app is focused (and in private browser windows when `privacy_block_private_windows` is on) and resumes when focus leaves. | [ ] Pass / [ ] Fail | [ ] Pass / [ ] Fail | [ ] Pass / [ ] Fail | |
| 9 | Update check (`--check-update`) | Run `cadence-desktop --check-update` and `cadence-desktop --check-update --json` against a published release. | Returns exit code 0 with up-to-date or available release info; JSON output is valid. | [ ] Pass / [ ] Fail | [ ] Pass / [ ] Fail | [ ] Pass / [ ] Fail | |
| 10 | Update SHA-256 verification | Test download verification with matching `.sha256` manifest and with a tampered checksum / missing manifest. | Matching digest succeeds; tampered digest or missing `.sha256` fails closed with an error and never installs/executes the artifact. | [ ] Pass / [ ] Fail | [ ] Pass / [ ] Fail | [ ] Pass / [ ] Fail | |
| 11 | Archive integrity | Run `shasum -a 256 -c Cadence-<version>-Q3.sha256` (or `sha256sum -c` / `Get-FileHash`) and check internal `SHA256SUMS`. | All archive, model, and extracted file digests pass. | [ ] Pass / [ ] Fail | [ ] Pass / [ ] Fail | [ ] Pass / [ ] Fail | |

---

## Linux Wayland-Specific Notes

- Run the isolated headless GNOME Shell Wayland insertion harness (`tools/linux-test/wayland-e2e.sh`) on Linux desktops with `gnome-shell`, `at-spi2-core`, and `python3-gi` to verify AT-SPI + `libei` Mutter delivery without touching the live session.
- Confirm RemoteDesktop portal consent (`libei` via `reis`) saves a `0600` restore token under `$XDG_STATE_HOME/cadence/remote-desktop-token` (or `~/.local/state/cadence/remote-desktop-token`) and reconnects without re-prompting.
- Confirm global hotkey behavior under GNOME, KDE, or wlroots compositor (note compositor portal limitations if `Control+Alt+Space` cannot be grabbed globally).
- Confirm `wl-copy` / `wl-paste` non-ASCII Wayland fallback messaging when insertion helpers are absent.
- Confirm PipeWire `.monitor` source detection works (`pactl list sources short` shows `*.monitor`) without manual routing hacks.

## Windows-Specific Notes

- Confirm `windows-insert` CI workflow passes (`desktop/src/insert/**` and `insert_windows` example).
- Confirm WASAPI loopback captures audio even when speakers/headphones are routed to a USB or Bluetooth output device.
- Confirm SmartScreen / unsigned-preview behavior is documented in `README.txt`.
