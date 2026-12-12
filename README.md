# Cadence

Free, source-available dictation for noncommercial use, on macOS, Windows and Linux. Hold a hotkey (or say **"hey cadence"**), talk, and let go (or pause): the words are typed into whatever app you're in. Speech recognition, voice-activity detection, turn endpointing and wake-word detection all run on your own computer, so no audio or text leaves it and it works offline.

**Status (2026-12-12, `v0.2.0`): macOS feature-complete; Windows and Linux untested on real hardware.** Push-to-talk/toggle/modifier-only capture, `Esc` cancel, sound cues, launch at login, media audio ducking/auto-pause, zero-downtime engine hot-swap (`EngineManager`), pause-based segmentation, clickable macOS notch stop button, cross-platform floating pill UI, continuous 16 kHz audio bus with 1 s pre-roll, Silero VAD + Smart Turn v3 endpointing, custom dictionary & voice snippets, searchable local history with replay, re-transcribe & timed WAV auto-deletion (`off` / `1 week` / `1 month` / `3 months` / `6 months`), non-destructive clipboard restoration, English voice commands, the `"hey cadence"` wake word, Apple SpeechAnalyzer on macOS 26, cross-platform 4-bit GGUF engine host, CLI & Unix signal control, and an optional standalone MCP add-on (`cadence-mcp`) with workspace plugins (Claude Code, Antigravity, Cursor, Codex CLI, Raycast, and more) are all built and tested in the workspace. Not done yet: running/measuring the Windows and Linux builds on real machines (including Wayland paste), collecting real-speaker dictation recordings, live `.app` end-to-end TextEdit runs (needs interactive Accessibility grant), and resuming the paused Phone Link / Meeting Notetaker work. Full decisions, architecture, and measurements are in [`docs/plan.md`](docs/plan.md) and [`docs/v0.2-plan.md`](docs/v0.2-plan.md).

## Install

Download the build for your computer (links in [Cadence for macOS, Windows and Linux](#cadence-for-macos-windows-and-linux)) and open it (or build locally on Apple Silicon with `bash desktop/scripts/release.sh app`). Cadence lives in the menu bar (macOS) or the system tray (Windows, Linux). Hold **Alt+Space** (or switch to a bare modifier key like **Right ⌥**, **Fn**, or **Caps Lock** in Settings), talk, and let go; the text appears in the app you're typing in. You can also turn on **wake word** in Settings to dictate hands-free with **"hey cadence"**. One release covers all three platforms.

| Platform | Speech engine | Download | Memory while running |
|---|---|---|---|
| macOS 26, Apple Silicon (default) | Apple speech recognition (SpeechAnalyzer), built into macOS | none | ~100 MB |
| macOS, Apple Silicon (your choice; the default before macOS 26) | Cohere Transcribe Nano, 4-bit, on the GPU (MLX) | 350 MB, once | ~360 MB |
| Windows (x64), Linux (x64) | the same Nano model, 4-bit `Q4_K_M` GGUF, on the CPU (transcribe.cpp) | 319 MB on disk (335 MB release download), once | ~380 MB |

**On a Mac you choose the engine** under settings → engine. Apple's is ready at once and uses less memory; Nano is more accurate (FLEURS English: 5.7% word errors vs 7.7% for Apple; synthetic dictation: 23% vs 42%) and covers all 14 languages, Apple 9 of them (no Dutch, Polish, Vietnamese, Arabic or Greek, and no automatic language detection: it uses your Mac's language unless you pick one). Nano downloads only if you choose it (and ONNX voice-pipeline models download automatically when wake word is enabled). All 14 languages work with Nano on every platform.

On first use:
- **macOS:** allow microphone access, and allow Cadence under System Settings → Privacy & Security → Accessibility so it can paste (also needed for global `Esc` cancel and bare-modifier push-to-talk).
- **Windows:** allow microphone access under Settings → Privacy & security → Microphone.
- **Linux:** pastes on X11 via Ctrl+V and detects Wayland (`wl-copy` + `wtype` / `ydotool` / `dotool`); Wayland compositors can also bind `cadence-desktop --toggle` or `SIGUSR1`. Both X11 and Wayland paths are untested on real Linux hardware.

## Features & Agentic Integrations (v0.2.0)

- **Custom dictionary & voice snippets:** Edit `dictionary.toml` (or use the **dictionary** tab) for `< 1 ms` word-boundary-aware `spoken -> written` replacements and spoken snippet triggers (`insert <name>` / `snippet <name>` or exact phrase) with `{{date}}`, `{{iso_date}}`, `{{time}}`, and `{{clipboard}}` variables, plus an in-memory workspace vocabulary overlay.
- **Local history, audio replay & timed WAV auto-delete:** Searchable **history** tab backed by `history.jsonl` and optional 16 kHz mono WAV clips with copy, paste, playback (`▶`/`■`), and re-transcribe (`↻`). Configure clip retention (`off`, `1 week`, `1 month`, `3 months`, `6 months`) with automatic startup and daily sweeps that prune expired WAV files while preserving text transcripts.
- **Input polish & audio UX:** Global `Esc` to cancel active dictation cleanly, pure-Rust synthesized sound cues, launch-at-login (`SMAppService`/LaunchAgent, Windows Run key, Linux XDG autostart), bare modifier-only PTT (`RightOption`, `LeftOption`, `Fn`, `CapsLock`, `RightCmd`, `RightCtrl`) with 180 ms chord guard, media audio ducking/auto-pause (`keep` / `duck` / `pause`), and non-destructive clipboard paste (preserving non-text items and tagging temporary pastes as transient so clipboard managers ignore them).
- **CLI & Unix signals:** Control the running app cleanly without launching a duplicate GUI via `--toggle`, `--start`, `--stop`, `--cancel`, `--status [--json]`, `--last`, `--history [N] [--json]`, and `--dictate [--no-paste] [--lang CODE] [--timeout SECS]`, plus `SIGUSR1` (toggle) and `SIGUSR2` (cancel) on Unix.
- **Optional coding-agent MCP server & workspace plugins (`cadence-mcp`, separate download):** Not bundled in the main desktop installers — download the standalone `cadence-mcp` archive from the optional `mcp-v0.2.0` release (or run `cargo install --path crates/cadence-mcp`) to expose a local stdio MCP server (9 tools including `cadence_dictate`, `cadence_get_last`, `cadence_search_history`, `cadence_sync_workspace_vocab`, `cadence_add_dictionary_term`, and 3 resources) over Cadence's user-private `0600` Unix socket / Named Pipe. Agent-triggered capture always shows the visible recording indicator and sound cue (never silent capture) and can be toggled off via `agent mic access`. Configure Claude Code, Antigravity, Cursor, Codex CLI, Windsurf, Zed, VS Code, or Raycast with `cadence-mcp --install-plugin <target>` — see [`integrations/README.md`](integrations/README.md).

## Cadence for macOS, Windows and Linux

**Download (v0.2.0)** from the [release page](https://github.com/happypeepo/Cadence/releases/tag/v0.2.0):

| Platform | File | Install |
|---|---|---|
| macOS, Apple Silicon | [`Cadence_0.2.0_aarch64.dmg`](https://github.com/happypeepo/Cadence/releases/download/v0.2.0/Cadence_0.2.0_aarch64.dmg) | Open the dmg and drag Cadence to Applications |
| Windows x64 | [`cadence-desktop_0.2.0_x64-setup.exe`](https://github.com/happypeepo/Cadence/releases/download/v0.2.0/cadence-desktop_0.2.0_x64-setup.exe) | Run the installer (no admin rights needed) |
| Linux x64, Debian/Ubuntu | [`cadence-desktop_0.2.0_amd64.deb`](https://github.com/happypeepo/Cadence/releases/download/v0.2.0/cadence-desktop_0.2.0_amd64.deb) | `sudo apt install ./cadence-desktop_0.2.0_amd64.deb` |
| Linux x64, other | [`Cadence_0.2.0_x86_64-linux.tar.gz`](https://github.com/happypeepo/Cadence/releases/download/v0.2.0/Cadence_0.2.0_x86_64-linux.tar.gz) | Unpack anywhere and run `cadence-desktop` |

**First start:**
- **The builds aren't notarized yet.** On macOS, downloaded builds are ad-hoc signed, so macOS shows an "Apple could not verify 'Cadence'" warning — click **Done**, then open **System Settings → Privacy & Security → Open Anyway** (or run `xattr -dr com.apple.quarantine /Applications/Cadence.app`). On Windows, SmartScreen says "Windows protected your PC": choose More info → Run anyway.
- **The speech model downloads once** into Cadence's settings folder: on macOS only if you pick Nano (350 MB), on Windows and Linux on first start (335 MB). The prompt box shows the progress. Each file is checked against a fixed checksum before it's used. After that, Cadence works offline.
- **Permissions:** see "On first use" above (microphone everywhere; Accessibility on macOS so it can paste).
- **Linux:** needs a desktop with X11 or Wayland libraries, ALSA, and `libxdo` (the `.deb` installs them). Wayland auto-paste uses `wl-copy` with `wtype` / `ydotool` / `dotool` (untested on real Linux hardware).

**What runs where.** Nano (Cohere Transcribe 2 Nano, 14 languages) on every platform; on macOS 26 also Apple's own engine.

| Platform | Engine | Runtime | Tested |
|---|---|---|---|
| macOS 26, Apple Silicon | `apple-speech`, Apple SpeechAnalyzer (default) | Apple's on-device model | Engine host tested over its socket on macOS 26.6 |
| macOS, Apple Silicon | `nano-q4`, MLX 4-bit | GPU | Yes: the release dmg, hotkey to pasted text, 10 FLEURS clips |
| Windows x64 | `nano-q4-gguf`, GGUF Q4_K_M | CPU (transcribe.cpp) | **Built automatically only, not run on Windows** |
| Linux x64 | `nano-q4-gguf`, GGUF Q4_K_M | CPU (transcribe.cpp) | **Built automatically only, not run on Linux** |

Intel Macs and GPU acceleration on Windows and Linux (Vulkan, CUDA) aren't built.

**Measured on an M4 MacBook Air** (2026-12-10; FLEURS, 50 clips per language; both engines in turn on the same clips; the GGUF engine forced onto the CPU, as on Windows and Linux; engine time per clip):

| Engine | en | de | es | fr | ja | Mean | Latency p50 / p95 | Memory |
|---|---|---|---|---|---|---|---|---|
| `nano-q4`, MLX, GPU | 5.69% | 4.19% | 4.37% | 6.63% | 5.63% | 5.30% | 131 / 238 ms | 355 MB |
| `nano-q4-gguf`, CPU | 5.88% | 4.53% | 3.56% | 6.10% | 5.39% | 5.09% | 359 / 725 ms | 380 MB |

Same accuracy; the CPU engine is about 2.7× slower on this Mac. Speed on Windows and Linux machines depends on their CPU and hasn't been measured. Error rate is word error rate (character error rate for ja); lower is better.

## Compared with Handy and Wispr Flow

| | Cadence | Handy | Wispr Flow |
|---|---|---|---|
| Where speech is transcribed | **On your computer** | On your computer | Wispr's servers ("Transcription always occurs on the cloud") |
| Works offline | **Yes** | Yes | No, needs an internet connection |
| Price | **Free, no word limit** | Free, no word limit | Free with a weekly word limit; Pro $15/month ($12 billed yearly) |
| Model download for 14 languages | **350 MB** on Apple Silicon (Nano, 4-bit MLX); 335 MB elsewhere (4-bit `Q4_K_M` GGUF) | ~1.8 GB (Cohere Transcribe); Parakeet V3 is ~478 MB but covers 9 of these 14 | None: cloud |
| Error rate, FLEURS, 14 languages (lower is better) | **6.41%** | 7.67% with Whisper large-v3-turbo; Parakeet V3 10.18% on its 9 languages (Cadence 6.67% on the same) | Not published for 14-lang FLEURS (self-reported Canto-2: **2.1%** FLEURS English; **6.3%** on its own 14-language mix; not tested by us) |
| Engine time per 7–13 s clip, M4 MacBook Air | **114 ms** p50 (GGUF CPU on M4: 352–359 ms p50; Windows/Linux machines not measured) | Not measured as Handy | Not measured |
| Languages | 14 | 14 to 99+, depending on the model | 100+ |
| Platforms | **macOS, Windows, Linux** | macOS, Windows, Linux | Mac, Windows, iPhone, Android |
| Source code | **Source available (PolyForm Noncommercial 1.0.0)** | Open source (MIT) | Closed |
| AI clean-up and rewriting | Rule-based + custom dictionary & voice snippets | Optional, off by default; sends text to an LLM provider you choose, or Apple Intelligence on device | Yes: removes filler words and self-corrections; Command Mode rewrites selected text (paid plans) |
| Custom dictionary & snippets | **Local `dictionary.toml`, `< 1 ms` replacements + template snippets** | Custom dictionary | Dictionary + auto-learn + Voice Snippets |
| History & audio replay | **Local JSONL + WAV clips with timed auto-delete (`off`–`6m`), replay & re-transcribe** | Local transcript history | Transcript history + cross-device sync |
| Hands-free start & commands | **"hey cadence"** wake word + Silero/Smart Turn endpointing + local English voice commands | No | Hands-free mode; "Hey Flow" commands with Command Mode on |
| CLI, signals & agentic MCP | **CLI flags, `SIGUSR1`/`SIGUSR2`, optional `cadence-mcp` standalone MCP add-on & plugins** | CLI flags + `SIGUSR1`/`SIGUSR2` | No |

- **How the error rates were measured:** the Handy column is the open models Handy offers (Whisper large-v3-turbo, Parakeet V3), run through mlx-audio on the same 700 FLEURS clips as Cadence, not Handy's own runtime. Handy can also run Cohere Transcribe, the model family Cadence uses, so with that model the accuracy gap shrinks or closes. Wispr Flow wasn't tested by us; its Canto-2 report publishes **2.1%** on FLEURS English (against Cadence's **5.69%**) and **6.3%** across its own 14-language mix (internal user dictation plus Common Voice for Cantonese, Korean and Turkish, not FLEURS), plus **3.71%** on the 7-language Multilingual Open ASR Leaderboard.
- **Sources for the other apps** (checked 2026-12-11): [handy.computer docs](https://handy.computer/docs/models), [Handy on GitHub](https://github.com/cjpais/Handy), [Wispr Flow pricing](https://wisprflow.ai/pricing), [Wispr Flow data controls](https://wisprflow.ai/data-controls), [Wispr Flow Command Mode](https://docs.wisprflow.ai/articles/4816967992-how-to-use-command-mode), [Wispr Flow Canto-2 benchmarks](https://wisprflow.ai/canto-2).

## Numbers

All measured on an M4 MacBook Air (24 GB, fanless) on 2026-12-09 and 2026-12-10, unless marked otherwise. Nothing has been measured on real Windows or Linux machines yet. Error rates are word error rate (character error rate for zh, ja and ko), with 95% bootstrap confidence intervals. Lower is better.

### Quality

Cadence uses one model, Cohere Transcribe Nano at 4-bit (`nano-q4` MLX on Apple Silicon; `nano-q4-gguf` `Q4_K_M` via transcribe.cpp elsewhere), for 14 languages. The other open models were run on the same clips through mlx-audio.

| Test set | Cadence | Whisper large-v3-turbo | Parakeet v3 |
|---|---|---|---|
| FLEURS, 14 languages, 700 clips | **6.41%** [5.67, 7.16] | 7.67% [6.91, 8.43] | covers 9 of 14 |
| FLEURS, Parakeet's 9 languages, 450 clips | **6.67%** [5.72, 7.71] | 7.49% [6.53, 8.53] | 10.18% [9.21, 11.15] |
| Dictation-style clips, synthetic voices, 70 clips | **22.6%** [16.9, 28.9] | 28.6% [21.4, 36.4] | 28.8% [22.5, 36.0] |

- **GGUF CPU parity (`nano-q4-gguf` vs `nano-q4` MLX):** on 40 FLEURS clips (`en`, `de`, `es`, `ja`), GGUF CPU achieved **5.34%** mean error rate vs **5.42%** for MLX (`72.5%` identical transcripts).
- **Voice commands (`bench/commands.py`):** **95.0%** overall accuracy on 80 synthetic clips (`nano-q4` clean mode) — **6/10 (60%)** command recall and **0/70 (0%)** false positives on non-command dictation.
- **Wake word (`"hey cadence"`):** at the runtime gate (`threshold=0.85, patience=2`), **15.0% clean / 16.7% noisy** miss rate on held-out synthetic voices (`eponine`, `azelma`), **3/120** confusable false positives, and **1.74 false accepts/hour** (2 total, 0 on English and 12 other languages, 2 on Portuguese) across 1.15 hours of strictly held-out FLEURS across all 14 languages; at the single-frame training operating point (`threshold=0.60, patience=1`), **5.0% clean / 5.83% combined** (clean + 15 dB noise) miss rate, **9/120** confusable false positives, and **6.97 false accepts/hour** (8 total, 0 on English and 10 other languages: 3 French, 3 Portuguese, 2 Japanese).
- **Turn endpointing (`examples/endpoint_bench`):** **80/80** utterance ends detected on synthetic clips; **88.6%** (62/70) false cutoffs on artificial 400/800 ms mid-sentence pauses (Smart Turn v3 is trained on conversational turns rather than dictation pauses).
- **Apple's on-device engine** (SpeechAnalyzer, the Mac default on macOS 26), English only: FLEURS 7.7% vs Nano 5.7%, synthetic dictation 42% vs 23%. It covers 9 of the 14 languages. Through Cadence's engine host: 9.4% on 20 FLEURS English clips, median 110 ms per utterance ([`results/apple_host_report.md`](results/apple_host_report.md)).
- **Where Cadence loses:** on clean (no-noise) synthetic dictation, 17.9% vs Parakeet's 15.8%. It wins overall on the noisy clips.
- **Real speakers aren't measured yet.** The dictation and wake-word clips are text-to-speech, which flatters every model.
- **Per-language tables:** [`results/step2_report.md`](results/step2_report.md) and [`docs/step1_analysis.md`](docs/step1_analysis.md).

### Latency

| What | p50 | Notes |
|---|---|---|
| Engine, 7–13 s clip, back to back (MLX GPU) | 114 ms (Rust host, 140 clips) | p95 164 ms in step 1 (Python host, same model) |
| Engine, CPU GGUF (`Q4_K_M`, M4 CPU, 40 clips) | 352 ms | p95 633 ms; vs MLX 129 ms / 194 ms on the same 40 clips |
| Engine, first utterance after 8 s idle | 234 ms (p90 336 ms) | the GPU clocks down when idle; both hosts are ~2× slower |
| Wait after release, long dictation (6 s+) | 25–50 ms (vs 98–141 ms) | audio is segmented at 500 ms pauses and transcribed while you talk |
| Hands-free turn endpointing (VAD + Smart Turn v3) | 338 ms past end of speech | p95 566 ms across 80 synthetic clips |
| Resampling to 16 kHz | 3–6 ms per 5 s | release build |
| Keep recording after release | 0 ms if you've stopped talking, ≤400 ms if not | stops cutting off the last word |
| Live `Cadence.app` hotkey-to-paste (E2E) | **not measured yet** | bundle built (`241 MB`); live run needs interactive Accessibility permission (`571 ms` p50 on Python stand-in) |

- **Whisper large-v3-turbo:** 1744 ms engine time on the same FLEURS clips, against Cadence's 253 ms. Parakeet v3 is a tie at 267 ms. These three were measured while builds were running, so treat them as a ratio, not absolute times.

### Size

| What | Size |
|---|---|
| ASR model on disk (`nano-q4` MLX / `nano-q4-gguf` `Q4_K_M`) | 350 MB / 319 MB, all 14 languages |
| ONNX voice pipeline (`models/pipeline/`) | 13 MB total (Silero VAD 2.1 MB, Smart Turn v3.2 8.3 MB, openWakeWord mel/emb 2.3 MB, `hey_cadence` 393 KB) |
| Engine host binaries (`cadence-engine-host` / `cadence-gguf-host`) | 20 MB / 9.8 MB |
| Engine host resident memory | 348–358 MB (MLX Rust), 391–403 MB (GGUF CPU), 465–481 MB (Python); MLX swap returns RSS within baseline |
| Desktop app binary (release, macOS, incl. static ONNX Runtime) | 37 MB |
| Packaged `Cadence.app` bundle (macOS) | 241 MB (`cadence-desktop` + both hosts + `174 MB` `mlx.metallib` + `models.toml`) |

## How it works

```mermaid
flowchart LR
    mic[Microphone] --> bus[AudioBus<br/>cpal, 16 kHz, 1 s pre-roll]
    hotkey[Hotkey / ModKey / CLI / SIGUSR / MCP] --> bus
    bus -->|standby| ww[Wake word<br/>openWakeWord + hey_cadence.onnx]
    ww -->|triggered| vad[Silero VAD + Smart Turn v3<br/>ONNX Runtime]
    bus -->|active speech| seg[Segmenter<br/>6 s / 500 ms pauses]
    vad -->|end of turn| seg
    bus -. mic level .-> ui_ind[Notch / floating pill]
    seg -->|16 kHz f32 over socket / TCP| mgr[EngineManager<br/>health-check & hot-swap]
    subgraph host[Engine host process]
        frontend[Mel frontend] --> encoder[Conformer encoder] --> decoder[Decoder]
    end
    mgr <--> host
    mgr -->|transcript JSON| cmd{Voice command?}
    cmd -->|yes| action[Keystroke / setting action]
    cmd -->|no| dict[Dictionary & snippets<br/>dictionary.toml + repo vocab]
    dict --> hist[HistoryStore<br/>JSONL + timed WAV clips]
    dict --> insert[Non-destructive paste<br/>or return to CLI / MCP]
    hist --> window[Window, cpui<br/>home / history / dictionary tabs]
```

- **Two processes.** The app (Rust, [cpui](https://github.com/DEEIX-AI/cpui), the same code on every platform) owns the hotkey/modifier listener, `Esc` cancel, sound cues, media ducking, continuous audio bus, Silero VAD, Smart Turn v3, wake word, pause segmentation, command parsing, dictionary/snippets, local history, non-destructive pasting, local IPC/MCP bridge, and the UI. Speech recognition runs in a separate engine host supervised by `EngineManager` (with startup health checks, zero-downtime hot-swapping, and automatic crash restart).
- **Engines are plug-ins.** Every engine is an entry in [`models.toml`](models.toml) behind one socket protocol: a 4-byte length, a JSON header, then raw audio (Unix socket on macOS/Linux, loopback TCP on Windows). Missing models and pipeline ONNX files download automatically with SHA-256 verification.
- **Engine hosts:**
  - **Rust, MLX** (`crates/cadence-nano`, the default on Apple Silicon): a port of the mlx-audio Nano model onto MLX through `mlx-rs`, so the app needs no Python.
  - **Swift, Apple SpeechAnalyzer** (`apple/`, `cadence-apple-host`, the default on macOS 26): uses Apple's on-device SpeechAnalyzer with zero model download.
  - **Rust, GGUF** (`crates/cadence-gguf`, the default on Windows and Linux): the same model at 4-bit (`Q4_K_M` GGUF) on transcribe.cpp, the runtime Handy uses. On Windows it talks over loopback TCP.
  - **Python** (`cadence/host`, mlx-audio): kept as the parity reference. Both give the same text on 96.4% of 140 test clips, with the same error rate (6.37% vs 6.29%).

## Stack

| Part | Built with |
|---|---|
| Desktop app | Rust; UI in cpui (native, drawn on the CPU, no web view; macOS, Windows, Linux), tray-icon, global-hotkey |
| Audio | cpal (dedicated capture thread + `AudioBus` hot-plug), rubato (streaming 16 kHz FFT resampling) |
| VAD, Turn & Wake Word | ONNX Runtime (`ort`, statically linked): Silero VAD v6.3, Smart Turn v3.2 (`rustfft` Whisper mel), openWakeWord + `hey_cadence.onnx` |
| Pasting & Commands | Native `NSPasteboardItem` / Win32 clipboard / Wayland (`wl-copy` + `wtype`/`ydotool`/`dotool`), `arboard`, `enigo`, deterministic command grammar |
| Dictionary, History & Media | `toml` / `serde_json` (`dictionary.toml`, `history.jsonl` + WAV retention), CoreAudio / WASAPI / `wpctl`/`playerctl` ducking, synthesized `cpal` cues |
| IPC, Signals & MCP | User-private `0600` Unix socket / Named Pipe JSON-RPC, `signal-hook` (`SIGUSR1`/`SIGUSR2`), optional standalone `cadence-mcp` stdio MCP crate |
| Recording indicator | macOS: objc2 `NSPanel` with clickable stop button (`crates/cadence-notch`); Windows/Linux: cpui floating pill |
| Speech recognition | Apple SpeechAnalyzer (`apple/`, macOS 26); Cohere Transcribe Nano: 4-bit on MLX (Apple GPU, via mlx-rs) and 4-bit `Q4_K_M` GGUF on transcribe.cpp (CPU, Windows and Linux) |
| Packaging | `cargo-packager` (`desktop/scripts/release.sh`, `.github/workflows/release.yml`) |
| Reference host and benchmarks | Python 3 with uv, mlx-audio |
| Phone app (future work) | Flutter, Android tested |

## Repo layout

```
desktop/              the app (all platforms): lib.rs, main.rs, view.rs, settings.rs, capture.rs, engine.rs, segment.rs, vad.rs, wakeword.rs, commands.rs, hotkey.rs, modkey.rs, dictionary.rs, history.rs, audio_out.rs, autostart.rs, media.rs, ipc.rs, signals.rs, insert/
crates/cadence-mcp/   optional standalone stdio MCP server, workspace vocab scanner, and plugin installer (separate download)
crates/cadence-nano/  Rust engine host: Nano model on MLX (Apple Silicon)
apple/                Swift engine host (cadence-apple-host) on macOS 26 SpeechAnalyzer
crates/cadence-gguf/  Rust engine host: Nano Q4_K_M GGUF on transcribe.cpp (Windows, Linux, macOS CPU)
crates/cadence-notch/ macOS notch recording indicator with clickable stop button
integrations/         ready-to-use agentic plugins & bundles (Claude Code, Antigravity, Cursor, Codex CLI, Raycast)
cadence/              Python: engine contract and adapters (asr/), engine host and manager (host/), phone receiver (phone/)
bench/                benchmarks: step 1/2 scorecards, E2E driver, Rust/Python/GGUF parity, command eval, wake-word trainer
models.toml           engine manifest (pinned Hub revisions + SHA-256)
phone/                Flutter phone app (future work)
docs/                 plan, v0.2.0 plan, step 1 analysis, phone protocol
tests/                Python tests
```

## License

PolyForm Noncommercial 1.0.0, see [`LICENSE`](LICENSE). Model weights keep their own licenses (listed in [`models.toml`](models.toml) and [`docs/plan.md`](docs/plan.md)).
