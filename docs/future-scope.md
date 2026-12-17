# Cadence Feature List & Future Scope Roadmap

**Prepared:** 2026-12-18 (against **`v0.2.2`** / `main` `f3341e1`, **PolyForm Noncommercial 1.0.0**). Supersedes the 2026-12-15 `v0.2.1` edition: `v0.2.2` shipped the redesigned Threshold UI, 228 MB portable Q3 GGUF builds, local writing styles and filler cleanup, macOS selection rewrites, local WAV/CLI file transcription, opt-in quiet boost, and the `heycadence.xyz` WebGPU playground (see [section 2](#2-shipped-since-v010)).

Cadence covers the hard low-level foundations better than most open-source dictation tools: native Rust/Swift desktop engines (**Nano Q3** MLX GPU, **Nano Q3/Q4 GGUF** CPU/Metal, **Apple SpeechAnalyzer** on macOS 26), reproducible benchmarks, process isolation (`EngineManager` hot-swap, crash recovery, idle auto-sleep), pause segmentation, local `"hey cadence"` wake word with Silero VAD / Smart Turn endpointing, deterministic English voice commands, custom dictionary & snippets, local history, local IPC/CLI, optional MCP server, and local WAV/stdin file transcription.

Current numbers (`v0.2.2`, [README](../README.md#benchmarks), [q3-700.csv](q3-700.csv), and [v0.2.1 validation](v0.2.1.md)):

| Engine | Download | 14-Lang FLEURS (700 clips) | Public En WER (ESB / FLEURS) | Speed / Footprint (Apple M4) |
|---|---|---|---|---|
| **Nano Q3 MLX** (macOS default before macOS 26) | ~219 MB | 6.57% | 1.11%–8.62% ESB · 5.50% FLEURS En | 92–156 ms (`101–127×` RTFx) · ~313 MB loaded (0 MB asleep) |
| **Nano Q3 GGUF** (portable Win/Linux build) | ~228 MB | 6.48% | 5.98% FLEURS En (50 clips) | Text-only portable Q3_K_M; CPU/Metal |
| **Nano Q4 GGUF** (macOS/desktop GGUF) | ~335 MB | — | 5.60% FLEURS En · 5.69% quiet (-30 dB) | 0 / 146 digital-silence hallucinations |
| **Apple Speech** (default on macOS 26) | system | — | 7.87% FLEURS En · 50.57% quiet (-30 dB) | System component; ~6 MB helper |

Desktop app alone idles at ~25 MB physical footprint (`v0.2.1` on-device measurement). The engine host sleeps after 5 minutes idle (default, dropping host RAM/GPU to 0 MB) and pre-wakes in ~690 ms.

This document compares Cadence with **Superwhisper**, **Wispr Flow**, **Handy** (`cjpais`), **VoiceInk**, **Aqua Voice**, and **MacWhisper**, and lays out what is left.

---

## 1. Competitive Landscape Matrix

| Feature Area | Superwhisper | Wispr Flow | Handy (`cjpais`) | VoiceInk / Aqua / MacWhisper | Cadence Today (`v0.2.2`) |
|---|---|---|---|---|---|
| **Pricing & license** | Closed; Free + Pro (\$8.49/mo, \$249.99 life) | Closed; Free weekly cap + Pro (\$12–\$15/mo) | Open (MIT), Free | VoiceInk ~\$25; Aqua ~\$10/mo; MacWhisper freemium | **PolyForm Noncommercial 1.0.0**, Free (source open); ad hoc signed macOS preview, unsigned Win/Linux |
| **Offline / privacy** | Hybrid (local Whisper/Parakeet + optional cloud) | Cloud-only (zero-retention agreements) | **100% local** (opt-in Ollama/BYOK cleanup) | VoiceInk & MacWhisper local; Aqua cloud-only | **100% local & offline**; private defaults (history, audio retention, and external controls off) |
| **Speech models** | Whisper (Tiny→Turbo), Parakeet V2/V3, Cohere, cloud | Proprietary cloud | Parakeet v3, Whisper (Vulkan/Metal GGUF), Moonshine, Cohere | Whisper/Parakeet local; Avalon (Aqua cloud) | **Apple SpeechAnalyzer**, **Nano Q3** (219 MB MLX), **Nano Q3 GGUF** (228 MB Win/Linux), **Nano Q4 GGUF** (335 MB), plus browser **WebGPU Q3** playground (`heycadence.xyz`) |
| **Custom vocabulary & snippets** | Vocabulary + replacements | Dictionary + **auto-learn from edits** + Voice Snippets | Custom dictionary | Custom vocabulary & rules | **Shipped:** `dictionary.toml` replacements, voice snippets, workspace vocab overlay, spelling suggestions. No auto-learn |
| **AI cleanup & Modes** | Built-in + Custom Modes via local or cloud LLM | Zero-setup filler removal, grammar, tone | Opt-in Ollama / Apple Intelligence / BYOK | Aqua smart formatting; VoiceInk optional LLM | **Partial:** opt-in local English filler/restart cleanup, local writing styles, optional Apple writing previews. No general local/BYOK LLM Modes yet |
| **Context awareness** | Active app, selection, clipboard | Active app + **IDE file tagging** | None | Aqua reads screen/window context | **Partial:** macOS per-app writing-style overrides + workspace vocab scan via MCP/IPC; no automatic active-repo detection |
| **Voice commands / editing** | LLM prompt Modes | **Command Mode** (edit selection by voice) | None | Limited | **Partial:** 9 deterministic English commands (destructive ones disabled) + **preview-and-confirm macOS selection rewrites** with isolated spoken instructions |
| **Hands-free / wake word** | Hotkey-driven | Hands-free + `"Hey Flow"` | Hotkey + Silero VAD trim | Hotkey-driven | Local `"hey cadence"` ONNX + Silero VAD + Smart Turn v3; modifier-only PTT, `Esc` cancel, live words in banner, Bluetooth glitch recovery |
| **History & playback** | Full history, replay, re-run with another Mode | History + cross-device sync | Local history | History + SRT/VTT/MD export (MacWhisper) | **Shipped:** searchable local history, WAV replay, re-transcribe preview with original restore, timed audio retention (opt-in) |
| **Meetings & file transcription** | Drag-drop media + macOS Meetings | Notetaker + auto-screenshots (cloud) | None | MacWhisper powerhouse | **Shipped (mic):** Local **Notes** tab with zero-ML auto-screenshots, Lightbox, Markdown export, CLI/MCP, plus cancellable WAV jobs & `--transcribe`. System-audio loopback & diarization pending |
| **Screen annotation (Draw)** | **Draw** (circle screen while speaking) | None | None | None | **Shipped:** Opt-in **Cadence Draw** (`⌃⌥D`) with local crop, anti-aliased halo strokes, macOS draggable dock, and History attachments |
| **Linux / CLI / audio UX** | Wayland build, audio ducking | Polished desktop + mobile | CLI flags + `SIGUSR1`/`SIGUSR2` | Good audio-interface support (VoiceInk) | **Shipped:** CLI (`--toggle/--cancel/--last/--dictate/--transcribe`), `SIGUSR1/2`, media duck/pause, Mac insertion confirmation + typing fallback, opt-in Win32 EDIT / Linux AT-SPI. Known Linux `v0.2.2` GTK startup panic (fix in progress); native Win/Linux desktop untested |
| **Agent / launcher integration** | None | None | Signals only | None | **Shipped:** local `0600` socket / named pipe JSON-RPC, optional `cadence-mcp`, plugins for Claude Code, Antigravity, Cursor, Codex, Raycast |

---

## 2. Shipped Since `v0.1.0`

Detail lives in [v0.2-plan.md](v0.2-plan.md), [v0.2.1.md](v0.2.1.md), and the `v0.2.2` git history (`v0.2.1..f3341e1`).

| Area | Feature | Status in `v0.2.2` |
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
| Cross-OS Delivery (`v0.2.2`) | Experimental opt-in Win32 EDIT and Linux AT-SPI field delivery | Shipped behind opt-in (`83d5fb5`); Windows UIA typing in progress on `feat/windows-insert` |
| Web & Browser (`v0.2.2`) | Product site (`heycadence.xyz`) with **in-browser WebGPU Nano Q3** playground + shared WASM audio/text module | Shipped (`49cf5df`, `3a5e45e`, `b8346bf`) |

Standalone 2-bit MLX weights (`cohere-transcribe-2.0-nano-2bit`, `191 MB`) remain published on Hugging Face for custom use and are not bundled in the app.

---

## 3. Prioritized Future Scope

### Tier 0: Immediate `v0.2.2` Release & Platform Blockers

1. **Linux `v0.2.2` startup crash (P0):** Released Linux build panics at startup because GTK is never initialized before tray `Menu::new` in `desktop/src/lib.rs` (active fix on `fix/linux-start`). Needs merge, rebuild, and real Linux desktop smoke test.
2. **Native Windows & Linux hardware verification:** Land Windows UI Automation typing (`feat/windows-insert`, opt-in) and verify live microphone capture, hotkeys, and text insertion on real Windows x64 and Linux (X11 + Wayland) machines—currently only container/Wine helper transcripts are verified.
3. **Distribution & trust:** Apple Developer ID signing + notarization, Windows Authenticode signing, quarantined install / update / uninstall checks, and hosted CI verification.
4. **Remaining `v0.2.1` human/field validation:** Real-speaker one-word recall & room-noise study, editing-time study before promoting any automatic correction to default-on, and 10-user onboarding check (including keyboard-only and VoiceOver).

### Tier 1: Remaining Daily-UX & Technical-Writing Wins (No LLM Needed)

5. **Bias hints to the engines:** Feed dictionary and workspace terms into `cadence-nano` (via verified `<|startofcontext|>` prompting or BPE prefix-trie logit biasing in `Nano::decode`) instead of post-ASR replacement only, and report `hints_used` honestly per host.
6. **Spoken dev syntax:** Explicit, prose-safe directives for `camelCase`, `snake_case`, `PascalCase`, `kebab-case`, `--flags`, filenames/paths, emails, and code symbols. Exact technical writing is still weak (`v0.2.1` critical-value score: Q3 10/26, GGUF 13/26).
7. **Auto-dictionary / "Learn Correction"** *(Wispr Flow)*: Promote user edits from history into `dictionary.toml` once backed by an editing-time study.

### Tier 2: Closing the AI & Developer-Workflow Gap (100% Local or BYOK)

8. **Opt-in local / BYOK LLM "Modes"** *(Superwhisper, Wispr Flow, Handy)*: Extend the shipped rule-based writing styles & Apple previews with an optional LLM stage (Ollama, `llama.cpp`, local MLX 1B–4B, or OpenAI-compatible BYOK) and user-editable prompts.
9. **Cross-platform selection rewrites & app overrides:** Bring `v0.2.2`'s macOS per-app writing-style overrides and preview-and-confirm selection rewrites to Windows and Linux (reusing safe target checks).
10. **Automatic active-repo context:** Detect the focused editor or terminal locally and refresh the workspace vocabulary overlay automatically without requiring an MCP/IPC call.

### Tier 3: Engine Breadth, Audio Intelligence & Long-Form

11. **Expanded model catalog & GPU GGUF on Windows/Linux:** Add Whisper `large-v3-turbo` and Parakeet V3 to `models.toml`; enable Vulkan and CUDA backends in `crates/cadence-gguf` so Windows/Linux users aren't limited to CPU latency.
12. **Dictation-tuned endpointing + Whisper Mode:** Fix Smart Turn v3's `88.6%` cutoff rate on artificial mid-sentence dictation pauses; expand the opt-in quiet boost into full low-SNR Whisper Mode (adjusted VAD thresholds + gain normalization) across all engines.
13. **General media file transcription & timestamps:** Extend `v0.2.2`'s local WAV file jobs to `.mp3`, `.m4a`, `.mp4`, `.mov` with `.srt`/`.vtt` export—requires exposing segment/word timestamps (currently `word_timestamps: false`, and Q3 strips the alignment heads).
14. **Meeting system-audio loopback & diarization** *(scoped in [plan.md](plan.md#L314-L324))*: Local **Notes** tab with live segmented transcripts, zero-ML auto-screenshots (`visual_diff.rs`), Lightbox, and Markdown export shipped post-`v0.2.2`. Remaining: dual capture (mic + system audio via CoreAudio Process Tap, WASAPI loopback, PipeWire) and local speaker diarization.
15. **Multi-language voice commands & custom triggers:** Extend [commands.rs](../desktop/src/commands.rs) beyond English to all 14 Nano languages with user-defined trigger phrases.
16. **Encoder latency work for Q3 MLX:** `async_eval` per encoder layer, load-time `gate/up` and `q/k/v` fusion, BatchNorm folding into `depthwise_conv`, and compiled SwiGLU / Conformer GLU / half-step residual chains (`crates/cadence-nano`). Zero extra RAM; verify WER parity on holdout before shipping.

### Tier 4: Cadence-Unique Differentiators & Production Trust

17. **Phone as zero-cloud wireless mic & live remote:** Resume the paused Flutter app ([phone/](../phone/)) and port the LAN receiver from Python into Rust on `AudioBus`.
18. **60-second custom wake-word enrollment & CI bundling:** Bundle `hey_cadence.onnx` in release packages so wake word works out of the box on clean downloads, and turn [bench/train_wakeword.py](../bench/train_wakeword.py) into an in-app few-shot enrollment flow.
19. **Per-app privacy blacklist:** Automatically pause wake-word standby, skip history logging, and block any BYOK/LLM step when a password manager, private browser window, or user-listed app is focused.
20. **Package managers & auto-updater:** Built-in auto-updater plus Homebrew Cask (macOS), Winget/Scoop (Windows), and AUR/Flatpak/`.deb` (Linux).

---

## 4. Recommended Execution Sequence

| Phase | Focus | Why First |
|---|---|---|
| **0. Stabilize `v0.2.2`** | Merge Linux GTK startup fix (`fix/linux-start`), land Windows UIA typing (`feat/windows-insert`), native Win/Linux desktop tests, signing & notarization | Fixes the known Linux crash and unblocks broad cross-OS distribution |
| **1. Core Quality & Speed** | Q3 encoder speedups (`cadence-nano`), Smart Turn pause cutoffs, engine bias hints, spoken dev syntax, bundle `hey_cadence.onnx`, real-speaker study | Lifts technical-writing accuracy, cuts M4 latency, and hardens hands-free dictation |
| **2. AI Modes & Dev Flow** | Opt-in local/BYOK LLM Modes, cross-OS app overrides & selection rewrites, automatic active-repo context, auto-dictionary | Closes the remaining gap with Superwhisper Pro and Wispr Flow while staying local-first |
| **3. Long-Form & Engines** | Vulkan/CUDA GGUF, Whisper/Parakeet in `models.toml`, `.mp3`/`.mp4` + timestamps/SRT/VTT, multi-language commands | Captures MacWhisper/Handy workflows and removes Windows/Linux CPU latency bottleneck |
| **4. Platform Differentiators** | Meeting notetaker, Rust phone wireless mic/remote, in-app wake-word enrollment, per-app privacy blacklist, package managers & auto-updater | Turns Cadence into a differentiated, end-to-end local voice platform |
