# Cadence Feature List & Future Scope Roadmap

**Prepared:** 2026-12-18 (against **`v0.3` pre-release** / `origin/v0.3` `02050f9`, **PolyForm Noncommercial 1.0.0**). Supersedes the `v0.2.2` (`f3341e1`) edition: the `v0.3` branch adds Cadence Draw, the Local Notetaker with auto-screenshots and opt-in dual system-audio `Me`/`Remote` labels, general media file transcription with SRT/VTT/MD timestamps, Nano MLX BPE prefix-trie bias hints, opt-in spoken dev syntax, explicit History Learn Correction, the Linux `ksni` tray startup fix (removing GTK), and opt-in Windows UIA field insertion. `v0.3` release blockers are actively tracked on `fix/v03-blockers`.

Cadence covers the hard low-level foundations better than most open-source dictation tools: native Rust/Swift desktop engines (**Nano Q3** MLX GPU, **Nano Q3/Q4 GGUF** CPU/Metal, **Apple SpeechAnalyzer** on macOS 26), reproducible benchmarks, process isolation (`EngineManager` hot-swap, crash recovery, idle auto-sleep), pause segmentation, local `"hey cadence"` wake word with Silero VAD / Smart Turn endpointing, deterministic English voice commands, custom dictionary & snippets, local history, local IPC/CLI, optional MCP server, local media/WAV transcription, Cadence Draw, and the Local Notetaker.

Model weights and WER baselines are unchanged in `v0.3` ([README](../README.md#benchmarks), [q3-700.csv](q3-700.csv), and [v0.2.1 validation](v0.2.1.md)):

| Engine | Download | 14-Lang FLEURS (700 clips) | Public En WER (ESB / FLEURS) | Speed / Footprint (Apple M4) |
|---|---|---|---|---|
| **Nano Q3 MLX** (macOS default before macOS 26) | ~219 MB | 6.57% | 1.11%–8.62% ESB · 5.50% FLEURS En | 92–156 ms (`101–127×` RTFx) · ~313 MB loaded (0 MB asleep) |
| **Nano Q3 GGUF** (portable Win/Linux build) | ~228 MB | 6.48% | 5.98% FLEURS En (50 clips) | Text-only portable Q3_K_M; CPU/Metal |
| **Nano Q4 GGUF** (macOS/desktop GGUF) | ~335 MB | — | 5.60% FLEURS En · 5.69% quiet (-30 dB) | 0 / 146 digital-silence hallucinations |
| **Apple Speech** (default on macOS 26) | system | — | 7.87% FLEURS En · 50.57% quiet (-30 dB) | System component; ~6 MB helper |

Desktop app alone idles at ~25 MB physical footprint on Apple Silicon (`v0.2.1` on-device measurement) and ~62 MB RSS in an x86 Linux container (`v0.3` smoke test). The engine host sleeps after 5 minutes idle (default, dropping host RAM/GPU to 0 MB) and pre-wakes in ~690 ms.

This document compares Cadence with **Superwhisper**, **Wispr Flow**, **Handy** (`cjpais`), **VoiceInk**, **Aqua Voice**, and **MacWhisper**, and lays out what is left.

---

## 1. Competitive Landscape Matrix

| Feature Area | Superwhisper | Wispr Flow | Handy (`cjpais`) | VoiceInk / Aqua / MacWhisper | Cadence Today (`v0.3` branch) |
|---|---|---|---|---|---|
| **Pricing & license** | Closed; Free + Pro (\$8.49/mo, \$249.99 life) | Closed; Free weekly cap + Pro (\$12–\$15/mo) | Open (MIT), Free | VoiceInk ~\$25; Aqua ~\$10/mo; MacWhisper freemium | **PolyForm Noncommercial 1.0.0**, Free (source open); ad hoc signed macOS preview, unsigned Win/Linux |
| **Offline / privacy** | Hybrid (local Whisper/Parakeet + optional cloud) | Cloud-only (zero-retention agreements) | **100% local** (opt-in Ollama/BYOK cleanup) | VoiceInk & MacWhisper local; Aqua cloud-only | **100% local & offline**; private defaults (history, audio retention, Draw, Notetaker, system audio, dev syntax, and external controls off) |
| **Speech models** | Whisper (Tiny→Turbo), Parakeet V2/V3, Cohere, cloud | Proprietary cloud | Parakeet v3, Whisper (Vulkan/Metal GGUF), Moonshine, Cohere | Whisper/Parakeet local; Avalon (Aqua cloud) | **Apple SpeechAnalyzer**, **Nano Q3** (219 MB MLX), **Nano Q3 GGUF** (228 MB Win/Linux), **Nano Q4 GGUF** (335 MB), plus browser **WebGPU Q3** playground (`heycadence.xyz`) |
| **Custom vocabulary & snippets** | Vocabulary + replacements | Dictionary + **auto-learn from edits** + Voice Snippets | Custom dictionary | Custom vocabulary & rules | **Shipped (`v0.3`):** `dictionary.toml` replacements, voice snippets, workspace vocab overlay, spelling suggestions, **Nano MLX BPE prefix-trie bias hints**, opt-in **spoken dev syntax**, and explicit **Learn Correction** in History (GGUF/Apple hints & Python host `hints` fix pending) |
| **AI cleanup & Modes** | Built-in + Custom Modes via local or cloud LLM | Zero-setup filler removal, grammar, tone | Opt-in Ollama / Apple Intelligence / BYOK | Aqua smart formatting; VoiceInk optional LLM | **Partial:** opt-in local English filler/restart cleanup, local writing styles, optional Apple writing previews. Local/BYOK LLM Modes intentionally held back from `v0.3` |
| **Context awareness** | Active app, selection, clipboard | Active app + **IDE file tagging** | None | Aqua reads screen/window context | **Partial:** macOS per-app writing-style overrides + workspace vocab scan via MCP/IPC; no automatic active-repo detection |
| **Voice commands / editing** | LLM prompt Modes | **Command Mode** (edit selection by voice) | None | Limited | **Partial:** 9 deterministic English commands (destructive ones disabled) + **preview-and-confirm macOS selection rewrites** with isolated spoken instructions; cross-OS selection rewrites deferred from `v0.3` |
| **Hands-free / wake word** | Hotkey-driven | Hands-free + `"Hey Flow"` | Hotkey + Silero VAD trim | Hotkey-driven | Local `"hey cadence"` ONNX + Silero VAD + Smart Turn v3; modifier-only PTT, `Esc` cancel, live words in banner, Bluetooth glitch recovery |
| **History & playback** | Full history, replay, re-run with another Mode | History + cross-device sync | Local history | History + SRT/VTT/MD export (MacWhisper) | **Shipped (`v0.3`):** searchable local history, WAV replay, re-transcribe preview with original restore, timed audio retention (opt-in), inline Draw attachments, and explicit **Learn Correction** |
| **Meetings & file transcription** | Drag-drop media + macOS Meetings | Notetaker + auto-screenshots (cloud) | None | MacWhisper powerhouse | **Shipped (`v0.3`):** Local **Notes** tab with zero-ML auto-screenshots, Lightbox, Markdown export, gated CLI/MCP, opt-in dual system-audio **`Me`/`Remote`** capture (cross-OS fixes in progress on `fix/v03-blockers`), plus general media (`.mp3`/`.m4a`/`.mp4`/`.mov`/`.flac`/`.ogg`/`.webm`/`.mkv`) transcription with chunk-timed `.srt`/`.vtt`/`.md`/`.json` export |
| **Screen annotation (Draw)** | **Draw** (circle screen while speaking) | None | None | None | **Shipped (`v0.3`, macOS main display):** Opt-in **Cadence Draw** (`⌃⌥D`) with local crop, anti-aliased halo strokes, macOS draggable dock, and History attachments; multi-display & Win/Linux capture pending |
| **Linux / CLI / audio UX** | Wayland build, audio ducking | Polished desktop + mobile | CLI flags + `SIGUSR1`/`SIGUSR2` | Good audio-interface support (VoiceInk) | **Shipped (`v0.3`):** CLI (`--toggle/--cancel/--last/--dictate/--transcribe/--notes`), `SIGUSR1/2`, media duck/pause, Mac insertion confirmation + typing fallback, **Linux `ksni` tray fix** (GTK removed; verified in Ubuntu container), and opt-in **Windows UIA** rich-text insertion; Linux `Alt+Space` WM clash and native Win/Linux desktop testing pending |
| **Agent / launcher integration** | None | None | Signals only | None | **Shipped (`v0.3`):** local `0600` socket / named pipe JSON-RPC (incl. `notes_list`, `note_get`, `last_draw`), gated `cadence-mcp` (`cadence_list_notes`, `cadence_get_note`), plugins for Claude Code, Antigravity, Cursor, Codex, Raycast |

---

## 2. Shipped Since `v0.1.0`

Detail lives in [v0.2-plan.md](v0.2-plan.md), [v0.2.1.md](v0.2.1.md), `v0.2.2` (`v0.2.1..f3341e1`), and `v0.3` (`f3341e1..02050f9`, `RELEASE_NOTES.md` on `v0.3`).

| Area | Feature | Status (through `v0.3`) |
|---|---|---|
| Core UX (`v0.2.0`) | Custom dictionary, voice snippets, workspace vocab overlay | Shipped (`dictionary.rs`, `vocab::scan_workspace`) |
| Core UX (`v0.2.0`) | Local history, WAV replay, re-transcribe preview, timed WAV retention | Shipped (`history.rs`); verified-complete clip saves, originals preserved |
| Core UX (`v0.2.0`) | Media ducking / auto-pause, `Esc` cancel, sound cues, launch at login, modifier-only PTT | Shipped (`media.rs`, `modkey.rs`, `audio_out.rs`, `autostart.rs`) |
| Core UX (`v0.2.0`) | Non-destructive clipboard, cross-OS insertion, CLI & `SIGUSR1/2`, local IPC & optional `cadence-mcp` | Shipped (`insert/`, `ipc.rs`, `signals.rs`, `crates/cadence-mcp`) |
| Engines (`v0.2.0–0.2.1`) | Compact **Nano Q3** MLX (219 MB), idle auto-sleep & pre-wake, digital-silence guards, SHA-256 verification/repair | Shipped; retired `nano-q4` cache removed on startup |
| Engines (`v0.2.2`) | **228 MB portable Nano Q3 GGUF** for Windows & Linux (6.48% 14-lang FLEURS across 700 clips) | Shipped (`2e12055`, `f3341e1`); verified in Linux container & Wine |
| Engines (`v0.2.2`) | Conservative opt-in **quiet boost** for Nano MLX (paired local eval) | Shipped (`a90635f`) |
| Writing & Cleanup (`v0.2.2`) | Opt-in English filler/restart cleanup, local writing styles, macOS per-app overrides, spelling suggestions, optional Apple writing previews | Shipped (`efa3ca3`, `39b9d92`, `de5cbe4`) |
| Voice Editing (`v0.2.2`) | Preview-and-confirm **macOS selection rewrites** with isolated spoken instructions | Shipped (`de73185`) |
| File & CLI (`v0.2.2`) | Cancellable local file jobs with safe exports + offline CLI `--transcribe FILE` & stdin PCM streaming | Shipped (`415415a`, `de5cbe4`) |
| Desktop & Reliability (`v0.2.2`) | Threshold UI redesign, live words in banner, settings on Home, gold notch lines, Mac insertion confirmation + typing fallback, Bluetooth/audio-glitch recovery | Shipped (`ef962d1`, `2f5729b`, `38d03ca`, `07e1c6c`) |
| Cross-OS Delivery (`v0.2.2`) | Experimental opt-in Win32 EDIT and Linux AT-SPI field delivery | Shipped behind opt-in (`83d5fb5`) |
| Web & Browser (`v0.2.2`) | Product site (`heycadence.xyz`) with **in-browser WebGPU Nano Q3** playground + shared WASM audio/text module | Shipped (`49cf5df`, `3a5e45e`, `b8346bf`) |
| Screen & Visual (`v0.3`) | Opt-in **Cadence Draw** (`⌃⌥D` overlay, halo-composited crops, macOS draggable dock, History attachments) | Shipped (`5fdd2c2`, macOS main display) |
| Meetings & Notes (`v0.3`) | Opt-in **Local Notetaker** (auto-screenshots via `visual_diff.rs`, Lightbox, Markdown export, gated `--notes`/IPC/MCP, dual system-audio `Me`/`Remote` labels & consent UI) | Shipped (`5fdd2c2`, `02050f9`); system-audio capture & `feature_bench` fixes in progress on `fix/v03-blockers` |
| Media & Subtitles (`v0.3`) | General audio/video decoding (`afconvert` / `ffmpeg` streaming) + chunk-timed `.srt`, `.vtt`, `.md`, `.json` export in UI & CLI | Shipped (`02050f9`); verified across codecs in Linux container |
| Accuracy & Dev UX (`v0.3`) | **Nano MLX BPE prefix-trie bias hints** (`a892cfe`), opt-in **spoken dev syntax** (`e9b4bf9`), explicit History **Learn Correction** (`423e7b3`) | Shipped on `v0.3` (Python host `hints` fix & `dictionary.toml` parse guard in `fix/v03-blockers`) |
| Linux & Windows (`v0.3`) | **Linux `ksni` tray fix** removing GTK + Ubuntu window CI check (`7cec570`); **Windows UIA** rich-text field insertion behind `CADENCE_EXPERIMENTAL_INSERT=1` (`2d7c9b7`) | Merged on `v0.3`; Linux container window/tray pass; native Win/Linux desktop untested |

Standalone 2-bit MLX weights (`cohere-transcribe-2.0-nano-2bit`, `191 MB`) remain published on Hugging Face for custom use and are not bundled in the app.

---

## 3. Prioritized Future Scope

### Tier 0: `v0.3.0` Release Blockers & Hardening

1. **Active `v0.3` P0 blockers (tracked on `fix/v03-blockers`):**
   - Fix `desktop/examples/feature_bench.rs` missing `NoteSegment.speaker` field so `cargo test -p cadence-desktop` and CI packaging/release jobs pass.
   - Fix cross-OS system audio (`system_audio.rs`): macOS CoreAudio tap name matching (`DeviceDescription` display string mismatch) + add `NSAudioCaptureUsageDescription` to `Info.plist`, Windows WASAPI loopback input on output device, Linux `cpal` `pulseaudio`/`pipewire` `.monitor` features, mic bleed gate accuracy, `Me`/`Remote` clock alignment, and cap unbounded `pcm_16k` buffers.
   - Fix `cadence/host/protocol.py` `KeyError` on `hints["hotwords"]` when desktop sends `hints.vocabulary`.
   - Protect `dictionary.toml` in Learn Correction so unparseable configs aren't wiped by empty defaults on save (and preserve user comments).
   - Bump `desktop/Cargo.toml` version from `0.2.2` to `0.3.0`.
2. **Hardening new `v0.3` features before broad promotion:**
   - **Spoken dev syntax (`dev_syntax.rs`):** Eliminate ordinary English/French/German prose false positives (`Google dot com`, `fat arrow`, `not equals`, `dash dash release`) and stop a dev-syntax match from disabling filler/restart cleanup and writing styles.
   - **Bias hints (`bias.rs`):** Benchmark on real audio holdouts, guard bare root tokens (including `▁S`/`▁K`/`▁C` and non-Latin bare `▁`) and EOS/word boundaries, cache the prefix trie across requests, eliminate per-step CPU logit syncs, and extend bias hints beyond Nano MLX Q3 to `cadence-gguf` and Apple Speech.
   - **Draw & Notetaker:** Support multi-display capture beyond `CGMainDisplayID` / `mainScreen`; cleanly disable/hide screen capture on Windows and Linux until implemented (avoiding 2 s error loops and trapped `Esc` cancels); make Markdown export atomic with distinct `_assets/` directories for non-ASCII titles; remove silent eviction/truncation (`MAX_NOTES_COUNT = 200`, 120 auto-shot cap, and mid-note quit/error data loss); move `note.json` rewrite+fsync off the UI thread; lock notes directories to `0700` and gate History Draw attachment paths consistently; verify macOS overlay shortcuts (`⌘Z`, `1–4`, `Return`) and stroke merging in a real GUI run.
   - **Media files & subtitles:** Resolve Homebrew/bundled `ffmpeg` cleanly in Finder-launched macOS apps (not just `PATH`); propagate non-zero `ffmpeg` exit codes and stderr instead of succeeding silently on truncated media; escape SRT/VTT text (`<`, `&`, `-->`, blank lines); update file-tool UI copy beyond "16 kHz mono WAV"; surface that cue timings are approximate segmenter chunks.
3. **Platform readiness, distribution & validation:**
   - Replace Linux's `Alt+Space` default shortcut (reserved by common Linux WMs) with a clean Linux default such as `Ctrl+Alt+Space`; add `v0.3`/`main` triggers to `.github/workflows/windows-insert.yml`; verify native Windows x64, Linux (X11 + Wayland), and real macOS GUI flows (Draw overlay, Notetaker, Lightbox, drag-out, system audio).
   - Apple Developer ID signing + notarization, Windows Authenticode signing, quarantined install/update/uninstall checks, and remaining `v0.2.1` human/field validation (real-speaker one-word recall & room-noise study, editing-time study, 10-user keyboard/VoiceOver onboarding check).

### Tier 1: AI Modes, Context & Cross-OS Editing (Deferred from `v0.3`, 100% Local or BYOK)

4. **Opt-in local / BYOK LLM "Modes"** *(Superwhisper, Wispr Flow, Handy)*: Extend the shipped rule-based writing styles & Apple previews with an optional LLM stage (Ollama, `llama.cpp`, local MLX 1B–4B, or OpenAI-compatible BYOK) and user-editable prompts.
5. **Cross-platform selection rewrites & app overrides:** Bring macOS per-app writing-style overrides and preview-and-confirm selection rewrites to Windows and Linux (reusing safe target checks).
6. **Automatic active-repo context:** Detect the focused editor or terminal locally and refresh the workspace vocabulary overlay automatically without requiring an MCP/IPC call.

### Tier 2: Engine Breadth, Speech Alignment & Audio Intelligence

7. **Expanded model catalog & GPU GGUF on Windows/Linux:** Add Whisper `large-v3-turbo` and Parakeet V3 to `models.toml`; enable Vulkan and CUDA backends in `crates/cadence-gguf` so Windows/Linux users aren't limited to CPU latency.
8. **Speech-aligned subtitle timestamps & acoustic speaker diarization:** Upgrade SRT/VTT cues from coarse 6–30 s segmenter chunks to voice-activity/word-aligned timestamps, and add local multi-speaker acoustic diarization beyond `Me`/`Remote` dual-channel separation.
9. **Dictation-tuned endpointing + Whisper Mode:** Fix Smart Turn v3's `88.6%` cutoff rate on artificial mid-sentence dictation pauses; expand the opt-in quiet boost into full low-SNR Whisper Mode (adjusted VAD thresholds + gain normalization) across all engines.
10. **Multi-language voice commands & custom triggers:** Extend [commands.rs](../desktop/src/commands.rs) beyond English to all 14 Nano languages with user-defined trigger phrases.
11. **Encoder latency work for Q3 MLX:** `async_eval` per encoder layer, load-time `gate/up` and `q/k/v` fusion, BatchNorm folding into `depthwise_conv`, and compiled SwiGLU / Conformer GLU / half-step residual chains (`crates/cadence-nano`). Zero extra RAM; verify WER parity on holdout before shipping.

### Tier 3: Cadence-Unique Differentiators & Production Trust

12. **Native Windows & Linux Draw / Notetaker capture:** Implement ScreenCapture/DXGI Desktop Duplication (Windows) and PipeWire/xdg-desktop-portal (Linux) screen capture and click-through overlays so Draw and Notetaker work cross-platform.
13. **Phone as zero-cloud wireless mic & live remote:** Resume the paused Flutter app ([phone/](../phone/)) and port the LAN receiver from Python into Rust on `AudioBus`.
14. **60-second custom wake-word enrollment & CI bundling:** Bundle `hey_cadence.onnx` in release packages so wake word works out of the box on clean downloads, and turn [bench/train_wakeword.py](../bench/train_wakeword.py) into an in-app few-shot enrollment flow.
15. **Per-app privacy blacklist:** Automatically pause wake-word standby, skip history/notes logging, and block any BYOK/LLM step when a password manager, private browser window, or user-listed app is focused.
16. **Package managers & auto-updater:** Built-in auto-updater plus Homebrew Cask (macOS), Winget/Scoop (Windows), and AUR/Flatpak/`.deb` (Linux).

---

## 4. Recommended Execution Sequence

| Phase | Focus | Why First |
|---|---|---|
| **0. Ship `v0.3.0` Cleanly** | Land `fix/v03-blockers` (compile/CI, cross-OS system audio, Python host hints, `dictionary.toml` safety, version bump), fix dev-syntax prose collisions & `ffmpeg` PATH lookup, verify Mac GUI & native Win/Linux desktops, sign & notarize | Turns `v0.3` from a broken CI branch into a trustworthy cross-platform release |
| **1. Core Quality & Speed** | Harden bias hints (GGUF/Apple + real-audio eval), fix Notetaker multi-display/export/eviction edges, Q3 encoder speedups (`cadence-nano`), Smart Turn pause cutoffs, bundle `hey_cadence.onnx`, real-speaker study | Lifts technical-writing reliability, cuts M4 latency, and hardens daily hands-free dictation |
| **2. AI Modes & Dev Flow** | Opt-in local/BYOK LLM Modes, cross-OS app overrides & selection rewrites, automatic active-repo context | Closes the remaining Superwhisper Pro & Wispr Flow workflow gap while staying local-first |
| **3. Engines & Multi-Speaker Audio** | Vulkan/CUDA GGUF, Whisper/Parakeet in `models.toml`, speech-aligned subtitles + acoustic multi-speaker diarization, multi-language commands | Removes Windows/Linux CPU latency and upgrades Notetaker & subtitle precision |
| **4. Platform Differentiators** | Cross-OS Draw/Notetaker capture, Rust phone wireless mic/remote, in-app wake-word enrollment, per-app privacy blacklist, package managers & auto-updater | Turns Cadence into a complete cross-platform local voice workstation |
