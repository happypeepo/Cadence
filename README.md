# Cadence

Local dictation for macOS on Apple Silicon. Hold a hotkey, talk, release: the words are typed into whatever app you're in. Speech recognition runs on the Mac's GPU. No audio or text leaves the machine.

**Status (2026-12-10): a working prototype, not a release.** The menu-bar app records, transcribes and pastes. Not built yet: the voice-activity endpointing, the wake word, voice commands, packaging, Windows and Linux. The full plan with every decision and measurement is in [`docs/plan.md`](docs/plan.md).

## Numbers

All measured on an M4 MacBook Air (24 GB, fanless) on 2026-12-09 and 2026-12-10, unless marked otherwise. Error rates are word error rate (character error rate for zh, ja and ko), with 95% bootstrap confidence intervals. Lower is better.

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
| App bundle | not measured: there's no packaged build yet |

## How it works

```mermaid
flowchart LR
    hotkey[Global hotkey<br/>hold or toggle] --> capture
    mic[Microphone] --> capture[Capture<br/>cpal, mono]
    capture -->|on release, after a quiet tail| resample[Resample to 16 kHz<br/>rubato]
    capture -. mic level .-> notch[Notch indicator<br/>NSPanel]
    resample -->|float32 audio over a Unix socket| host
    subgraph host[Engine host process]
        frontend[Mel frontend] --> encoder[Conformer encoder] --> decoder[Decoder]
    end
    host -->|transcript JSON| insert[Paste into focused app<br/>clipboard + ⌘V, clipboard restored]
    host --> window[Menu-bar window<br/>last text, timings, settings]
```

- **Two processes.** The menu-bar app (Rust, Tauri) owns the hotkey, the mic, pasting and the UI. Speech recognition runs in a separate engine host. A crash or model swap there never takes the app down, and the host exits by itself if the app dies.
- **Engines are plug-ins.** Every engine is an entry in [`models.toml`](models.toml) behind one socket protocol: a 4-byte length, a JSON header, then raw audio. Changing the default model means editing the manifest, not code.
- **Two engine hosts:**
  - **Rust** (`crates/cadence-nano`, the default): a port of the mlx-audio Nano model onto MLX through `mlx-rs`, so the Mac app needs no Python.
  - **Python** (`cadence/host`, mlx-audio): kept as the reference. Both give the same text on 96.4% of 140 test clips, with the same error rate (6.37% vs 6.29%).
- **Planned and not built yet:** Silero VAD with Smart Turn v3 for hands-free endpointing, the wake word, voice commands, and transcribing at pauses inside the desktop app (it's built and measured for the phone link).

## Stack

| Part | Built with |
|---|---|
| Desktop app | Rust, Tauri 2, Svelte 5 + TypeScript (SvelteKit, static) |
| Audio | cpal (capture), rubato (resampling) |
| Pasting | arboard (clipboard), enigo (keystrokes) |
| Notch indicator | objc2 `NSPanel` (`crates/cadence-notch`) |
| Speech recognition | MLX on the Apple GPU via mlx-rs; Cohere Transcribe Nano, 4-bit |
| Reference host and benchmarks | Python 3 with uv, mlx-audio |
| Phone app (future work) | Flutter, Android tested |

## Repo layout

```
desktop/              menu-bar app (Tauri): src-tauri/ is the Rust side, src/ the Svelte window
apple/                Cadence for Mac: separate Swift app on Apple SpeechAnalyzer (see below)
crates/cadence-nano/  Rust engine host: Nano model on MLX
crates/cadence-notch/ macOS notch recording indicator
cadence/              Python: engine contract and adapters (asr/), engine host and manager (host/), phone receiver (phone/)
bench/                benchmarks: step 1 models, step 2 scorecard, end-to-end driver, Rust/Python parity
models.toml           engine manifest
phone/                Flutter phone app (future work)
docs/                 plan, step 1 analysis, phone protocol
tests/                Python tests
```

## Run it

Needs an Apple Silicon Mac, Rust, Node 22 and [uv](https://docs.astral.sh/uv/).

```bash
uv sync
```

```bash
cargo build --release -p cadence-nano
```

```bash
cd desktop && npm install && npm run tauri dev
```

The model goes in `models/nano-q4`. `bench/step1.sh` converts it from the Hub weights. The default hotkey is Alt+Space. Pasting needs Accessibility permission (System Settings → Privacy & Security → Accessibility).

Tests:

```bash
cargo test -p cadence-desktop -p cadence-nano -p cadence-notch
```

```bash
uv run pytest -m "not models"
```

## Cadence for Mac (Swift, Apple SpeechAnalyzer)

A second, separate app: the same hold-to-talk dictation, written in Swift, with Apple's built-in on-device speech recognizer (SpeechAnalyzer and SpeechTranscriber, macOS 26) instead of the Nano model. Nothing to download but Apple's own language model, and no audio or text leaves the Mac.

**Install:** download `Cadence-mac-0.1.0.zip` from the [swift-v0.1.0 release](https://github.com/happypeepo/Cadence/releases/tag/swift-v0.1.0), unzip it, and drag `Cadence.app` to Applications. Needs macOS 26 on an Apple Silicon Mac.

The app isn't notarized, so the first open is blocked. Open it once, then go to System Settings → Privacy & Security, scroll to "Cadence was blocked", and click **Open Anyway**. (Or in Terminal: `xattr -dr com.apple.quarantine /Applications/Cadence.app`.)

On first launch it asks for the microphone. Pasting into other apps needs Accessibility: System Settings → Privacy & Security → Accessibility → turn on Cadence. Until then the transcript is left on the clipboard. If your language's speech model isn't on the Mac yet, the settings window has a Download button (a one-time download from Apple).

**Use:** hold ⌥Space, talk, release. A quick tap starts it hands-free; tap again to stop. Or choose Toggle mode. While you talk, the live transcript shows under the camera notch (a pill under the menu bar on Macs without one); when you stop, the final text is pasted into the app you're in and your clipboard is put back. The menu-bar icon opens Settings: language, microphone, shortcut, mode, and the last transcript with its timings.

**How it differs from the Tauri app:**

| | Cadence (Tauri) | Cadence for Mac (Swift) |
|---|---|---|
| Speech engine | Cohere Transcribe Nano, 4-bit, on the GPU (MLX) | Apple SpeechAnalyzer, part of macOS |
| Languages | 14 | the 9 of those 14 Apple supports (en, fr, de, it, es, pt, zh, ja, ko), plus other Apple locales |
| Accuracy, English (offline, same clips) | FLEURS 5.7%, synthetic dictation 23% | FLEURS 7.7%, synthetic dictation 42% |
| Live text while talking | no | yes |
| Download | app + 350 MB model | 1 MB (0.4 MB zipped) app; Apple's language model if not already installed |
| Platforms | macOS (Windows, Linux planned) | macOS 26, Apple Silicon |

**Measured** (M4 MacBook Air, 2026-12-10; audio played into the BlackHole loopback and recorded by the app's own pipeline, no hotkey or paste; [`results/swift_app_report.md`](results/swift_app_report.md)):

| What | Result |
|---|---|
| FLEURS English, 20 clips, word error rate as pasted (streamed while playing) | 10.4% |
| Same clips, whole-file transcription | 9.4% |
| 35 dictation prompts spoken by `say`, against the written form | 23.2% |
| Release to final text, 55 utterances | median 155 ms, p90 207 ms, max 266 ms |
| of which the quiet tail (waiting for the last word) | median 13 ms, max 96 ms |
| Key press to first audio buffer | 118–152 ms (4 utterances in a debug run, not part of the 55 above) |

These are small samples (20 FLEURS clips; the 7.7% above was 50 clips, offline) and were measured with other sessions' processes running. The Tauri app's release-to-text isn't measured yet, so the two apps' latencies can't be compared.

Not verified by a test: a physical hotkey press, pasting into another app (the clipboard save and restore is unit-tested), the menu-bar icon, and the indicator on a real notch (checked as an offscreen render). The source is in [`apple/`](apple/); `apple/build.sh` makes the release zip.
