# Cadence Feature List & Future Scope Roadmap

**Prepared:** 2026-12-11 (against `v0.1.0` / `main` `1a34274`, **PolyForm Noncommercial 1.0.0**).

Cadence already covers the hardest low-level foundations better than most open-source dictation tools: native Rust/Swift desktop engines (`Cohere Transcribe Nano 4-bit` on MLX GPU + CPU GGUF + `Apple SpeechAnalyzer`), reproducible benchmarks (`6.41%` WER/CER across 14 languages, `114 ms` p50 MLX), process isolation (`EngineManager` hot-swap + crash recovery), pause segmentation (`6 s / 500 ms` with `25–50 ms` engine wait on long utterances), local `"hey cadence"` wake-word standby + Silero VAD/Smart Turn endpointing, and deterministic English voice commands.

This document compares Cadence with **Superwhisper**, **Wispr Flow**, **Handy** (`cjpais`), **VoiceInk**, **Aqua Voice**, and **MacWhisper**, and lays out the prioritized feature backlog to turn Cadence into a complete daily driver.

---

## 1. Competitive Landscape Matrix

| Feature Area | Superwhisper | Wispr Flow | Handy (`cjpais`) | VoiceInk / Aqua / MacWhisper | Cadence Today (`v0.1.0` / `1a34274`) |
|---|---|---|---|---|---|
| **Pricing & license** | Closed; Free + Pro (\$8.49/mo, \$249.99 life) | Closed; Free weekly cap + Pro (\$12–\$15/mo) | Open (MIT), Free | VoiceInk ~\$25; Aqua ~\$10/mo; MacWhisper freemium | **PolyForm Noncommercial 1.0.0**, Free (source open) |
| **Offline / privacy** | Hybrid (local Whisper/Parakeet + optional cloud ASR/LLM) | Cloud-only (audio sent to servers; zero-retention agreements) | **100% local** (opt-in Ollama/BYOK LLM text cleanup) | VoiceInk & MacWhisper local; Aqua cloud-only | **100% local & offline** |
| **Speech models** | Whisper (Tiny→Turbo), Parakeet V2/V3, Cohere, Cloud (Deepgram, Scribe, Ultra) | Proprietary cloud (`Canto-2`, `2.1%` FLEURS en, `6.3%` own 14-lang mix) | Parakeet v3, Whisper (Vulkan/Metal GGUF), Moonshine, Cohere | Whisper/Parakeet (local); Avalon (Aqua cloud) | **Apple SpeechAnalyzer** (macOS 26) + **Nano 4-bit** (`350 MB` MLX GPU / `319 MB` GGUF CPU) |
| **Custom vocabulary & snippets** | Vocabulary list + text replacements | Dictionary + **auto-learn from edits** + Voice Snippets | Custom dictionary | Custom vocabulary & rules | Not built |
| **AI cleanup & Modes** | Built-in + Custom Modes (Mail, Code, Notes, Super Mode) via local or cloud LLM | Zero-setup filler removal, grammar, punctuation & tone polish | Opt-in Ollama / Apple Intelligence / BYOK LLM hook | Aqua smart formatting; VoiceInk optional LLM | Rule-based output only |
| **Context awareness** | Active app, selected text, clipboard | Active app + **IDE file tagging** (Cursor / Windsurf) + dev syntax | None | Aqua reads active screen/window context | None |
| **Voice commands / editing** | LLM prompt Modes | **Command Mode** (highlight text → speak edit instruction) | None | Limited | **Local deterministic English grammar** (9 commands) |
| **Hands-free / wake word** | Hotkey-driven | Hands-free + `"Hey Flow"` | Hotkey + Silero VAD silence trim | Hotkey-driven | **Local `"hey cadence"` ONNX + Silero VAD + Smart Turn v3** |
| **History & playback** | Full transcript history, audio replay, re-run with another Mode | Transcript history + cross-device sync | Local transcript history | History + SRT/VTT/MD export (MacWhisper) | Single last utterance in UI only |
| **Meetings & file transcription** | Drag-drop media files + macOS Meetings (speaker separation + summary) | Not a focus | None | MacWhisper powerhouse for files, podcasts & meetings | Planned in [docs/plan.md](plan.md#L314-L324) (unstarted) |
| **Linux / CLI / audio UX** | Native Linux Wayland build, media audio ducking | Polished desktop + mobile | **CLI flags + `SIGUSR1`/`SIGUSR2`** (Wayland/Raycast) | Good Thunderbolt/audio-interface support (VoiceInk) | CI Linux build (Wayland untested); no CLI or audio ducking |

---

## 2. Prioritized Future Scope for Cadence

### Tier 1 — High-Impact Daily UX Wins (Zero LLM Needed, Fast Payoff)

1. **Custom Dictionary & Voice Snippets (Text Expansion)** *(Superwhisper, Wispr Flow, Handy)*
   - Local TOML/JSON vocabulary & replacement rules (`spoke -> written`) for proper nouns, project names, acronyms, and URLs, plus voice-triggered snippet expansion (e.g., `"insert pr checklist"` → full Markdown block).
   - Works deterministically post-ASR with <1 ms latency and optional bias hints for future engines.

2. **Local Dictation History, Audio Replay & Re-Transcribe** *(Superwhisper, Handy)*
   - Store recent transcripts (and optional ring-buffered WAV clips with configurable retention limit/TTL) in a searchable drawer inside `cpui` so failed pastes or dismissed toasts never lose speech, and allow re-running a saved clip on another engine or Mode.

3. **Media Audio Ducking / Auto-Pause While Recording** *(Superwhisper)*
   - Configurable playback control while mic capture is active: *Keep playing / Duck system volume / Pause Now Playing* (macOS `MediaRemote` / CoreAudio, Windows Audio Session API, Linux `playerctl` / MPRIS), then restore on stop. Prevents music/video bleed into the mic.

4. **CLI & Unix Signal Control (`--toggle`, `--cancel`, `SIGUSR1`/`SIGUSR2`)** *(Handy)*
   - Essential for Linux Wayland compositors (Hyprland, Sway, GNOME/KDE custom shortcuts where global hotkeys fail) and power-user automation (Karabiner-Elements, Raycast, Stream Deck, Hammerspoon).

5. **Non-Destructive Clipboard & Reliable Cross-OS Insertion** *(Market parity + fixes `insert.rs` limit)*
   - Snapshot & restore **all** `NSPasteboardItem` types (images, files, rich text) using `changeCount` on macOS instead of `clipboard.clear()`.
   - Add persistent clipboard handling on X11 and native Wayland insertion (`wtype` / `ydotool` / portal fallback) + explicit modifier-release handling on Windows/Linux so held `Alt` keys never corrupt `Ctrl+V`.

6. **Core Input Polish**
   - **`Esc` to cancel** active recording cleanly (discard audio without transcribing or pasting).
   - **Optional subtle sound cues** (chime on wake trigger, dictation start/stop, command execution).
   - **Launch at login** toggle in Settings (macOS `SMAppService` / LaunchAgent, Windows Registry Run key, Linux `.desktop` autostart).
   - **Modifier-only PTT keys** (Right Option / Fn / Caps Lock tap-or-hold, heavily requested on macOS).

---

### Tier 2 — Closing the AI & Developer-Workflow Gap (100% Local or BYOK)

7. **Opt-In Post-Processing Pipeline ("Modes")** *(Superwhisper, Wispr Flow, Handy)*
   - Keep raw offline ASR as the ultra-fast default, with an optional second stage supporting **local LLMs** (Ollama, `llama.cpp`, local MLX 1B–4B model, Apple Foundation Models on macOS) or **OpenAI-compatible BYOK** endpoints.
   - Ship curated built-in Modes (*Raw*, *Clean Prose* — removes filler words `"um"`/`"uh"` and false starts, *Email*, *Chat/Slack*, *Code Prompt*) plus user-editable system prompts.

8. **Active-App Auto-Mode Switching** *(Superwhisper, Wispr Flow)*
   - Inspect the local frontmost application bundle ID / window title on dictation start to auto-select the active Mode and language (e.g., *Code Prompt* in Cursor/VS Code/Zed/Ghostty, *Email* in Mail/Superhuman, *Casual* in Slack/Discord).

9. **Selection-Aware Command Mode ("Voice-Edit Selected Text")** *(Wispr Flow, Superwhisper)*
   - Dedicated shortcut (or `"hey cadence"` command): capture current selection → send selection + spoken instruction (*"make this shorter"*, *"convert to bullet list"*, *"fix grammar"*, *"translate to Spanish"*) to the configured local/BYOK LLM → paste replacement cleanly.

10. **Local Developer & Coding Context Pack** *(Wispr Flow's dev moat, built strictly locally)*
    - Spoken casing & syntax helpers (`camelCase`, `snake_case`, `PascalCase`, CLI flags `--like-this`, symbols).
    - **Local Workspace File & Symbol Tagging:** When focused in an editor or terminal, scan filenames/symbols in the active repo locally (zero cloud upload) to auto-correct spoken file references (e.g., *"engine dot R S"* → `desktop/src/engine.rs`) for AI coding agent prompts.

11. **One-Click "Learn Correction" / Auto-Dictionary** *(Wispr Flow)*
    - Let users edit a misspelled word in history (or inspect brief post-paste edits) to automatically promote `misheard → corrected` into the custom dictionary.

---

### Tier 3 — Engine Breadth, Audio Intelligence & Long-Form Workflows

12. **Expanded Model Catalog (`models.toml`) + GPU GGUF on Windows & Linux** *(Handy, Superwhisper)*
    - Add **Whisper `large-v3-turbo`** (for users needing 100+ languages or direct speech translation) and **Parakeet V3**.
    - Enable **Vulkan** and **CUDA** backends in `crates/cadence-gguf` so Windows/Linux users aren't stuck on ~350 ms+ CPU latency.

13. **Dictation-Tuned Endpointing + Whisper Mode**
    - Fix Smart Turn v3's `88.6%` cutoff rate on artificial mid-sentence dictation pauses (dictation-specific pause grace / prosody+text check, or fine-tune on real dictation pauses).
    - Add **Whisper Mode** (low-SNR gain normalization + adjusted Silero VAD thresholds) for quiet speaking in shared spaces.

14. **Drag-and-Drop Audio & Video File Transcription** *(Superwhisper, MacWhisper)*
    - Reuse `EngineManager` + `Segmenter` to batch-transcribe `.wav`, `.mp3`, `.m4a`, `.mp4`, `.mov` files offline with export to `.txt`, `.md`, `.srt`, and `.vtt` (requires exposing segment/word timestamps from `cadence-nano` / `cadence-gguf`).

15. **Meeting Notetaker & System Audio Capture** *(Superwhisper Meetings; scoped in [docs/plan.md](plan.md#L314-L324))*
    - Dual capture (mic + app/system audio via macOS ScreenCaptureKit / CoreAudio Process Tap, Windows WASAPI loopback, Linux PipeWire).
    - Add local **speaker diarization** (`me` vs. remote speakers), timestamped Markdown transcripts, and optional post-meeting local LLM summary & action-item extraction—paired with clear recording-status UI and consent reminders.

16. **Multi-Language Voice Commands & Custom Trigger Phrases**
    - Extend [commands.rs](../desktop/src/commands.rs) beyond English to all 14 Nano languages, plus user-customizable spoken command triggers (e.g. mapping custom phrases to hotkeys/actions).

---

### Tier 4 — Cadence-Unique Differentiators & Production Trust

17. **Phone as Zero-Cloud Wireless Mic & Live Remote** *(resume [phone/](../phone/))*
    - Finish the paused Flutter iOS + Android companion app (Bonjour discovery, background audio, real Wi-Fi latency/battery evaluation) and port the receiver from Python (`cadence/phone/`) into Rust on `AudioBus`. Neither Superwhisper, Wispr Flow, nor Handy lets you use your phone as a LAN-only low-latency mic + live transcript remote for desktop dictation.

18. **Local IPC / MCP Server for AI Agents & Launchers** *(unique developer integration)*
    - Expose a documented local socket / CLI / **MCP endpoint** allowing coding agents (Claude Code, Cursor, Neovim) and launchers (Raycast, Alfred) to trigger capture, inspect status/history, or pull recent meeting notes locally.

19. **60-Second Custom Wake-Word Enrollment & CI Pipeline Bundling**
    - Bundle `hey_cadence.onnx` automatically in CI / `packager.toml` (so wake word works out of the box on clean Windows/Linux/macOS downloads without running Python).
    - Turn [bench/train_wakeword.py](../bench/train_wakeword.py) (or a fast few-shot linear/MLP head over `embedding_model.onnx`) into an in-app workflow to enroll any custom wake phrase locally in ~1 minute.

20. **Per-App Privacy Blacklist**
    - Automatically pause wake-word standby, skip history logging, and block any BYOK post-processing whenever the focused app is a password manager (1Password, Bitwarden, Keychain), private/incognito browser window, or user-blacklisted app.

21. **Production Distribution, Code Signing & Real-Hardware Verification**
    - Apple Developer ID signing + notarization and Windows Authenticode signing + built-in auto-updater.
    - Package-manager distribution: **Homebrew Cask** (macOS), **Winget / Scoop** (Windows), **AUR / Flatpak / `.deb`** (Linux).
    - Complete real-hardware benchmarks on Windows and Linux (X11 + Wayland), real-speaker dictation/wake-word recordings (`data/dictation/real/`), and live `Cadence.app` TextEdit E2E tests.

---

## 3. Recommended Execution Sequence

| Phase | Focus | Why First |
|---|---|---|
| **1. Solidify Core** | Bundle `hey_cadence.onnx` in CI, fix Smart Turn pause cutoffs, run [improvements audit](improvements.md) quick wins (binary size, ORT threads, persistent `Enigo`, bug fixes), real-speaker + Win/Linux tests | Makes existing `v0.1.0` capabilities lean, battery-friendly, and rock-solid across all 3 OSes |
| **2. Daily Polish** | Custom dictionary & snippets, `Esc` cancel, history panel + audio replay, non-text clipboard preserve, audio ducking, `CLI`/`SIGUSR` (Wayland) | Eliminates the top everyday reasons users bounce off open-source dictation |
| **3. AI Modes & Dev Flow** | Opt-in local/BYOK LLM Modes, active-app auto-switching, selection Command Mode, local repo file tagging, Learn Correction | Matches Superwhisper Pro & Wispr Flow's flagship intelligence without sacrificing local privacy |
| **4. Long-Form & Engines** | File drag-drop transcription + timestamps, Vulkan/CUDA GGUF, Whisper/Parakeet in `models.toml`, multi-language commands | Captures MacWhisper/Handy workflows and fixes Windows/Linux CPU latency |
| **5. Platform Differentiators** | Meeting Notetaker, Phone wireless mic/remote in Rust, MCP/agent IPC, custom wake-word enrollment, notarization & package managers | Turns Cadence into a differentiated, end-to-end local voice platform |
