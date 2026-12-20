# Cadence Feature List & Future Scope Roadmap

**Prepared:** 2026-12-20 (against **`v0.3.0`**, shipped & published as Latest on GitHub; tag `v0.3.0` / `9cd6904`, merged to `main` at `b50ccf9`, **PolyForm Noncommercial 1.0.0**). Supersedes the `v0.2.2` (`f3341e1`) and `v0.3` pre-release editions: `v0.3.0` shipped all planned features including the former release blockers (`5cbd267`, `2099bc4`, `4ae0957`, `9cd6904`) and Tier-3 additions (`a553632`): Cadence Draw (macOS multi-display + Windows DXGI/Win32 & Linux X11/Portal/PipeWire), the Local Notetaker with auto-screenshots and opt-in dual system-audio `Me`/`Remote` labels (with macOS `NSAudioCaptureUsageDescription` & CoreAudio Process Tap fix), general media file transcription with SRT/VTT/MD/JSON export and macOS Homebrew `ffmpeg` discovery, Nano MLX BPE prefix-trie bias hints (and Python host `vocabulary` fix), opt-in spoken dev syntax, explicit History Learn Correction (with `dictionary.toml` parse-failure guard), 60-second custom wake-word enrollment + bundled `hey_cadence.onnx`, per-app privacy blacklist, built-in SHA-256 verified auto-updater + Homebrew/Winget/Scoop/AUR/Flatpak manifests, the Linux `ksni` tray startup fix (GTK removed), opt-in Windows UIA field insertion, the live `heycadence.xyz` `v0.3.0` site update (`5f0d1b2`), and published Q3/Q2/Q1 quantization holdout evals ([quant_report.md](quant_report.md), `36f8bcf`).

> **Key `v0.3.0` release caveats:**
> 1. Portable Windows/Linux Q3 bundles (`228 MB`) are not updated for `v0.3.0` yet — `v0.3.0` Windows and Linux installers download the `335 MB` Q4 GGUF model on first use (`v0.2.2` portable Q3 builds still work).
> 2. Draw, Notes, system audio, and the auto-updater are verified on macOS; Windows and Linux have passed CI/automated tests, with native desktop hardware verification still pending.

Cadence covers the hard low-level foundations better than most open-source dictation tools: native Rust/Swift desktop engines (**Nano Q3** MLX GPU, **Nano Q3/Q4 GGUF** CPU/Metal, **Apple SpeechAnalyzer** on macOS 26), reproducible benchmarks, process isolation (`EngineManager` hot-swap, crash recovery, idle auto-sleep), pause segmentation, local `"hey cadence"` wake word with Silero VAD / Smart Turn endpointing, deterministic English voice commands, custom dictionary & snippets, local history, local IPC/CLI, optional MCP server, local media/WAV transcription, Cadence Draw, and the Local Notetaker.

Model weights and WER baselines are unchanged in `v0.3.0` ([README](../README.md#benchmarks), [quant_report.md](quant_report.md), [q3-700.csv](q3-700.csv), and [v0.2.1 validation](v0.2.1.md)):

| Engine | Download | 14-Lang FLEURS (700 clips) | Public En WER (ESB / FLEURS) | Speed / Footprint (Apple M4) |
|---|---|---|---|---|
| **Nano Q3 MLX** (macOS default before macOS 26) | ~219 MB | 6.57% | 1.11%–8.62% ESB · 5.50% FLEURS En | 92–156 ms (`101–127×` RTFx) · ~277 MB idle / 297 MB peak (0 MB asleep) |
| **Nano Q3 GGUF** (portable Win/Linux build, `v0.2.2`) | ~228 MB | 6.48% | 5.98% FLEURS En (50 clips) | Text-only portable Q3_K_M; CPU/Metal |
| **Nano Q4 GGUF** (Win/Linux `v0.3.0` first-run download) | ~335 MB | — | 5.60% FLEURS En · 5.69% quiet (-30 dB) | 0 / 146 digital-silence hallucinations |
| **Apple Speech** (default on macOS 26) | system | — | 7.87% FLEURS En · 50.57% quiet (-30 dB) | System component; ~6 MB helper |

Desktop app alone idles at ~25 MB physical footprint on Apple Silicon (`v0.2.1` on-device measurement) and ~62 MB RSS in an x86 Linux container (`v0.3` smoke test). The engine host sleeps after 5 minutes idle (default, dropping host RAM/GPU to 0 MB) and pre-wakes in ~690 ms.

This document compares Cadence with **Superwhisper**, **Wispr Flow**, **Handy** (`cjpais`), **VoiceInk**, **Aqua Voice**, and **MacWhisper**, and lays out what is left.

---

## 1. Competitive Landscape Matrix

| Feature Area | Superwhisper | Wispr Flow | Handy (`cjpais`) | VoiceInk / Aqua / MacWhisper | Cadence Today (`v0.3.0`) |
|---|---|---|---|---|---|
| **Pricing & license** | Closed; Free + Pro (\$8.49/mo, \$249.99 life) | Closed; Free weekly cap + Pro (\$12–\$15/mo) | Open (MIT), Free | VoiceInk ~\$25; Aqua ~\$10/mo; MacWhisper freemium | **PolyForm Noncommercial 1.0.0**, Free (source open); ad hoc signed macOS preview, unsigned Win/Linux |
| **Offline / privacy** | Hybrid (local Whisper/Parakeet + optional cloud) | Cloud-only (zero-retention agreements) | **100% local** (opt-in Ollama/BYOK cleanup) | VoiceInk & MacWhisper local; Aqua cloud-only | **100% local & offline**; private defaults (history, audio retention, Draw, Notetaker, system audio, dev syntax, auto-updates, and external controls off) + **per-app privacy blacklist** (pauses wake word, skips history/notes, blocks AI rewrites) |
| **Speech models** | Whisper (Tiny→Turbo), Parakeet V2/V3, Cohere, cloud | Proprietary cloud | Parakeet v3, Whisper (Vulkan/Metal GGUF), Moonshine, Cohere | Whisper/Parakeet local; Avalon (Aqua cloud) | **Apple SpeechAnalyzer**, **Nano Q3** (219 MB MLX), **Nano Q3 GGUF** (228 MB Win/Linux `v0.2.2` portable), **Nano Q4 GGUF** (335 MB), plus browser **WebGPU Q3** playground (`heycadence.xyz`) |
| **Custom vocabulary & snippets** | Vocabulary + replacements | Dictionary + **auto-learn from edits** + Voice Snippets | Custom dictionary | Custom vocabulary & rules | **Shipped (`v0.3.0`):** `dictionary.toml` replacements (with parse-failure guard), voice snippets, workspace vocab overlay, spelling suggestions, **Nano MLX BPE prefix-trie bias hints** (incl. Python host `vocabulary` fix), opt-in **spoken dev syntax**, and explicit **Learn Correction** in History (GGUF/Apple hints & real-audio bias hardening remain) |
| **AI cleanup & Modes** | Built-in + Custom Modes via local or cloud LLM | Zero-setup filler removal, grammar, tone | Opt-in Ollama / Apple Intelligence / BYOK | Aqua smart formatting; VoiceInk optional LLM | **Partial:** opt-in local English filler/restart cleanup, local writing styles, optional Apple writing previews. Local/BYOK LLM Modes intentionally deferred |
| **Context awareness** | Active app, selection, clipboard | Active app + **IDE file tagging** | None | Aqua reads screen/window context | **Partial:** macOS per-app writing-style overrides + workspace vocab scan via MCP/IPC; no automatic active-repo detection |
| **Voice commands / editing** | LLM prompt Modes | **Command Mode** (edit selection by voice) | None | Limited | **Partial:** 9 deterministic English commands (destructive ones disabled) + **preview-and-confirm macOS selection rewrites** with isolated spoken instructions; cross-OS selection rewrites deferred |
| **Hands-free / wake word** | Hotkey-driven | Hands-free + `"Hey Flow"` | Hotkey + Silero VAD trim | Hotkey-driven | Bundled `hey_cadence.onnx` + **60s in-app few-shot custom wake-word enrollment** + Silero VAD + Smart Turn v3; modifier-only PTT, `Esc` cancel, live words in banner, Bluetooth glitch recovery |
| **History & playback** | Full history, replay, re-run with another Mode | History + cross-device sync | Local history | History + SRT/VTT/MD export (MacWhisper) | **Shipped (`v0.3.0`):** searchable local history, WAV replay, re-transcribe preview with original restore, timed audio retention (opt-in), inline Draw attachments, and explicit **Learn Correction** |
| **Meetings & file transcription** | Drag-drop media + macOS Meetings | Notetaker + auto-screenshots (cloud) | None | MacWhisper powerhouse | **Shipped (`v0.3.0`):** Local **Notes** tab with zero-ML auto-screenshots (pointer-screen on macOS), Lightbox, Markdown export, gated CLI/MCP, opt-in dual system-audio **`Me`/`Remote`** capture (macOS CoreAudio Process Tap + `NSAudioCaptureUsageDescription`, Win WASAPI loopback, Linux monitor), plus general media (`.mp3`/`.m4a`/`.mp4`/`.mov`/`.flac`/`.ogg`/`.webm`/`.mkv`) transcription with Homebrew `ffmpeg` lookup and chunk-timed `.srt`/`.vtt`/`.md`/`.json` export |
| **Screen annotation (Draw)** | **Draw** (circle screen while speaking) | None | None | None | **Shipped (`v0.3.0`):** Opt-in **Cadence Draw** (`⌃⌥D`) with macOS CoreGraphics/NSPanel (multi-display pointer-screen support), **Windows DXGI/Win32 overlay**, and **Linux X11/Portal/PipeWire capture & overlay**, anti-aliased halo strokes, and History attachments |
| **Linux / CLI / audio UX** | Wayland build, audio ducking | Polished desktop + mobile | CLI flags + `SIGUSR1`/`SIGUSR2` | Good audio-interface support (VoiceInk) | **Shipped (`v0.3.0`):** CLI (`--toggle/--cancel/--last/--dictate/--transcribe/--notes/--check-update`), `SIGUSR1/2`, media duck/pause, Mac insertion confirmation + typing fallback, **Linux `ksni` tray fix** (GTK removed; verified in Ubuntu container), opt-in **Windows UIA** insertion, **verified auto-updater + Homebrew/Winget/Scoop/AUR/Flatpak manifests** |
| **Agent / launcher integration** | None | None | Signals only | None | **Shipped (`v0.3.0`):** local `0600` socket / named pipe JSON-RPC (incl. `notes_list`, `note_get`, `last_draw`), gated `cadence-mcp` (`cadence_list_notes`, `cadence_get_note`), plugins for Claude Code, Antigravity, Cursor, Codex, Raycast |

---

## 2. Shipped Since `v0.1.0`

Detail lives in [v0.2-plan.md](archive/v0.2-plan.md), [v0.2.1.md](v0.2.1.md), and [CHANGELOG.md](../CHANGELOG.md).

| Area | Feature | Status (through `v0.3.0`) |
|---|---|---|
| Core UX (`v0.2.0`) | Custom dictionary, voice snippets, workspace vocab overlay | Shipped (`dictionary.rs`, `vocab::scan_workspace`) |
| Core UX (`v0.2.0`) | Local history, WAV replay, re-transcribe preview, timed WAV retention | Shipped (`history.rs`); verified-complete clip saves, originals preserved |
| Core UX (`v0.2.0`) | Media ducking / auto-pause, `Esc` cancel, sound cues, launch at login, modifier-only PTT | Shipped (`media.rs`, `modkey.rs`, `audio_out.rs`, `autostart.rs`) |
| Core UX (`v0.2.0`) | Non-destructive clipboard, cross-OS insertion, CLI & `SIGUSR1/2`, local IPC & optional `cadence-mcp` | Shipped (`insert/`, `ipc.rs`, `signals.rs`, `crates/cadence-mcp`) |
| Engines (`v0.2.0–0.2.1`) | Compact **Nano Q3** MLX (219 MB), idle auto-sleep & pre-wake, digital-silence guards, SHA-256 verification/repair | Shipped; retired `nano-q4` cache removed on startup |
| Engines (`v0.2.2`) | **228 MB portable Nano Q3 GGUF** for Windows & Linux (6.48% 14-lang FLEURS across 700 clips) | Shipped (`2e12055`, `f3341e1`); verified in Linux container & Wine (`v0.3.0` portable refresh pending) |
| Engines (`v0.2.2`) | Conservative opt-in **quiet boost** for Nano MLX (paired local eval) | Shipped (`a90635f`) |
| Writing & Cleanup (`v0.2.2`) | Opt-in English filler/restart cleanup, local writing styles, macOS per-app overrides, spelling suggestions, optional Apple writing previews | Shipped (`efa3ca3`, `39b9d92`, `de5cbe4`) |
| Voice Editing (`v0.2.2`) | Preview-and-confirm **macOS selection rewrites** with isolated spoken instructions | Shipped (`de73185`) |
| File & CLI (`v0.2.2`) | Cancellable local file jobs with safe exports + offline CLI `--transcribe FILE` & stdin PCM streaming | Shipped (`415415a`, `de5cbe4`) |
| Desktop & Reliability (`v0.2.2`) | Threshold UI redesign, live words in banner, settings on Home, gold notch lines, Mac insertion confirmation + typing fallback, Bluetooth/audio-glitch recovery | Shipped (`ef962d1`, `2f5729b`, `38d03ca`, `07e1c6c`) |
| Cross-OS Delivery (`v0.2.2`) | Experimental opt-in Win32 EDIT and Linux AT-SPI field delivery | Shipped behind opt-in (`83d5fb5`) |
| Web & Browser (`v0.2.2–0.3.0`) | Product site (`heycadence.xyz`) with **in-browser WebGPU Nano Q3** playground + shared WASM audio/text module + `v0.3.0` download metadata | Shipped (`49cf5df`, `3a5e45e`, `b8346bf`, `74a6ec6`, `5f0d1b2`) |
| Screen & Visual (`v0.3.0`) | Opt-in **Cadence Draw** (`⌃⌥D` overlay, halo-composited crops, macOS draggable dock, multi-display follow-pointer, History attachments) + **Windows DXGI/Win32 & Linux Portal/PipeWire/X11 capture & overlays** | Shipped (`5fdd2c2`, `2099bc4`, `4ae0957`, `6c9079d`, `9cd6904`); macOS verified on dual displays, Win/Linux CI-verified |
| Meetings & Notes (`v0.3.0`) | Opt-in **Local Notetaker** (auto-screenshots via `visual_diff.rs` following pointer screen on macOS, Lightbox, Markdown export, gated `--notes`/IPC/MCP, dual system-audio `Me`/`Remote` labels, macOS Process Tap + `NSAudioCaptureUsageDescription`) | Shipped (`5fdd2c2`, `02050f9`, `74ba339`, `072d781`, `5cbd267`, `4ae0957`); macOS verified |
| Media & Subtitles (`v0.3.0`) | General audio/video decoding (`afconvert` / `ffmpeg` streaming, Homebrew `ffmpeg` discovery on macOS) + chunk-timed `.srt`, `.vtt`, `.md`, `.json` export in UI & CLI | Shipped (`02050f9`, `5cbd267`); macOS & Linux container verified |
| Accuracy & Dev UX (`v0.3.0`) | **Nano MLX BPE prefix-trie bias hints** (`a892cfe`), Python host `vocabulary` fix, opt-in **spoken dev syntax** (`e9b4bf9`), explicit History **Learn Correction** (`423e7b3`) with `dictionary.toml` parse-failure guard | Shipped (`74ba339`, `9cd6904`) |
| Privacy & Wake Word (`v0.3.0`) | **Per-app privacy blacklist** (pause standby/notes, skip history, block AI rewrites), **bundled `hey_cadence.onnx`**, and **60s in-app custom wake-word enrollment** | Shipped (`fc993cf`, `e28fdde`, `9cd6904`) |
| Distribution & Updates (`v0.3.0`) | **Built-in SHA-256 verified auto-updater** (`--check-update`, opt-in background check) + **Homebrew Cask, Winget, Scoop, AUR, Flatpak, `.deb`** manifests & CI generator | Shipped (`a553632`, `9cd6904`); GitHub Release `v0.3.0` published |
| Linux & Windows (`v0.3.0`) | **Linux `ksni` tray fix** removing GTK + `x11rb` overlay build fix; **Windows UIA** rich-text field insertion behind `CADENCE_EXPERIMENTAL_INSERT=1` | Shipped (`7cec570`, `2d7c9b7`, `9cd6904`); native Win/Linux desktop testing pending |
| Evals & Docs (`v0.3.0`) | Published latest **Q3/Q2/Q1 quantization holdout report** & pruned stale `v0.1`/`q4` reports | Shipped (`36f8bcf`, [quant_report.md](quant_report.md)) |

Standalone 2-bit MLX weights (`cohere-transcribe-2.0-nano-2bit`, `191 MB`) remain published on Hugging Face for custom use and are not bundled in the app.

---

## 3. Prioritized Future Scope

### Tier 0: `v0.3.1` Hardening, Portable Q3 Parity & Platform Verification

1. **Portable Q3 `v0.3.x` builds & native Win/Linux verification:**
   - Update the 228 MB portable Q3 GGUF Windows and Linux bundles from `v0.2.2` to `v0.3.x`.
   - Verify Draw, Notetaker, system audio, 60s wake-word enrollment, privacy blacklist, and auto-updater on native Windows x64 and Linux (X11 + Wayland) desktops.
   - Replace Linux's `Alt+Space` default shortcut (reserved by common Linux WMs) with a clean Linux default such as `Ctrl+Alt+Space`, and add a `main` trigger to `.github/workflows/windows-insert.yml`.
2. **Hardening shipped `v0.3.0` features:**
   - **Spoken dev syntax (`dev_syntax.rs`):** Eliminate ordinary English/French/German prose false positives (`Google dot com`, `fat arrow`, `not equals`, `dash dash release`) and stop a dev-syntax match from disabling filler/restart cleanup and writing styles.
   - **Bias hints (`bias.rs`):** Benchmark on real audio holdouts, guard bare root tokens (including `▁S`/`▁K`/`▁C` and non-Latin bare `▁`) and EOS/word boundaries, cache the prefix trie across requests, eliminate per-step CPU logit syncs, and extend bias hints beyond Nano MLX Q3 to `cadence-gguf` and Apple Speech.
   - **Draw & Notetaker:** Bound `pcm_16k` buffers in `notetaker.rs`; make Markdown export atomic with distinct `_assets/` directories for non-ASCII titles; remove silent eviction/truncation (`MAX_NOTES_COUNT = 200`, 120 auto-shot cap, mid-note quit/error data loss); move `note.json` rewrite+fsync off the UI thread; lock notes directories to `0700` and gate History Draw attachment paths consistently; verify in-overlay shortcuts (`⌘Z`, `1–4`, `Return`) on non-activating panels.
   - **Media files & subtitles:** Propagate non-zero `ffmpeg` exit codes and stderr instead of succeeding silently on truncated media; show an actionable `install ffmpeg` message on Linux when missing; escape SRT/VTT text (`<`, `&`, `-->`, blank lines); update file-tool UI copy beyond "16 kHz mono WAV"; surface that cue timings are approximate segmenter chunks.
3. **Signing, distribution & field validation:**
   - Apple Developer ID signing + notarization, Windows Authenticode signing, publishing generated Homebrew/Winget/Scoop/AUR/Flatpak manifests to their respective taps/repos, quarantined install/update/uninstall checks, and remaining `v0.2.1` human/field validation (real-speaker recall & room-noise study, editing-time study, 10-user keyboard/VoiceOver onboarding check).

### Tier 1: AI Modes, Context & Cross-OS Editing (100% Local or BYOK)

4. **Opt-in local / BYOK LLM "Modes"** *(Superwhisper, Wispr Flow, Handy)*: Extend the shipped rule-based writing styles & Apple previews with an optional LLM stage (Ollama, `llama.cpp`, local MLX 1B–4B, or OpenAI-compatible BYOK) and user-editable prompts.
5. **Cross-platform selection rewrites & app overrides:** Bring macOS per-app writing-style overrides and preview-and-confirm selection rewrites to Windows and Linux (reusing safe target checks).
6. **Automatic active-repo context:** Detect the focused editor or terminal locally and refresh the workspace vocabulary overlay automatically without requiring an MCP/IPC call.

### Tier 2: Engine Breadth, Speech Alignment & Audio Intelligence

7. **Expanded model catalog & GPU GGUF on Windows/Linux:** Add Whisper `large-v3-turbo` and Parakeet V3 to `models.toml`; enable Vulkan and CUDA backends in `crates/cadence-gguf` so Windows/Linux users aren't limited to CPU latency.
8. **Speech-aligned subtitle timestamps & acoustic speaker diarization:** Upgrade SRT/VTT cues from coarse 6–30 s segmenter chunks to voice-activity/word-aligned timestamps, and add local multi-speaker acoustic diarization beyond `Me`/`Remote` dual-channel separation.
9. **Dictation-tuned endpointing + Whisper Mode:** Fix Smart Turn v3's `88.6%` cutoff rate on artificial mid-sentence dictation pauses; expand the opt-in quiet boost into full low-SNR Whisper Mode (adjusted VAD thresholds + gain normalization) across all engines.
10. **Multi-language voice commands & custom triggers:** Extend [commands.rs](../desktop/src/commands.rs) beyond English to all 14 Nano languages with user-defined trigger phrases.
11. **Encoder latency work for Q3 MLX:** `async_eval` per encoder layer, load-time `gate/up` and `q/k/v` fusion, BatchNorm folding into `depthwise_conv`, and compiled SwiGLU / Conformer GLU / half-step residual chains (`crates/cadence-nano`). Zero extra RAM; verify WER parity on holdout before shipping.

### Tier 3: Remaining Platform Differentiator

12. **Phone as zero-cloud wireless mic & live remote:** Resume the paused Flutter app ([phone/](../phone/)) and port the LAN receiver from Python into Rust on `AudioBus`.

---

## 4. Recommended Execution Sequence

| Phase | Focus | Why First |
|---|---|---|
| **0. Ship `v0.3.1` Hardening & Portable Q3** | Update portable Q3 `v0.3.x` Win/Linux bundles, verify native Win/Linux desktops, fix dev-syntax prose collisions, Notetaker buffer/export/eviction edges & `ffmpeg` exit handling, change Linux default shortcut, sign & notarize | Closes all known `v0.3.0` caveats and achieves cross-platform parity |
| **1. Core Quality & Speed** | Harden bias hints (GGUF/Apple + real-audio eval), Q3 encoder speedups (`cadence-nano`), Smart Turn pause cutoffs, real-speaker study | Lifts technical-writing reliability, cuts M4 latency, and hardens daily hands-free dictation |
| **2. AI Modes & Dev Flow** | Opt-in local/BYOK LLM Modes, cross-OS app overrides & selection rewrites, automatic active-repo context | Closes the remaining Superwhisper Pro & Wispr Flow workflow gap while staying local-first |
| **3. Engines & Multi-Speaker Audio** | Vulkan/CUDA GGUF, Whisper/Parakeet in `models.toml`, speech-aligned subtitles + acoustic multi-speaker diarization, multi-language commands | Removes Windows/Linux CPU latency and upgrades Notetaker & subtitle precision |
| **4. Phone Companion** | Resume Flutter app ([phone/](../phone/)) and port LAN receiver into Rust on `AudioBus` | Completes the zero-cloud wireless mic & live remote story |
