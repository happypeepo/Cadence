<div align="center">

<img src="desktop/icons/icon.png" width="72" alt="Cadence" />

# Cadence

Private, local voice dictation for macOS, Windows & Linux — hold a hotkey or say **"hey cadence"**, speak, and text types straight into any app. Nothing leaves your computer.

![v0.4.0](https://img.shields.io/badge/release-v0.4.0-0969da)
![Platforms](https://img.shields.io/badge/platforms-macOS%20%7C%20Win%20%7C%20Linux-2da44e)
![Languages](https://img.shields.io/badge/languages-14%20(54%20Apple%20locales)-6e7781)
![Offline](https://img.shields.io/badge/privacy-100%25%20offline-8250df)
![License](https://img.shields.io/badge/license-PolyForm%20NC%201.0-bf8700)

[Download](#download--quick-start) · [Highlights](#highlights-v040) · [Benchmarks](#benchmarks) · [Compare](#cadence-vs-wispr-flow-vs-superwhisper) · [How it works](#how-it-works)

</div>

> [!NOTE]
> **Status (`v0.4.0` public preview):** Apple Silicon macOS is verified end-to-end (ad hoc signed, no Apple notarization). Windows x64 and Linux x64 builds are unsigned; Wayland `libei`, Windows UIA, Draw, Notes, system audio, and CLI diagnostics have passed CI/automated tests there, with physical desktop hardware verification still pending. See the [changelog](CHANGELOG.md), [earlier v0.2.1 test report](docs/v0.2.1.md), and [build instructions](CONTRIBUTING.md).

## Download & Quick Start

<p>
  <a href="https://github.com/happypeepo/Cadence/releases/download/v0.4.0/Cadence_0.4.0_aarch64.dmg"><img src="https://img.shields.io/badge/macOS_Apple_Silicon-.dmg-0969da?style=for-the-badge&logo=apple&logoColor=white" alt="Download macOS Apple Silicon .dmg" /></a>
  <a href="https://github.com/happypeepo/Cadence/releases/download/v0.4.0/cadence-desktop_0.4.0_x64-setup.exe"><img src="https://img.shields.io/badge/Windows_x64-.exe-0078D6?style=for-the-badge&logo=windows&logoColor=white" alt="Download Windows x64 installer" /></a>
  <a href="https://github.com/happypeepo/Cadence/releases/download/v0.4.0/cadence-desktop_0.4.0_amd64.deb"><img src="https://img.shields.io/badge/Ubuntu_%2F_Debian_x64-.deb-E95420?style=for-the-badge&logo=ubuntu&logoColor=white" alt="Download Ubuntu/Debian .deb" /></a>
  <a href="https://github.com/happypeepo/Cadence/releases/download/v0.4.0/Cadence_0.4.0_x86_64-linux.tar.gz"><img src="https://img.shields.io/badge/Linux_x64-.tar.gz-555555?style=for-the-badge&logo=linux&logoColor=white" alt="Download Linux x64 tarball" /></a>
  &nbsp;<a href="https://github.com/happypeepo/Cadence/releases/tag/v0.4.0">All v0.4.0 release assets →</a>
</p>

- **macOS 26 (Apple Silicon, default):** Apple SpeechAnalyzer + `DictationTranscriber` fallback (`apple-speech`) — **0 MB** download, **~100 MB** RAM, **54 locales** (including Arabic, Greek, Hindi, Dutch, Polish, and Vietnamese).
- **macOS (Apple Silicon, optional / pre-26 default):** [Cohere Transcribe Nano 3-bit MLX GPU](https://huggingface.co/happypeepo/cohere-transcribe-2.0-nano-3bit) (`nano-q3`) — **219 MB** once, **~280 MB** RAM (`297 MB` peak), all 14 languages, with fused encoder projections, folded BatchNorm, compiled activations, and `async_eval` pipelining.
- **Windows & Linux (x64, `v0.4.0` installers):** Download the **335 MB** Nano Q4 GGUF speech model on first use, or choose opt-in pinned **Whisper `large-v3-turbo`** and **Parakeet V3** GGUF catalog entries (with optional Vulkan/CUDA GPU builds and vocabulary hints). The **228 MB** portable `Q3_K_M` packager ([portable manifest](tools/gguf-q3/q3.toml) · [build guide](tools/gguf-q3/README.md)) is updated for `v0.4` with bundled `hey_cadence.onnx` and `SHA256SUMS`.

**Get started:**
- **Talk:** Hold **Alt+Space** (Option+Space on macOS, or switch to a bare modifier like **Right ⌥**, **Fn**, or **Caps Lock** in Settings), or enable **"hey cadence"** wake word. Press `Esc` anytime to cancel, or use **Try dictation** inside the app to practice without saving to history.
- **Switch engine (Mac):** Pick Apple SpeechAnalyzer (zero download, lower RAM) or Nano MLX (14 languages, higher accuracy) under *Settings → Engine*.
- **Upgrading from v0.1 / v0.2.0:** The installed app cleans up retired legacy model caches at startup (move any custom files out first). Upgrading from `v0.2.0` pauses ambiguous default permissions until reviewed.
- **Build locally (Apple Silicon):** `bash desktop/scripts/release.sh app`

<details>
<summary>First-run setup, permissions, privacy & recovery</summary>

- **Unsigned builds:** On macOS, open **System Settings → Privacy & Security → Open Anyway** (or run `xattr -dr com.apple.quarantine /Applications/Cadence.app`). On Windows SmartScreen, choose **More info → Run anyway**.
- **Permissions & delivery:** Allow Microphone access everywhere. On macOS, grant **Accessibility** so Cadence can dispatch text directly to the original editable field when app, window, field, and selection still match, listen for global `Esc` cancel, and bind bare-modifier push-to-talk. On unsupported or changed targets, Windows, and Linux, use **Copy** in Cadence.
- **Linux:** Needs X11 or Wayland libraries, ALSA, and `libxdo` (the `.deb` installs them). Wayland delivery uses AT-SPI focus verification with a verified `libei` fallback over XDG RemoteDesktop Portal (including automatic clipboard snapshot/restore + `Ctrl+V` routing for non-US keyboard layouts) or `wl-copy` + `wtype`/`ydotool`/`dotool`, or bind `cadence-desktop --toggle` / `SIGUSR1`. Default Linux hotkey is `Control+Alt+Space`.
- **Privacy by default (`v0.2.1`):** New profiles start with history, WAV saving, wake listening, voice commands, clipboard variables, and external controls **off**. Unsaved text stays on Home until dismissed, replaced, cleared, or quit. Saved audio requires text history, is capped at 5 minutes per dictation, and supports retry previews with original-text restoration for verified complete clips.
- **External integrations:** [CLI, signals and optional MCP](integrations/README.md) share same-account permissions, with microphone, insertion, history, and vocabulary access gated separately.
- **Verification & offline behavior:** Models verify against [pinned SHA-256 digests](models.toml) on download and run offline afterward (initial setup, repair, Apple speech assets, or wake-word setup may require network). Standalone 2-bit MLX weights ([`cohere-transcribe-2.0-nano-2bit`](https://huggingface.co/happypeepo/cohere-transcribe-2.0-nano-2bit), `191 MB`) are also published on Hugging Face for custom use (not bundled in the app).

</details>

## Highlights (v0.4.0)

- ✨ **New in v0.4.0:**
  - **Faster & broader local engines:** Nano Q3 MLX encoder speedups (projection fusion, folded BatchNorm, compiled activations, `async_eval` pipelining), GPU GGUF (`vulkan`/`cuda` features with truthful backend reporting) + opt-in pinned **Whisper `large-v3-turbo`** & **Parakeet V3** GGUF catalog entries with vocabulary hints, and **Apple Speech 54 locales** via `DictationTranscriber` fallback on macOS 26.
  - **Opt-in local/BYOK AI, context & natural commands:** Opt-in local (Ollama, `llama.cpp`, MLX) or HTTPS BYOK **LLM Modes** with prompt-injection boundaries, opt-in **automatic active-repo context** (editor/terminal `.git` term extraction with secret exclusions), **14-language + custom voice commands**, and opt-in **natural voice commands with a confirmation gate** so destructive actions (`Send`, `DeleteThat`) never auto-act.
  - **Notetaker diarization & flexible audio capture:** Pinned **WeSpeaker ONNX speaker diarization** wired into Notetaker & Tools, Notetaker **device-only** and **per-browser/app** audio capture, Bluetooth tap fallback, dictation-tuned endpointing, cross-engine **Whisper Mode**, and VAD speech-aligned `.srt`/`.vtt` cues.
  - **OS privacy, Wayland `libei` & power polish:** **Universal password-field privacy guard** (`AXSecureTextField` / AT-SPI `PasswordText` / UIA `IsPassword`) across all apps, **Linux Wayland verified `libei` delivery** with non-US keyboard layout routing (AZERTY/QWERTZ/Dvorak) + headless GNOME Wayland E2E harness, **battery-aware throttling**, **One Euro stroke smoothing** in Draw, cross-OS per-app writing styles & selection rewrites, macOS Electron/Chromium text-box discovery, and `--diagnose` CLI.
- 🖋️ **Cadence Draw (opt-in):** Circle anything on your screen while speaking (`⌃⌥D`) to attach crisp, One Euro-smoothed, contrast-halo annotated crops directly beside your dictation — ready to drag out from the macOS dock or paste into any app, 100% locally.
- 📝 **Local Notetaker with Auto-Screenshots & Diarization (opt-in):** Record continuous timestamped notes in the **Notes** tab with a battery-aware, zero-ML perceptual change detector (`64×36` tile MAD + 64-bit `dHash`, `< 0.1%` CPU at 0.5 Hz) that captures slide and screen-share changes inline beneath your transcript, with dual/device-only/per-app system audio, WeSpeaker ONNX acoustic speaker diarization, click-to-zoom lightbox, atomic Markdown + asset export, macOS 26 local summaries, and gated `--notes` / MCP access.
- ⚡ **Zero-downtime engine hot-swap & idle sleep:** `EngineManager` supervises Apple SpeechAnalyzer (54 locales), 3-bit MLX GPU (`219 MB`), and GGUF CPU/GPU hosts (`Nano Q3/Q4`, `Whisper large-v3-turbo`, `Parakeet V3`) with SHA-256 verification, bounded idle caches, and battery-aware **idle auto-sleep** (drops host RAM/GPU to **0 MB** and wakes in **~690 ms** while you speak).
- 🎤 **Hands-free & voice commands:** `"hey cadence"` wake word + 60s custom enrollment, Silero VAD + dictation-tuned endpointing, cross-engine Whisper Mode, 14-language + custom triggers, and opt-in natural intent confirmation gate.
- 📖 **Custom dictionary, bias hints & snippets:** `< 1 ms` word-boundary replacements in `dictionary.toml`, Nano MLX BPE prefix-trie & GGUF vocabulary hints, opt-in automatic active-repo context, opt-in spoken dev syntax, explicit History Learn Correction, and template snippets (`{{date}}`, `{{iso_date}}`, `{{time}}`, `{{clipboard}}` when enabled).
- 🕒 **Local history, retry & timed WAV pruning:** Searchable `history.jsonl` with audio replay, re-transcribe preview with original restoration, 5-minute clip cap, and configurable WAV retention (`off`, `1 week`, `1 month`, `3 months`, `6 months`).
- 🎧 **Input & audio polish:** Verified field dispatch without clobbering the clipboard (macOS Accessibility + Electron/Chromium discovery, Linux Wayland `libei`/AT-SPI, Windows UIA), universal password-field guard, media ducking/auto-pause, synthesized sound cues, launch at login, and macOS notch stop button / cross-platform floating pill UI.
- 🔌 **CLI, signals & optional MCP:** `--toggle`, `--start`, `--stop`, `--cancel`, `--status`, `--last`, `--history`, `--dictate`, `--transcribe`, `--notes`, `--check-update`, `--diagnose`, `SIGUSR1`/`SIGUSR2`, plus standalone [`cadence-mcp`](crates/cadence-mcp/Cargo.toml) & plugins in [`integrations/README.md`](integrations/README.md).

## Benchmarks

**1.11%–8.62%** Public En WER (LS to Earnings 22) · **6.57%** FLEURS 14-lang (MLX Q3) / **6.48%** (GGUF Q3) · **92–156 ms** MLX GPU (`101–127×` real-time) · **0–228 MB** Download

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/charts/public-bench-dark.svg" />
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/charts/public-bench-light.svg" />
  <img alt="Open-Source Benchmarks: Cadence vs. Wispr Flow vs. Superwhisper" src="docs/assets/charts/public-bench-light.svg" />
</picture>

> **Where Cadence wins:** Beats **Wispr Flow (raw)** on all three ESB open sets (`2.90%` vs `3.5%` LS-Other, `7.76%` vs `10.6%` AMI, `8.49%` vs `8.6%` Earnings 22), crushes Superwhisper's free local Whisper Small (`7.3%–18.2%`), and stays near Superwhisper's 1.3 GB local Cohere & cloud S1-Voice on AMI Meetings (`7.76%` vs `7.4%`/`7.5%`) — at **101–127×** real-time in **219 MB**, completely offline and free.
>
> **Where paid cloud wins:** Wispr Canto-2 leads read English FLEURS (`2.1%` vs `6.32%`) and adds cloud LLM auto-cleanup; Superwhisper Pro adds local/cloud LLM Super Modes.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/charts/accuracy-noise-dark.svg" />
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/charts/accuracy-noise-light.svg" />
  <img alt="Multilingual Accuracy and Noise Robustness" src="docs/assets/charts/accuracy-noise-light.svg" />
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/charts/speed-footprint-dark.svg" />
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/charts/speed-footprint-light.svg" />
  <img alt="Speed, Latency, and Memory Footprint" src="docs/assets/charts/speed-footprint-light.svg" />
</picture>

### Q3 GGUF 700-clip benchmark (Windows & Linux portable)

Removing the weights used for timestamps reduced the GGUF model from `282.05 MB` to **`228.25 MB`** (`19.1%` smaller). **Both versions produced identical text on all 700 clips** (50 FLEURS clips × 14 languages, M4 CPU, verbatim mode with explicit language, CER for CJK and WER for the other 11 languages), averaging **`6.4805%`** error. [See the per-language results](docs/q3-700.csv).

*Measured on an M4 MacBook Air (24 GB). Public ESB/FLEURS/Common Voice splits evaluated via [`bench/public_bench.py`](bench/public_bench.py) (`n=100` clips/split, stride=3 on sorted ESB splits, 1.5–25 s, Whisper normalizer; [`results/public_bench.json`](results/public_bench.json)). `nano-q3` idle (`277 MB`) & peak (`297 MB`) RSS measured across 700 FLEURS holdout clips (14 langs × 50); `nano-q3-gguf` CPU latency (`721 ms` p50) measured on 50 FLEURS En clips on M4 CPU (`Cadence.app` `51.1 MiB`, `cadence-desktop` `23.3 MB`). Wispr Flow & Superwhisper numbers are their published full-split results; see the [measurement guide](CONTRIBUTING.md#measurements) for what each run establishes.*

<details>
<summary>14-language breakdown, wake word, endpointing & bundle sizes</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/charts/fleurs-langs-dark.svg" />
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/charts/fleurs-langs-light.svg" />
  <img alt="14-Language FLEURS Error Rate" src="docs/assets/charts/fleurs-langs-light.svg" />
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/charts/subsystems-dark.svg" />
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/charts/subsystems-light.svg" />
  <img alt="Pipeline Subsystems and Bundle Scorecard" src="docs/assets/charts/subsystems-light.svg" />
</picture>

- **Full tables & methodology:** [`docs/quant_report.md`](docs/quant_report.md) · [`results/quant_holdout.json`](results/quant_holdout.json) · [`results/quant_experiments.jsonl`](results/quant_experiments.jsonl) · [`docs/q3-700.csv`](docs/q3-700.csv) · [`results/public_bench.json`](results/public_bench.json) · [`docs/v0.2.1.md`](docs/v0.2.1.md) · [`results/apple_host_report.md`](results/apple_host_report.md) · [`CONTRIBUTING.md#measurements`](CONTRIBUTING.md#measurements)

</details>

## Cadence vs. Wispr Flow vs. Superwhisper

| | Cadence | Wispr Flow | Superwhisper |
|---|---|---|---|
| **Where it runs** | **100% local** (macOS, Win, Linux) | Cloud only (Mac, Win, iOS, Android) | Hybrid: local + cloud (Mac, Win, iOS, Android, Linux) |
| **Works offline** | **Yes** (all features) | No | Yes (local Whisper / Parakeet / Cohere) |
| **Price** | **Free, unlimited** | Weekly word cap; Pro **$15/mo** ($12/mo yr) | Free raw Whisper; Pro **$8.49/mo** / $84.99/yr / $250 life |
| **Local footprint** | **0 MB** (macOS 26) or **219–228 MB** (14 langs) | N/A (cloud) | 75–500 MB (Free); 494 MB–3.0 GB (Pro) |
| **ESB Open Bench** | **2.90%** LS-Other · **7.76%** AMI · **8.49%** Earn22 | 3.5% LS-Other · 10.6% AMI · 8.6% Earn22 *(raw)* | 2.2% LS-Other · 7.5% AMI · 8.3% Earn22 *(S1 cloud)* |
| **Speed (RTFx)** | **101–127×** (local MLX GPU) | 5.1× (raw app, 1.28 s wait) | 26× (S1 cloud) · 24× (Cohere) · 118× (Parakeet) |
| **Hands-free & AI** | **"hey cadence"** + commands + local dict/snippets | Hands-free + "Hey Flow" + cloud LLM rewrite | AI Super Modes + Meetings + local/cloud LLMs (Pro) |
| **Screen Draw & Notes** | **Local Draw (`⌃⌥D`) + Notetaker w/ auto-screenshots** | Notetaker w/ auto-screenshots (cloud) | Draw (screen circle) + Meetings |
| **CLI / MCP & License** | **CLI (`--notes`), signals, `cadence-mcp` · PolyForm NC** | No · Closed | CLI · Closed |

<details>
<summary>Comparison methodology, Handy note & sources</summary>

- **Wispr Flow:** Publishes proprietary 10 h / 3 h internal sets (2.73% En, 6.3% 14-lang mix), a 7-lang Open ASR Leaderboard run (3.71%), and public English subsets on FLEURS (2.1%), LibriSpeech (1.0%), and Common Voice (6.8%). Superwhisper's independent harness evaluates Wispr Flow (raw, cleanup off) at 8.7% macro WER / 5.1× speed across 8 datasets.
- **Superwhisper:** Ships free local Whisper Tiny/Small and Pro local Parakeet/Cohere (1.3 GB, 8.4% ESB avg, 24×) plus cloud S1-Voice (6.6% avg, 26×).
- **Handy comparison:** [Handy](https://github.com/cjpais/Handy) (MIT open source) also runs locally; on the same 700 FLEURS clips via `mlx-audio`, its open Whisper large-v3-turbo scored `7.67%` and Parakeet V3 scored `10.18%` (9 langs) vs Cadence `nano-q3`'s `6.57%` (`6.70%` on Parakeet's 9). Handy can also download Cohere Transcribe (~1.8 GB), which closes the accuracy gap.
- **Sources (checked 2026-12-13):** [Wispr Canto-2](https://wisprflow.ai/canto-2) · [Wispr pricing](https://wisprflow.ai/pricing) · [Wispr data controls](https://wisprflow.ai/data-controls) · [Superwhisper benchmarks](https://superwhisper.com/benchmarks) · [Superwhisper models](https://superwhisper.com/models) · [Handy models](https://handy.computer/docs/models)

</details>

## How It Works

```mermaid
flowchart LR
    in["1. Input<br/>Hotkey / ModKey / Wake Word"] --> vad["2. Audio Gate<br/>Silero VAD + Smart Turn v3"]
    vad --> seg["3. Segmenter<br/>500 ms pauses / 6 s chunks"]
    seg --> host["4. Engine Host<br/>Apple / MLX / GGUF CPU"]
    host --> post["5. Post-Process<br/>Commands + Dict & Snippets"]
    post --> out["6. Output<br/>Safe Paste / History / MCP"]
```

- **Two-process isolation:** The Rust [cpui](https://github.com/DEEIX-AI/cpui) desktop app owns capture, VAD, wake word, pause segmentation, dictionary, history, and non-destructive paste; `EngineManager` supervises the speech host over a Unix socket / loopback TCP with health checks and zero-downtime hot-swap.
- **Pluggable hosts ([`models.toml`](models.toml)):** `cadence-nano` (3-bit MLX GPU, Apple Silicon), `cadence-apple-host` (Swift, macOS 26 SpeechAnalyzer), and `cadence-gguf` (`Q3_K_M` CPU, Windows/Linux).
- **Q3 parity:** 228 MB text-only GGUF Q3 matches the full 282 MB GGUF Q3 on 700/700 FLEURS clips (`6.48%` vs `6.57%` MLX Q3 across 14 languages).

<details>
<summary>Tech stack & repository layout</summary>

- **Desktop & Audio:** Rust, `cpui` (CPU-drawn, no WebView), `cpal`, `rubato`, `global-hotkey`, `tray-icon`
- **Screen & Notes (zero new ML models):** CoreGraphics local capture (`0600` PNGs), anti-aliased stroke compositing (`draw.rs`), deterministic `64×36` spatial tile + `dHash` change detector (`visual_diff.rs`), and timeline-aligned Markdown store (`notetaker.rs`)
- **Voice Pipeline (ONNX):** Statically linked `ort` — Silero VAD v6.3, Smart Turn v3.2, openWakeWord + `hey_cadence.onnx`
- **OS & IPC:** `NSPasteboardItem` / Win32 / Wayland (`wl-copy` + `wtype`/`ydotool`/`dotool`), CoreAudio / WASAPI / PipeWire ducking, `cadence-notch`, `0600` socket JSON-RPC & optional standalone `cadence-mcp`

```text
desktop/              Cross-platform Rust app (audio, VAD, wake word, Draw, Notetaker, UI, paste, IPC)
crates/cadence-nano/  Rust MLX engine host (Apple Silicon GPU, BPE bias hints)
crates/cadence-gguf/  Rust GGUF engine host (Windows / Linux CPU)
crates/cadence-mcp/   Optional standalone stdio MCP server & IDE plugin installer
crates/cadence-notch/ macOS notch recording indicator
apple/                Swift SpeechAnalyzer host (macOS 26)
web/                  Next.js product site (heycadence.xyz) & WebGPU Q3 playground
packaging/            Homebrew, Winget, Scoop, AUR, and Flatpak manifests
integrations/         Claude Code, Antigravity, Cursor, Codex CLI, Raycast bundles
tools/                Portable Q3 GGUF packaging (tools/gguf-q3/) & Linux container test
bench/ & results/     Public ESB/FLEURS runner, quantization evals, chart generator
models.toml           Engine manifest (pinned Hub revisions + SHA-256)
CHANGELOG.md          Full release history through v0.4.0
docs/                 Roadmap, quantization report, Q3 700-clip CSV, v0.2.1 report, archive/
```

Full decisions and roadmap: [`docs/future-scope.md`](docs/future-scope.md) · [`CHANGELOG.md`](CHANGELOG.md) · [`docs/archive/plan.md`](docs/archive/plan.md) · [`docs/archive/v0.2-plan.md`](docs/archive/v0.2-plan.md)

</details>

## License

Cadence uses [PolyForm Noncommercial 1.0.0](LICENSE). The same license covers Cadence’s original contributions to the Q3 models and their documentation on Hugging Face. Commercial use of those contributions requires separate permission.

| Q3 model on Hugging Face | Platform | License details |
| --- | --- | --- |
| [MLX · 219 MB](https://huggingface.co/happypeepo/cohere-transcribe-2.0-nano-3bit) | Apple Silicon | [MLX license and notices](https://huggingface.co/happypeepo/cohere-transcribe-2.0-nano-3bit#license) |
| [GGUF · 228 MB](https://huggingface.co/happypeepo/cohere-transcribe-2.0-nano-3bit-gguf) | Windows and Linux x64 | [GGUF license and notices](https://huggingface.co/happypeepo/cohere-transcribe-2.0-nano-3bit-gguf#license) |

The [CohereLabs base model](https://huggingface.co/CohereLabs/cohere-transcribe-2.0-nano) and its upstream components retain their [Apache 2.0 license](https://huggingface.co/happypeepo/cohere-transcribe-2.0-nano-3bit-gguf/blob/main/LICENSE-APACHE). Earlier releases retain the rights granted with those copies. Other models and runtimes have their own terms.

See [model configuration](models.toml), [contributing](CONTRIBUTING.md) and [security reporting](SECURITY.md).
