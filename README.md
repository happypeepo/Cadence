# Cadence

Free, open-source dictation for everyone, on macOS, Windows and Linux. Hold a hotkey, talk, release: the words are typed into whatever app you're in. Speech recognition runs on your own computer (the GPU on Apple Silicon Macs, the CPU elsewhere), so no audio or text leaves it and it works offline.

**Status (2026-12-10): early.** The app records, transcribes and pastes. It has been run and measured on macOS only; the Windows and Linux builds are built automatically but haven't been tried on a real machine yet. Not built yet: voice-activity endpointing, the wake word and voice commands. The full plan with every decision and measurement is in [`docs/plan.md`](docs/plan.md).

## Install

Download the build for your computer (links in [Cadence for macOS, Windows and Linux](#cadence-for-macos-windows-and-linux)) and open it. Cadence lives in the menu bar (macOS) or the system tray (Windows, Linux). Hold **Alt+Space**, talk, and let go; the text appears in the app you're typing in. One release covers all three platforms.

| Platform | Speech engine | Download | Memory while running |
|---|---|---|---|
| macOS 26, Apple Silicon (default) | Apple speech recognition (SpeechAnalyzer), built into macOS | none | ~100 MB |
| macOS, Apple Silicon (your choice; the default before macOS 26) | Cohere Transcribe Nano, 4-bit, on the GPU (MLX) | 350 MB, once | ~360 MB |
| Windows (x64), Linux (x64) | the same Nano model, 4-bit GGUF, on the CPU (transcribe.cpp) | 335 MB, once | ~380 MB |

**On a Mac you choose the engine** under settings → engine. Apple's is ready at once and uses less memory; Nano is more accurate (FLEURS English: 5.7% word errors vs 7.7% for Apple; synthetic dictation: 23% vs 42%) and covers all 14 languages, Apple 9 of them (no Dutch, Polish, Vietnamese, Arabic or Greek, and no automatic language detection: it uses your Mac's language unless you pick one). Nano downloads only if you choose it. All 14 languages work with Nano on every platform.

On first use:
- **macOS:** allow microphone access, and allow Cadence under System Settings → Privacy & Security → Accessibility so it can paste.
- **Windows:** allow microphone access under Settings → Privacy & security → Microphone.
- **Linux:** pasting presses Ctrl+V for you; it hasn't been tested on Wayland yet.

## Cadence for macOS, Windows and Linux

**Download (v0.1.0)** from the [release page](https://github.com/happypeepo/Cadence/releases/tag/v0.1.0):

| Platform | File | Install |
|---|---|---|
| macOS, Apple Silicon | [`Cadence_0.1.0_aarch64.dmg`](https://github.com/happypeepo/Cadence/releases/download/v0.1.0/Cadence_0.1.0_aarch64.dmg) | Open the dmg and drag Cadence to Applications |
| Windows x64 | [`cadence-desktop_0.1.0_x64-setup.exe`](https://github.com/happypeepo/Cadence/releases/download/v0.1.0/cadence-desktop_0.1.0_x64-setup.exe) | Run the installer (no admin rights needed) |
| Linux x64, Debian/Ubuntu | [`cadence-desktop_0.1.0_amd64.deb`](https://github.com/happypeepo/Cadence/releases/download/v0.1.0/cadence-desktop_0.1.0_amd64.deb) | `sudo apt install ./cadence-desktop_0.1.0_amd64.deb` |
| Linux x64, other | [`Cadence_0.1.0_x86_64-linux.tar.gz`](https://github.com/happypeepo/Cadence/releases/download/v0.1.0/Cadence_0.1.0_x86_64-linux.tar.gz) | Unpack anywhere and run `cadence-desktop` |

**First start:**
- **The builds aren't signed yet.** On macOS, right-click Cadence in Applications, choose Open, then Open again (or System Settings → Privacy & Security → Open Anyway). On Windows, SmartScreen says "Windows protected your PC": choose More info → Run anyway.
- **The speech model downloads once** into Cadence's settings folder: on macOS only if you pick Nano (350 MB), on Windows and Linux on first start (335 MB). The prompt box shows the progress. Each file is checked against a fixed checksum before it's used. After that, Cadence works offline.
- **Permissions:** see "On first use" above (microphone everywhere; Accessibility on macOS so it can paste).
- **Linux:** needs a desktop with X11 or Wayland libraries, ALSA, and `libxdo` (the .deb installs them). Pasting on Wayland hasn't been tested.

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
| Model download for 14 languages | **350 MB** on Apple Silicon (Nano, 4-bit MLX); 335 MB elsewhere (4-bit GGUF) | ~1.8 GB (Cohere Transcribe); Parakeet V3 is ~478 MB but covers 9 of these 14 | None: cloud |
| Error rate, FLEURS, 14 languages (lower is better) | **6.41%** | 7.67% with Whisper large-v3-turbo; Parakeet V3 10.18% on its 9 languages (Cadence 6.67% on the same) | Not measured |
| Engine time per 7–13 s clip, M4 MacBook Air | **114 ms** p50; the Windows/Linux engine: 359 ms on this Mac's CPU, on FLEURS clips (Windows and Linux machines not measured) | Not measured as Handy | Not measured |
| Languages | 14 | 14 to 99+, depending on the model | 100+ |
| Platforms | **macOS, Windows, Linux** | macOS, Windows, Linux | Mac, Windows, iPhone, Android |
| Source code | **Open source (MIT)** | Open source (MIT) | Closed |
| AI clean-up and rewriting | Rule-based | Optional, off by default; sends text to an LLM provider you choose, or Apple Intelligence on device | Yes: removes filler words and self-corrections; Command Mode rewrites selected text (paid plans) |
| Hands-free start | Planned: wake word, voice commands | No | Hands-free mode; "Hey Flow" commands with Command Mode on |

- **How the error rates were measured:** the Handy column is the open models Handy offers (Whisper large-v3-turbo, Parakeet V3), run through mlx-audio on the same 700 FLEURS clips as Cadence, not Handy's own runtime. Handy can also run Cohere Transcribe, the model family Cadence uses, so with that model the accuracy gap shrinks or closes. Wispr Flow wasn't tested.
- **Sources for the other apps** (checked 2026-12-10): [handy.computer docs](https://handy.computer/docs/models), [Handy on GitHub](https://github.com/cjpais/Handy), [Wispr Flow pricing](https://wisprflow.ai/pricing), [Wispr Flow data controls](https://wisprflow.ai/data-controls), [Wispr Flow Command Mode](https://docs.wisprflow.ai/articles/4816967992-how-to-use-command-mode).

## Numbers

All measured on an M4 MacBook Air (24 GB, fanless) on 2026-12-09 and 2026-12-10, unless marked otherwise. Nothing has been measured on Windows or Linux machines yet. Error rates are word error rate (character error rate for zh, ja and ko), with 95% bootstrap confidence intervals. Lower is better.

### Quality

Cadence uses one model, Cohere Transcribe Nano at 4-bit (`nano-q4`), for 14 languages. The other open models were run on the same clips through mlx-audio.

| Test set | Cadence | Whisper large-v3-turbo | Parakeet v3 |
|---|---|---|---|
| FLEURS, 14 languages, 700 clips | **6.41%** [5.67, 7.16] | 7.67% [6.91, 8.43] | covers 9 of 14 |
| FLEURS, Parakeet's 9 languages, 450 clips | **6.67%** [5.72, 7.71] | 7.49% [6.53, 8.53] | 10.18% [9.21, 11.15] |
| Dictation-style clips, synthetic voices, 70 clips | **22.6%** [16.9, 28.9] | 28.6% [21.4, 36.4] | 28.8% [22.5, 36.0] |

- **Apple's on-device engine** (SpeechAnalyzer, the Mac default), English only: FLEURS 7.7% vs Nano 5.7%, synthetic dictation 42% vs 23%. It covers 9 of the 14 languages. Through Cadence's engine host: 9.4% on 20 FLEURS English clips, median 110 ms per utterance ([`results/apple_host_report.md`](results/apple_host_report.md)).
- **Where Cadence loses:** on clean (no-noise) synthetic dictation, 17.9% vs Parakeet's 15.8%. It wins overall on the noisy clips.
- **Real speakers aren't measured yet.** The dictation clips are text-to-speech, which flatters every model.
- **Per-language tables:** [`results/step2_report.md`](results/step2_report.md) and [`docs/step1_analysis.md`](docs/step1_analysis.md).

### Latency

| What | p50 | Notes |
|---|---|---|
| Engine, 7–13 s clip, back to back | 114 ms (Rust host, 140 clips) | p95 164 ms in step 1 (Python host, same model) |
| Engine, first utterance after 8 s idle | 234 ms (p90 336 ms) | the GPU clocks down when idle; both hosts are ~2× slower |
| Wait after release, long dictation (6 s+) | 25–50 ms (vs 98–141 ms) | audio is transcribed at pauses while you talk; costs +0.3 to +0.9 error points |
| Resampling to 16 kHz | 3–6 ms per 5 s | release build |
| Keep recording after release | 0 ms if you've stopped talking, ≤400 ms if not | stops cutting off the last word |
| Hotkey release to text in your app | **not measured yet** | the first real tries overlapped a benchmark on the GPU |

- **Whisper large-v3-turbo:** 1744 ms engine time on the same FLEURS clips, against Cadence's 253 ms. Parakeet v3 is a tie at 267 ms. These three were measured while builds were running, so treat them as a ratio, not absolute times.

### Size

| What | Size |
|---|---|
| Model on disk (`nano-q4`) | 350 MB, all 14 languages |
| Engine host binary (Rust) | 20 MB |
| Model resident memory | 397 MB, peak GPU memory 506 MB (Python host, step 1; the Rust host isn't measured separately) |
| Desktop app binary (release, macOS) | 7.2 MB |
| Desktop app memory at idle | 20 MB footprint, one process, plus the engine host. The earlier Tauri + Svelte build used 81 MB across four processes (app and WebKit) |
| Download (v0.1.0) | macOS dmg 50 MB (app 179 MB installed, most of it MLX's GPU kernels); Windows installer 5.7 MB; the model downloads on first start |

## How it works

```mermaid
flowchart LR
    hotkey[Global hotkey<br/>hold or toggle] --> capture
    mic[Microphone] --> capture[Capture<br/>cpal, mono]
    capture -->|on release, after a quiet tail| resample[Resample to 16 kHz<br/>rubato]
    capture -. mic level .-> notch[Notch indicator<br/>macOS]
    resample -->|float32 audio over a local socket| host
    subgraph host[Engine host process]
        frontend[Mel frontend] --> encoder[Conformer encoder] --> decoder[Decoder]
    end
    host -->|transcript JSON| insert[Paste into focused app<br/>clipboard + ⌘V or Ctrl+V, clipboard restored]
    host --> window[Window, cpui<br/>last text, timings, settings]
```

- **Two processes.** The app (Rust, [cpui](https://github.com/DEEIX-AI/cpui), the same code on every platform) owns the hotkey, the mic, pasting and the UI. Speech recognition runs in a separate engine host. A crash or model swap there never takes the app down, and the host exits by itself if the app dies.
- **Engines are plug-ins.** Every engine is an entry in [`models.toml`](models.toml) behind one socket protocol: a 4-byte length, a JSON header, then raw audio. Changing the default model means editing the manifest, not code.
- **Engine hosts:**
  - **Rust, MLX** (`crates/cadence-nano`, the default on Apple Silicon): a port of the mlx-audio Nano model onto MLX through `mlx-rs`, so the app needs no Python.
  - **Rust, GGUF** (`crates/cadence-gguf`, the default on Windows and Linux): the same model at 4-bit (Q4_K_M GGUF) on transcribe.cpp, the runtime Handy uses. On Windows it talks over loopback TCP.
  - **Python** (`cadence/host`, mlx-audio): kept as the reference. Both give the same text on 96.4% of 140 test clips, with the same error rate (6.37% vs 6.29%).
- **Planned and not built yet:** the recording indicator on Windows and Linux (a floating pill; the notch indicator is macOS only), Silero VAD with Smart Turn v3 for hands-free endpointing, the wake word, voice commands, and transcribing at pauses inside the desktop app (it's built and measured for the phone link).

## Stack

| Part | Built with |
|---|---|
| Desktop app | Rust; UI in cpui (native, drawn on the CPU, no web view; macOS, Windows, Linux), tray-icon, global-hotkey |
| Audio | cpal (capture), rubato (resampling) |
| Pasting | arboard (clipboard), enigo (keystrokes) |
| Notch indicator (macOS) | objc2 `NSPanel` (`crates/cadence-notch`) |
| Speech recognition | Cohere Transcribe Nano: 4-bit on MLX (Apple GPU, via mlx-rs); 4-bit GGUF on transcribe.cpp (CPU, Windows and Linux) |
| Reference host and benchmarks | Python 3 with uv, mlx-audio |
| Phone app (future work) | Flutter, Android tested |

## Repo layout

```
desktop/              the app (all platforms): src/lib.rs runs it, src/view.rs draws the terminal-style window
crates/cadence-nano/  Rust engine host: Nano model on MLX (Apple Silicon)
crates/cadence-gguf/  Rust engine host: Nano model as GGUF on transcribe.cpp (Windows, Linux; any platform)
crates/cadence-notch/ macOS notch recording indicator
cadence/              Python: engine contract and adapters (asr/), engine host and manager (host/), phone receiver (phone/)
bench/                benchmarks: step 1 models, step 2 scorecard, end-to-end driver, Rust/Python parity
models.toml           engine manifest
phone/                Flutter phone app (future work)
docs/                 plan, step 1 analysis, phone protocol
tests/                Python tests
```

## License

MIT, see [`LICENSE`](LICENSE). Model weights keep their own licenses (listed in [`models.toml`](models.toml) and [`docs/plan.md`](docs/plan.md)).
