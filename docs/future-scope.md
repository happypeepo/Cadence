# Cadence Feature List & Future Scope Roadmap

**Prepared:** 2026-12-29 (updated for branch **`v0.4`** on top of shipped **`v0.3.0`**, **PolyForm Noncommercial 1.0.0**). `v0.4` implements the complete 12-item roadmap across engines, local AI modes, natural voice intent, OS privacy/power/input hardening, Draw smoothing, and cross-platform CI/packaging — leaving only signing/notarization, physical Windows/Linux desktop hardware sign-off, the paused phone companion, and human field studies.

> **Remaining `v0.4` release & hardware caveats:**
> 1. **Signing & notarization:** macOS builds remain ad-hoc signed and Windows/Linux builds remain unsigned until Apple Developer ID / Authenticode signing and package-manager tap publishing are completed.
> 2. **Physical Windows & Linux hardware verification:** Wayland `libei` (including non-US layouts), universal password-field guards, Draw, Notetaker, system audio, battery throttling, Vulkan/CUDA GPU GGUF builds, and portable Q3 bundles are covered by automated/CI tests (including headless GNOME Wayland E2E and Windows UIA CI), with physical native desktop hardware sign-off still pending.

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

| Feature Area | Superwhisper | Wispr Flow | Handy (`cjpais`) | VoiceInk / Aqua / MacWhisper | Cadence Today (`v0.4`) |
|---|---|---|---|---|---|
| **Pricing & license** | Closed; Free + Pro (\$8.49/mo, \$249.99 life) | Closed; Free weekly cap + Pro (\$12–\$15/mo) | Open (MIT), Free | VoiceInk ~\$25; Aqua ~\$10/mo; MacWhisper freemium | **PolyForm Noncommercial 1.0.0**, Free (source open); ad hoc signed macOS preview, unsigned Win/Linux |
| **Offline / privacy** | Hybrid (local Whisper/Parakeet + optional cloud) | Cloud-only (zero-retention agreements) | **100% local** (opt-in Ollama/BYOK cleanup) | VoiceInk & MacWhisper local; Aqua cloud-only | **100% local & offline**; private defaults (history, audio retention, LLM Modes, auto repo context, natural commands, Draw, Notetaker, system audio, dev syntax, auto-updates, external controls off) + **universal password-field guard** (`AXSecureTextField` / AT-SPI `PasswordText` / UIA `IsPassword`) + per-app privacy blacklist |
| **Speech models** | Whisper (Tiny→Turbo), Parakeet V2/V3, Cohere, cloud | Proprietary cloud | Parakeet v3, Whisper (Vulkan/Metal GGUF), Moonshine, Cohere | Whisper/Parakeet local; Avalon (Aqua cloud) | **Apple SpeechAnalyzer + `DictationTranscriber`** (54 locales on macOS 26), **Nano Q3 MLX** (219 MB; fused projections, folded BN, compiled activations, `async_eval`), **Nano Q3/Q4 GGUF**, opt-in **Whisper `large-v3-turbo` GGUF** & **Parakeet V3 GGUF** (Metal/Vulkan/CUDA features + backend reporting), plus browser **WebGPU Q3** playground (`heycadence.xyz`) |
| **Custom vocabulary & snippets** | Vocabulary + replacements | Dictionary + **auto-learn from edits** + Voice Snippets | Custom dictionary | Custom vocabulary & rules | **Shipped (`v0.4`):** `dictionary.toml` replacements, voice snippets, workspace vocab overlay, spelling suggestions, **Nano MLX BPE prefix-trie bias hints** (hardened), **GGUF vocabulary hints** (native for Whisper/Parakeet + conservative post-decode for Cohere v2), Apple Speech `contextualStrings`, opt-in **spoken dev syntax**, and explicit **Learn Correction** |
| **AI cleanup & Modes** | Built-in + Custom Modes via local or cloud LLM | Zero-setup filler removal, grammar, tone | Opt-in Ollama / Apple Intelligence / BYOK | Aqua smart formatting; VoiceInk optional LLM | **Shipped (`v0.4`):** opt-in local English filler/restart cleanup, local writing styles, Apple writing previews, and **opt-in local / BYOK LLM Modes** (`llm_modes.rs`: Ollama, `llama.cpp`, local MLX, HTTPS BYOK with prompt-injection boundary & privacy gating) |
| **Context awareness** | Active app, selection, clipboard | Active app + **IDE file tagging** | None | Aqua reads screen/window context | **Shipped (`v0.4`):** cross-OS per-app writing-style overrides, MCP/IPC workspace vocab, and **opt-in automatic active-repo context** (`repo_context.rs`: editor/terminal detection, `.git` walk, secret exclusions, TTL cache) |
| **Voice commands / editing** | LLM prompt Modes | **Command Mode** (edit selection by voice) | None | Limited | **Shipped (`v0.4`):** 14-language voice commands + custom triggers, **opt-in natural voice commands + confirmation gate** (`intent.rs`: lexical + optional local int8 ONNX classifier, destructive `Send`/`DeleteThat` never auto-act), and **cross-OS preview-and-confirm selection rewrites** |
| **Hands-free / wake word** | Hotkey-driven | Hands-free + `"Hey Flow"` | Hotkey + Silero VAD trim | Hotkey-driven | Bundled `hey_cadence.onnx` + 60s custom wake-word enrollment + Silero VAD + dictation-tuned endpointing + cross-engine **Whisper Mode**; modifier-only PTT, `Esc` cancel, live words, Bluetooth tap fallback, **battery-aware throttling** (`power.rs`) |
| **History & playback** | Full history, replay, re-run with another Mode | History + cross-device sync | Local history | History + SRT/VTT/MD export (MacWhisper) | **Shipped (`v0.3–v0.4`):** searchable local history, WAV replay, re-transcribe preview with original restore, timed audio retention (opt-in), inline Draw attachments, and explicit **Learn Correction** |
| **Meetings & file transcription** | Drag-drop media + macOS Meetings | Notetaker + auto-screenshots (cloud) | None | MacWhisper powerhouse | **Shipped (`v0.4`):** Local **Notes** tab with battery-aware auto-screenshots, Lightbox, atomic Markdown export, gated CLI/MCP, dual/device-only/per-app system audio, pinned **WeSpeaker ONNX acoustic speaker diarization**, plus general media transcription with **VAD speech-aligned `.srt`/`.vtt` cues** |
| **Screen annotation (Draw)** | **Draw** (circle screen while speaking) | None | None | None | **Shipped (`v0.4`):** Opt-in **Cadence Draw** (`⌃⌥D`) with macOS multi-display, Windows DXGI/Win32 & Linux X11/Portal/PipeWire capture & overlays, **One Euro stroke smoothing**, anti-aliased halo strokes, and History attachments |
| **Linux / CLI / audio UX** | Wayland build, audio ducking | Polished desktop + mobile | CLI flags + `SIGUSR1`/`SIGUSR2` | Good audio-interface support (VoiceInk) | **Shipped (`v0.4`):** CLI (`--toggle/--cancel/--last/--dictate/--transcribe/--notes/--check-update/--diagnose`), `SIGUSR1/2`, media duck/pause, Mac Electron/Chromium discovery + insertion confirmation, **Linux Wayland verified `libei` fallback with non-US layout routing** + headless GNOME Wayland E2E harness, Windows UIA insertion, portable Q3 `v0.4` packager, verified auto-updater & package manifests |
| **Agent / launcher integration** | None | None | Signals only | None | **Shipped (`v0.3–v0.4`):** local `0600` socket / named pipe JSON-RPC, gated `cadence-mcp`, plugins for Claude Code, Antigravity, Cursor, Codex, Raycast |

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
| Engines & Speed (`v0.4`) | **Nano Q3 MLX** encoder fusion/BN folding/compiled activations/`async_eval`; **GPU GGUF** (`vulkan`/`cuda` features + backend reporting); opt-in **Whisper `large-v3-turbo`** & **Parakeet V3** GGUF catalog entries; GGUF vocabulary hints; Apple Speech `DictationTranscriber` (54 locales); portable Q3 `v0.4` packager | Landed on `v0.4` (`crates/cadence-nano`, `crates/cadence-gguf`, `models.toml`, `tools/gguf-q3`, `apple/`) |
| AI Modes, Context & Intent (`v0.4`) | Opt-in **local / BYOK LLM Modes**, opt-in **automatic active-repo context**, 14-language + custom voice commands, **opt-in natural voice intent + confirmation gate**, cross-OS per-app writing-style overrides & selection rewrites | Landed on `v0.4` (`llm_modes.rs`, `repo_context.rs`, `intent.rs`, `commands.rs`, `session.rs`, `settings.rs`) |
| Audio & Notes (`v0.4`) | Pinned **WeSpeaker ONNX acoustic speaker diarization**, Notetaker device-only & per-app audio capture, dictation-tuned endpointing, cross-engine **Whisper Mode**, VAD speech-aligned SRT/VTT cues, Bluetooth tap fallback | Landed on `v0.4` (`diarize.rs`, `notetaker.rs`, `system_audio.rs`, `vad.rs`, `files.rs`) |
| OS Privacy, Power & Input (`v0.4`) | **Universal password-field guard** (macOS/Linux/Windows), **Linux Wayland verified `libei` fallback** with non-US keyboard layout routing + headless GNOME Wayland E2E harness, **battery-aware throttling**, Draw **One Euro stroke smoothing**, `--diagnose` CLI, macOS Electron/Chromium text-box discovery | Landed on `v0.4` (`privacy.rs`, `insert/wayland_ei.rs`, `power.rs`, `draw.rs`, `tools/linux-test/`) |

Standalone 2-bit MLX weights (`cohere-transcribe-2.0-nano-2bit`, `191 MB`) remain published on Hugging Face for custom use and are not bundled in the app.

---

## 3. Remaining Future Scope (Post-`v0.4` Code)

All `v0.3.1` hardening items and Tiers 1–2 software features are now landed on `v0.4` ([v0.4 roadmap plan](superpowers/plans/2026-12-29-v04-full-roadmap.md)). What genuinely remains is operational release signing, physical non-macOS hardware sign-off, the companion phone app, and human/field studies:

### 1. Signing, Distribution & Release Infrastructure
- **Apple Developer ID signing & notarization** for macOS `.dmg`/`.app` releases.
- **Windows Authenticode signing** and publishing generated Homebrew Cask, Winget, Scoop, AUR, and Flatpak manifests to their respective taps/repositories.
- Quarantined clean-install, upgrade, and uninstall validation on macOS, Windows, and Linux.

### 2. Physical Windows & Linux Hardware Sign-Off
- Native desktop hardware runs (using [docs/testing-windows-linux.md](testing-windows-linux.md) and [tools/testing/run_smoke.py](../tools/testing/run_smoke.py)) for:
  - Wayland `libei` delivery across US and non-US layouts (AZERTY, QWERTZ, Dvorak) on GNOME/KDE/Sway.
  - Windows UIA insertion & password-field rejection across native Win32/UWP/Chromium/Electron apps.
  - Draw overlays, Notetaker, WASAPI/PipeWire system audio, 60s wake-word enrollment, battery throttling, and Vulkan/CUDA GPU GGUF hosts on physical GPUs.
  - Portable Q3 `v0.4` Windows/Linux bundle build & smoke validation.
- Apple Silicon hardware latency/WER regression run on the fused/folded `cadence-nano` Q3 MLX encoder and real-audio bias-hint holdout eval.

### 3. Phone Companion (Zero-Cloud Wireless Mic & Live Remote)
- Resume the paused Flutter app ([phone/](../phone/)) and port the LAN receiver from Python into Rust on `AudioBus`.

### 4. Human & Field Studies
- Real-speaker recall and room-noise study, editing-time study, and 10-user keyboard/VoiceOver onboarding accessibility check (remaining from `v0.2.1` validation).

---

## 4. Recommended Next Steps

| Phase | Focus | Why First |
|---|---|---|
| **1. `v0.4` Hardware Sign-Off & Benchmarks** | Run Apple Silicon Nano Q3 latency/WER parity + physical Windows/Linux desktop checklists (`tools/testing/run_smoke.py`, Wayland/UIA/GPU GGUF/portable Q3) | Validates all landed `v0.4` software on real hardware before tagging |
| **2. Signing & Package Publishing** | Apple Developer ID notarization, Windows Authenticode signing, publish Homebrew/Winget/Scoop/AUR/Flatpak manifests | Removes Gatekeeper/SmartScreen friction for end users |
| **3. Field Studies** | Real-speaker noise/recall evals, editing-time study, VoiceOver/keyboard onboarding check | Grounds future UX & accuracy work in measured human usage |
| **4. Phone Companion** | Resume Flutter app ([phone/](../phone/)) and port LAN receiver into Rust on `AudioBus` | Completes the zero-cloud wireless mic & live remote story |
