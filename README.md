<div align="center">

<img src="desktop/icons/icon.png" width="72" alt="Cadence" />

# Cadence

Private, local voice dictation for macOS, Windows & Linux — hold a hotkey or say **"hey cadence"**, speak, and text types straight into any app. Nothing leaves your computer.

![v0.2.0](https://img.shields.io/badge/release-v0.2.0-0969da)
![Platforms](https://img.shields.io/badge/platforms-macOS%20%7C%20Win%20%7C%20Linux-2da44e)
![Languages](https://img.shields.io/badge/languages-14-6e7781)
![Offline](https://img.shields.io/badge/privacy-100%25%20offline-8250df)
![License](https://img.shields.io/badge/license-PolyForm%20NC%201.0-bf8700)

[Download](#download--quick-start) · [Highlights](#highlights-v020) · [Benchmarks](#benchmarks) · [Compare](#cadence-vs-wispr-flow-vs-superwhisper) · [How it works](#how-it-works)

</div>

> [!NOTE]
> **Status (`v0.2.0`):** macOS (Apple Silicon) is feature-complete and verified end-to-end. Windows x64 and Linux x64 builds are compiled in CI and **not yet tested on real hardware**; dictation and wake-word evaluations use synthetic voices until real-speaker recordings are collected.

## Download & Quick Start

<p>
  <a href="https://github.com/happypeepo/Cadence/releases/download/v0.2.0/Cadence_0.2.0_aarch64.dmg"><img src="https://img.shields.io/badge/macOS_Apple_Silicon-.dmg-0969da?style=for-the-badge&logo=apple&logoColor=white" alt="Download macOS Apple Silicon .dmg" /></a>
  <a href="https://github.com/happypeepo/Cadence/releases/download/v0.2.0/cadence-desktop_0.2.0_x64-setup.exe"><img src="https://img.shields.io/badge/Windows_x64--setup.exe-0078D6?style=for-the-badge&logo=windows&logoColor=white" alt="Download Windows x64 installer" /></a>
  <a href="https://github.com/happypeepo/Cadence/releases/download/v0.2.0/cadence-desktop_0.2.0_amd64.deb"><img src="https://img.shields.io/badge/Linux_Debian%2FUbuntu-.deb-E95420?style=for-the-badge&logo=ubuntu&logoColor=white" alt="Download Linux .deb" /></a>
  <a href="https://github.com/happypeepo/Cadence/releases/download/v0.2.0/Cadence_0.2.0_x86_64-linux.tar.gz"><img src="https://img.shields.io/badge/Linux_Other-.tar.gz-555555?style=for-the-badge&logo=linux&logoColor=white" alt="Download Linux .tar.gz" /></a>
  &nbsp;<a href="https://github.com/happypeepo/Cadence/releases/tag/v0.2.0">All v0.2.0 release assets →</a>
</p>

- **macOS 26 (Apple Silicon, default):** Apple SpeechAnalyzer (`apple-speech`) — **0 MB** download, **~100 MB** RAM, 9 languages.
- **macOS (Apple Silicon, optional / pre-26 default):** [Cohere Transcribe Nano 3-bit MLX GPU](https://huggingface.co/happypeepo/cohere-transcribe-2.0-nano-3bit) (`nano-q3`) — **219 MB** once, **~280 MB** RAM (`297 MB` peak), all 14 languages.
- **Windows & Linux (x64):** Cohere Transcribe Nano `Q4_K_M` GGUF CPU via `transcribe.cpp` (`nano-q4-gguf`) — **335 MB** download (319 MB on disk), **~422 MB** peak RAM, all 14 languages.

**Get started:**
- **Talk:** Hold **Alt+Space** (or switch to a bare modifier like **Right ⌥**, **Fn**, or **Caps Lock** in Settings), or enable **"hey cadence"** wake word. Press `Esc` anytime to cancel.
- **Switch engine (Mac):** Pick Apple SpeechAnalyzer (zero download, lower RAM) or Nano MLX (14 languages, higher accuracy) under *Settings → Engine*.
- **Build locally (Apple Silicon):** `bash desktop/scripts/release.sh app`

<details>
<summary>First-run setup, permissions & verification status</summary>

- **Unsigned builds:** On macOS, open **System Settings → Privacy & Security → Open Anyway** (or run `xattr -dr com.apple.quarantine /Applications/Cadence.app`). On Windows SmartScreen, choose **More info → Run anyway**.
- **Permissions:** Allow Microphone access everywhere. On macOS, grant **Accessibility** so Cadence can paste, listen for global `Esc` cancel, and bind bare-modifier push-to-talk.
- **Linux:** Needs X11 or Wayland libraries, ALSA, and `libxdo` (the `.deb` installs them). Wayland paste uses `wl-copy` with `wtype` / `ydotool` / `dotool`, or bind `cadence-desktop --toggle` / `SIGUSR1`.
- **Verification status:** `nano-q3` MLX is verified end-to-end (ESB + 14-language FLEURS holdouts, release runtime host); `apple-speech` is verified over its socket on macOS 26.6; Windows & Linux GGUF builds are CI-built only (not yet run on real Windows/Linux hardware). Intel Macs and Windows/Linux GPU backends (Vulkan, CUDA) are not built. Models verify SHA-256 on download and run offline afterward. Standalone 2-bit MLX weights ([`cohere-transcribe-2.0-nano-2bit`](https://huggingface.co/happypeepo/cohere-transcribe-2.0-nano-2bit), `191 MB`) are also published on Hugging Face for custom use (not bundled in the app).

</details>

## Highlights (v0.2.0)

- ⚡ **Zero-downtime engine hot-swap & idle sleep:** `EngineManager` supervises Apple SpeechAnalyzer, 3-bit MLX GPU (`219 MB`), and 4-bit GGUF CPU hosts with SHA-256 verification, bounded MLX/GGUF idle caches, and configurable **idle auto-sleep** (default 5 min: drops host RAM/GPU to **0 MB** and wakes in **~690 ms** while you speak).
- 🎤 **Hands-free & voice commands:** `"hey cadence"` wake word, Silero VAD + Smart Turn v3 endpointing, pause-based segmentation, and local English voice commands.
- 📖 **Custom dictionary & snippets:** `< 1 ms` word-boundary replacements in `dictionary.toml`, template snippets (`{{date}}`, `{{iso_date}}`, `{{time}}`, `{{clipboard}}`), and an in-memory workspace vocabulary overlay.
- 🕒 **Local history & timed WAV pruning:** Searchable `history.jsonl` with audio replay, re-transcribe, and configurable WAV retention (`off`, `1 week`, `1 month`, `3 months`, `6 months`).
- 🎧 **Input & audio polish:** Non-destructive clipboard restore, media ducking/auto-pause, synthesized sound cues, launch at login, and macOS notch stop button / cross-platform floating pill UI.
- 🔌 **CLI, signals & optional MCP:** `--toggle`, `--start`, `--stop`, `--cancel`, `--status`, `--last`, `--history`, `--dictate`, `SIGUSR1`/`SIGUSR2`, plus standalone [`cadence-mcp`](crates/cadence-mcp/Cargo.toml) (`mcp-v0.2.0` / `cargo install --path crates/cadence-mcp`) & plugins in [`integrations/README.md`](integrations/README.md).

## Benchmarks

**1.11%–8.62%** Public En WER (LS to Earnings 22) · **6.57%** FLEURS 14-lang · **92–156 ms** MLX GPU (`101–127×` real-time) · **0–219 MB** Download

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

*Measured on an M4 MacBook Air (24 GB). Public ESB/FLEURS/Common Voice splits evaluated via [`bench/public_bench.py`](bench/public_bench.py) (`n=100` clips/split, stride=3 on sorted ESB splits, 1.5–25 s, Whisper normalizer; [`results/public_bench.json`](results/public_bench.json)). `nano-q3` idle (`277 MB`) & peak (`297 MB`) RSS measured across 700 FLEURS holdout clips (14 langs × 50); `nano-q4-gguf` CPU latency (`400 ms` p50) & RSS (`422 MB`) measured on 10 FLEURS En clips (`Cadence.app` `51.1 MiB`, `cadence-desktop` `23.3 MB`). Wispr Flow & Superwhisper numbers are their published full-split results; dictation & wake-word runs use synthetic TTS (real speakers and Windows/Linux hardware not measured yet).*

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

- **Full tables & methodology:** [`results/public_bench.json`](results/public_bench.json) · [`results/step2_report.md`](results/step2_report.md) · [`results/apple_host_report.md`](results/apple_host_report.md) · [`docs/step1_analysis.md`](docs/step1_analysis.md)

</details>

## Cadence vs. Wispr Flow vs. Superwhisper

| | Cadence | Wispr Flow | Superwhisper |
|---|---|---|---|
| **Where it runs** | **100% local** (macOS, Win, Linux) | Cloud only (Mac, Win, iOS, Android) | Hybrid: local + cloud (Mac, Win, iOS, Android, Linux) |
| **Works offline** | **Yes** (all features) | No | Yes (local Whisper / Parakeet / Cohere) |
| **Price** | **Free, unlimited** | Weekly word cap; Pro **$15/mo** ($12/mo yr) | Free raw Whisper; Pro **$8.49/mo** / $84.99/yr / $250 life |
| **Local footprint** | **0 MB** (macOS 26) or **219–335 MB** (14 langs) | N/A (cloud) | 75–500 MB (Free); 494 MB–3.0 GB (Pro) |
| **ESB Open Bench** | **2.90%** LS-Other · **7.76%** AMI · **8.49%** Earn22 | 3.5% LS-Other · 10.6% AMI · 8.6% Earn22 *(raw)* | 2.2% LS-Other · 7.5% AMI · 8.3% Earn22 *(S1 cloud)* |
| **Speed (RTFx)** | **101–127×** (local MLX GPU) | 5.1× (raw app, 1.28 s wait) | 26× (S1 cloud) · 24× (Cohere) · 118× (Parakeet) |
| **Hands-free & AI** | **"hey cadence"** + commands + local dict/snippets | Hands-free + "Hey Flow" + cloud LLM rewrite | AI Super Modes + Meetings + local/cloud LLMs (Pro) |
| **CLI / MCP & License** | **CLI, signals, `cadence-mcp` · PolyForm NC** | No · Closed | CLI · Closed |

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
- **Pluggable hosts ([`models.toml`](models.toml)):** `cadence-nano` (MLX GPU, Apple Silicon), `cadence-apple-host` (Swift, macOS 26 SpeechAnalyzer), and `cadence-gguf` (`Q4_K_M` CPU, Windows/Linux).
- **Reference parity:** Rust MLX matches the Python `mlx-audio` reference on 96.4% of 140 test clips (6.37% vs 6.29% error, measured on Q4).

<details>
<summary>Tech stack & repository layout</summary>

- **Desktop & Audio:** Rust, `cpui` (CPU-drawn, no WebView), `cpal`, `rubato`, `global-hotkey`, `tray-icon`
- **Voice Pipeline (ONNX):** Statically linked `ort` — Silero VAD v6.3, Smart Turn v3.2, openWakeWord + `hey_cadence.onnx`
- **OS & IPC:** `NSPasteboardItem` / Win32 / Wayland (`wl-copy` + `wtype`/`ydotool`/`dotool`), CoreAudio / WASAPI / PipeWire ducking, `cadence-notch`, `0600` socket JSON-RPC & optional standalone `cadence-mcp`

```text
desktop/              Cross-platform Rust app (audio, VAD, wake word, UI, paste, IPC)
crates/cadence-nano/  Rust MLX engine host (Apple Silicon GPU)
crates/cadence-gguf/  Rust GGUF Q4_K_M engine host (Windows / Linux CPU)
crates/cadence-mcp/   Optional standalone stdio MCP server & IDE plugin installer
crates/cadence-notch/ macOS notch recording indicator
apple/                Swift SpeechAnalyzer host (macOS 26)
integrations/         Claude Code, Antigravity, Cursor, Codex CLI, Raycast bundles
bench/ & results/     Step 1/2 benchmarks, public ESB/FLEURS runner, chart generator
models.toml           Engine manifest (pinned Hub revisions + SHA-256)
docs/                 Architecture, v0.2.0 plan, step 1 analysis, SVG chart assets
```

Full decisions and architecture: [`docs/plan.md`](docs/plan.md) · [`docs/v0.2-plan.md`](docs/v0.2-plan.md)

</details>

## License

PolyForm Noncommercial 1.0.0 — see [`LICENSE`](LICENSE). Model weights retain their respective licenses (listed in [`models.toml`](models.toml) and [`docs/plan.md`](docs/plan.md)).
