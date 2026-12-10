# Cadence

Free, open-source dictation for everyone, on macOS, Windows and Linux. Hold a hotkey, talk, release: the words are typed into whatever app you're in. Speech recognition runs on your own computer (the GPU on Apple Silicon Macs, the CPU elsewhere), so no audio or text leaves it and it works offline.

**Status (2026-12-10): early.** The app records, transcribes and pastes. It has been run and measured on macOS only; the Windows and Linux builds haven't been tried on a real machine yet. Not built yet: voice-activity endpointing, the wake word and voice commands. The full plan with every decision and measurement is in [`docs/plan.md`](docs/plan.md).

## Install

Download the build for your computer from the [Releases page](https://github.com/happypeepo/Cadence/releases) and open it. Cadence lives in the menu bar (macOS) or the system tray (Windows, Linux). Hold **Alt+Space**, talk, and let go; the text appears in the app you're typing in. The first launch downloads the speech model.

| Platform | Speech model | Runs on |
|---|---|---|
| macOS, Apple Silicon | Cohere Transcribe Nano, 4-bit (350 MB) | the GPU, through MLX |
| Windows (x64), Linux (x64) | the same model, 8-bit GGUF (528 MB) | the CPU, through transcribe.cpp |

All 14 languages work on every platform. The cross-platform builds aren't on the Releases page yet; today it has **Cadence for Mac (Swift)**, a separate native Mac app that uses Apple's built-in speech recognition (SpeechAnalyzer), so it needs no model download.

On first use:
- **macOS:** allow microphone access, and allow Cadence under System Settings → Privacy & Security → Accessibility so it can paste.
- **Windows:** allow microphone access under Settings → Privacy & security → Microphone.
- **Linux:** pasting presses Ctrl+V for you; it hasn't been tested on Wayland yet.

## Compared with Handy and Wispr Flow

| | Cadence | Handy | Wispr Flow |
|---|---|---|---|
| Where speech is transcribed | **On your computer** | On your computer | Wispr's servers ("Transcription always occurs on the cloud") |
| Works offline | **Yes** | Yes | No, needs an internet connection |
| Price | **Free, no word limit** | Free, no word limit | Free with a weekly word limit; Pro $15/month ($12 billed yearly) |
| Model download for 14 languages | **350 MB** on Apple Silicon (Nano, 4-bit); 528 MB elsewhere (8-bit) | ~1.8 GB (Cohere Transcribe); Parakeet V3 is ~478 MB but covers 9 of these 14 | None: cloud |
| Error rate, FLEURS, 14 languages (lower is better) | **6.41%** | 7.67% with Whisper large-v3-turbo; Parakeet V3 10.18% on its 9 languages (Cadence 6.67% on the same) | Not measured |
| Engine time per 7–13 s clip, M4 MacBook Air | **114 ms** p50 (Windows and Linux not measured) | Not measured as Handy | Not measured |
| Languages | 14 | 14 to 99+, depending on the model | 100+ |
| Platforms | **macOS, Windows, Linux** | macOS, Windows, Linux | Mac, Windows, iPhone, Android |
| Source code | **Open source (MIT)** | Open source (MIT) | Closed |
| AI clean-up and rewriting | Rule-based | Optional, off by default; sends text to an LLM provider you choose, or Apple Intelligence on device | Yes: removes filler words and self-corrections; Command Mode rewrites selected text (paid plans) |
| Hands-free start | Planned: wake word, voice commands | No | Hands-free mode; "Hey Flow" commands with Command Mode on |

- **How the error rates were measured:** the Handy column is the open models Handy offers (Whisper large-v3-turbo, Parakeet V3), run through mlx-audio on the same 700 FLEURS clips as Cadence, not Handy's own runtime. Handy can also run Cohere Transcribe, the model family Cadence uses, so with that model the accuracy gap shrinks or closes. Wispr Flow wasn't tested.
- **Sources for the other apps** (checked 2026-12-10): [handy.computer docs](https://handy.computer/docs/models), [Handy on GitHub](https://github.com/cjpais/Handy), [Wispr Flow pricing](https://wisprflow.ai/pricing), [Wispr Flow data controls](https://wisprflow.ai/data-controls), [Wispr Flow Command Mode](https://docs.wisprflow.ai/articles/4816967992-how-to-use-command-mode).

## Numbers

All measured on an M4 MacBook Air (24 GB, fanless) on 2026-12-09 and 2026-12-10, unless marked otherwise. Nothing has been measured on Windows or Linux yet. Error rates are word error rate (character error rate for zh, ja and ko), with 95% bootstrap confidence intervals. Lower is better.

### Quality

Cadence uses one model, Cohere Transcribe Nano at 4-bit (`nano-q4`), for 14 languages. The other open models were run on the same clips through mlx-audio.

| Test set | Cadence | Whisper large-v3-turbo | Parakeet v3 |
|---|---|---|---|
| FLEURS, 14 languages, 700 clips | **6.41%** [5.67, 7.16] | 7.67% [6.91, 8.43] | covers 9 of 14 |
| FLEURS, Parakeet's 9 languages, 450 clips | **6.67%** [5.72, 7.71] | 7.49% [6.53, 8.53] | 10.18% [9.21, 11.15] |
| Dictation-style clips, synthetic voices, 70 clips | **22.6%** [16.9, 28.9] | 28.6% [21.4, 36.4] | 28.8% [22.5, 36.0] |

- **Apple's on-device engine** (SpeechAnalyzer), English only: FLEURS 7.7% vs Cadence 5.7%, synthetic dictation 42% vs 23%. It covers 9 of the 14 languages.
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
| App bundle | not measured: there's no packaged build yet |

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
  - **Rust, GGUF** (`crates/cadence-gguf`, the default on Windows and Linux; not merged into `main` yet): the same model on transcribe.cpp, the runtime Handy uses. On Windows it talks over loopback TCP.
  - **Python** (`cadence/host`, mlx-audio): kept as the reference. Both give the same text on 96.4% of 140 test clips, with the same error rate (6.37% vs 6.29%).
- **Planned and not built yet:** the recording indicator on Windows and Linux (a floating pill; the notch indicator is macOS only), Silero VAD with Smart Turn v3 for hands-free endpointing, the wake word, voice commands, and transcribing at pauses inside the desktop app (it's built and measured for the phone link).

## Stack

| Part | Built with |
|---|---|
| Desktop app | Rust; UI in cpui (native, drawn on the CPU, no web view; macOS, Windows, Linux), tray-icon, global-hotkey |
| Audio | cpal (capture), rubato (resampling) |
| Pasting | arboard (clipboard), enigo (keystrokes) |
| Notch indicator (macOS) | objc2 `NSPanel` (`crates/cadence-notch`) |
| Speech recognition | Cohere Transcribe Nano: 4-bit on MLX (Apple GPU, via mlx-rs); 8-bit GGUF on transcribe.cpp (CPU, Windows and Linux) |
| Reference host and benchmarks | Python 3 with uv, mlx-audio |
| Phone app (future work) | Flutter, Android tested |

## Repo layout

```
desktop/              the app (all platforms): src/lib.rs runs it, src/view.rs draws the terminal-style window
crates/cadence-nano/  Rust engine host: Nano model on MLX (Apple Silicon)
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
