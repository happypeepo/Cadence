# Cadence Feature List & Future Scope Roadmap

**Prepared:** 2026-12-15 (against **`v0.2.1`** / `f9a5b9f`, **PolyForm Noncommercial 1.0.0**). Supersedes the 2026-12-11 `v0.1.0` edition: roughly half of its Tier 1 backlog has shipped (see [section 2](#2-shipped-since-v010)).

Cadence covers the hard low-level foundations better than most open-source dictation tools: native Rust/Swift desktop engines (**Nano Q3** MLX GPU, **Nano Q4 GGUF** CPU/Metal, **Apple SpeechAnalyzer** on macOS 26), reproducible benchmarks, process isolation (`EngineManager` hot-swap, crash recovery, idle auto-sleep), pause segmentation, local `"hey cadence"` wake word with Silero VAD / Smart Turn endpointing, deterministic English voice commands, and, new in `v0.2`, a custom dictionary, local history, a local IPC/CLI and an optional MCP server.

Current numbers (`v0.2.1`, [validation report](v0.2.1.md), Apple M4, 50 public FLEURS English clips, 1,054 reference words):

| Engine | Download | English WER | Quiet (-30 dB) WER | Digital-silence text |
|---|---|---|---|---|
| Nano Q3 MLX (default before macOS 26) | ~219 MB | 5.50% | 11.76% | 0 / 146 |
| Nano Q4 GGUF (Windows/Linux default) | ~335 MB | 5.60% | 5.69% | 0 / 146 |
| Apple Speech (default on macOS 26) | system | 7.87% | 50.57% | 0 / 146 |

On-device smoke run of the installed `v0.2.1` bundle (2026-12-14, 30 clips in 6 subsets): Q3 host loads in ~200 ms, p50 ~104 ms / p95 ~278 ms, ~313 MB physical footprint loaded; the desktop app alone idles at ~25 MB. The engine host sleeps after 5 minutes idle (default) and pre-wakes in ~690 ms.

This document compares Cadence with **Superwhisper**, **Wispr Flow**, **Handy** (`cjpais`), **VoiceInk**, **Aqua Voice** and **MacWhisper**, and lays out what is left.

---

## 1. Competitive Landscape Matrix

| Feature Area | Superwhisper | Wispr Flow | Handy (`cjpais`) | VoiceInk / Aqua / MacWhisper | Cadence Today (`v0.2.1`) |
|---|---|---|---|---|---|
| **Pricing & license** | Closed; Free + Pro (\$8.49/mo, \$249.99 life) | Closed; Free weekly cap + Pro (\$12–\$15/mo) | Open (MIT), Free | VoiceInk ~\$25; Aqua ~\$10/mo; MacWhisper freemium | **PolyForm Noncommercial 1.0.0**, Free (source open); ad hoc signed preview, no notarization yet |
| **Offline / privacy** | Hybrid (local Whisper/Parakeet + optional cloud) | Cloud-only (zero-retention agreements) | **100% local** (opt-in Ollama/BYOK cleanup) | VoiceInk & MacWhisper local; Aqua cloud-only | **100% local & offline**; private defaults (history and audio retention off, external controls off) |
| **Speech models** | Whisper (Tiny→Turbo), Parakeet V2/V3, Cohere, cloud | Proprietary cloud | Parakeet v3, Whisper (Vulkan/Metal GGUF), Moonshine, Cohere | Whisper/Parakeet local; Avalon (Aqua cloud) | **Apple SpeechAnalyzer**, **Nano Q3** (219 MB MLX), **Nano Q4 GGUF** (335 MB) |
| **Custom vocabulary & snippets** | Vocabulary + replacements | Dictionary + **auto-learn from edits** + Voice Snippets | Custom dictionary | Custom vocabulary & rules | **Shipped:** `dictionary.toml` replacements, voice snippets, workspace vocab overlay. No auto-learn |
| **AI cleanup & Modes** | Built-in + Custom Modes via local or cloud LLM | Zero-setup filler removal, grammar, tone | Opt-in Ollama / Apple Intelligence / BYOK | Aqua smart formatting; VoiceInk optional LLM | Rule-based output only |
| **Context awareness** | Active app, selection, clipboard | Active app + **IDE file tagging** | None | Aqua reads screen/window context | Workspace vocab scan (via MCP/IPC); no active-app awareness |
| **Voice commands / editing** | LLM prompt Modes | **Command Mode** (edit selection by voice) | None | Limited | Local deterministic English grammar (9 commands); no selection editing |
| **Hands-free / wake word** | Hotkey-driven | Hands-free + `"Hey Flow"` | Hotkey + Silero VAD trim | Hotkey-driven | Local `"hey cadence"` ONNX + Silero VAD + Smart Turn v3; modifier-only PTT, `Esc` cancel |
| **History & playback** | Full history, replay, re-run with another Mode | History + cross-device sync | Local history | History + SRT/VTT/MD export (MacWhisper) | **Shipped:** searchable local history, WAV replay, re-transcribe, timed audio retention (opt-in) |
| **Meetings & file transcription** | Drag-drop media + macOS Meetings | Not a focus | None | MacWhisper powerhouse | Planned in [plan.md](plan.md#L314-L324), unstarted |
| **Linux / CLI / audio UX** | Wayland build, audio ducking | Polished desktop + mobile | CLI flags + `SIGUSR1`/`SIGUSR2` | Good audio-interface support (VoiceInk) | **Shipped:** CLI (`--toggle/--cancel/--last/--dictate`), `SIGUSR1/2`, media duck/pause, Wayland insertion (`wtype`/`ydotool`/`dotool`). Wayland/Windows unverified on real hardware |
| **Agent / launcher integration** | None | None | Signals only | None | **Shipped:** local `0600` socket / named pipe JSON-RPC, optional `cadence-mcp`, plugins for Claude Code, Antigravity, Cursor, Codex, Raycast |

---

## 2. Shipped Since `v0.1.0`

Detail for each lives in [v0.2-plan.md](v0.2-plan.md) and [v0.2.1.md](v0.2.1.md).

| Old item | Feature | Status in `v0.2.1` |
|---|---|---|
| #1 | Custom dictionary & voice snippets | Shipped (`desktop/src/dictionary.rs`) |
| #2 | Local history, audio replay, re-transcribe | Shipped (`history.rs`); verified-complete clip saves, originals preserved on re-transcribe |
| #3 | Media ducking / auto-pause | Shipped (`media.rs`, `keep`/`duck`/`pause`) |
| #4 | CLI & Unix signal control | Shipped (`ipc.rs`, `signals.rs`) |
| #5 | Non-destructive clipboard, cross-OS insertion | Shipped (`insert/`); macOS dispatch now binds to the original AX selection and falls back to Copy |
| #6 | `Esc` cancel, sound cues, launch at login, modifier-only PTT | Shipped (`modkey.rs`, `audio_out.rs`, `autostart.rs`) |
| #10 (part) | Workspace file/symbol vocabulary | Shipped as `cadence_sync_workspace_vocab` / `vocab::scan_workspace`. Spoken casing helpers still open |
| #18 | Local IPC / MCP for agents and launchers | Shipped (`cadence-mcp` is optional and ships separately) |
| New | Compact **Nano Q3** default (replaced Q4 MLX) | Shipped; legacy `nano-q4` settings migrate and the old cache is deleted on startup |
| New | Idle auto-sleep, pre-wake, MLX/GGUF idle memory reclaim | Shipped |
| New | Digital-silence guards, session IDs, bounded capture, host deadlines | Shipped in `v0.2.1` |
| New | Practice-mode setup, SHA-256 model verification and repair | Shipped in `v0.2.1` |

An optional `nano-q2` MLX engine was added and then reverted before `v0.2.0` (it is published on Hugging Face only). Q3 stays the compact default.

---

## 3. Prioritized Future Scope

### Tier 0: Release Blockers from the `v0.2.1` Validation (do before new features)

The validation report keeps distribution **on hold** until these have live evidence:

1. **Destination safety (R1):** the two-field Accessibility helper was denied by the OS. Test native, browser, editor, protected and changed fields, including duplicate writes.
2. **Recording lifetime (R2):** measure real release-to-close (<500 ms) and cancel-to-close (<200 ms); exercise device loss, sleep/wake and long recordings.
3. **Privacy (R3):** verify network silence, Windows access restrictions and deletion across interruptions on each OS.
4. **Setup (R4):** observe ten new users, including keyboard-only and VoiceOver.
5. **Distribution (R6):** run hosted CI, independently reproduce Windows/Linux builds, then Developer ID signing, notarization, quarantined install, update and uninstall checks.
6. **Speech quality (R7):** Q3 loses +6.26 pts of WER at -30 dB versus +0.09 for GGUF. Measure one-word recall and room noise on held-out speakers, and decide whether Q3 needs a quiet-speech fix (gain normalization or a better Q3 recipe) before any default change.

### Tier 1: Remaining Daily-UX Wins (No LLM Needed)

7. **Auto-dictionary / "Learn Correction"** *(Wispr Flow)*: promote `misheard → corrected` from history edits into `dictionary.toml`. The report warns that no automatic correction should ship without an editing-time study.
8. **Bias hints to the engines:** feed dictionary terms to Nano as prompt context where the runtime allows it, instead of post-ASR replacement only.
9. **Spoken dev syntax:** `camelCase`, `snake_case`, `PascalCase`, `--flags`, symbols. Exact technical writing is currently weak (Q3 gets 10/26 critical values exact, GGUF 13/26).

### Tier 2: Closing the AI & Developer-Workflow Gap (100% Local or BYOK)

10. **Opt-in post-processing "Modes"** *(Superwhisper, Wispr Flow, Handy)*: raw ASR stays the default; optional second stage via local LLM (Ollama, `llama.cpp`, MLX 1B–4B, Apple Foundation Models) or OpenAI-compatible BYOK. Built-in Raw, Clean Prose, Email, Chat, Code Prompt plus editable prompts.
11. **Active-app auto-Mode switching:** pick Mode and language from the frontmost app bundle ID / window title.
12. **Selection-aware Command Mode:** capture selection, speak an edit ("make this shorter", "translate to Spanish"), paste the replacement. Must reuse the R1 destination-safety checks.
13. **Automatic repo context:** today workspace vocabulary is pushed in through MCP/IPC. Detect the focused editor or terminal and refresh it without an agent.

### Tier 3: Engine Breadth, Audio Intelligence & Long-Form

14. **Expanded model catalog and GPU GGUF:** add Whisper `large-v3-turbo` and Parakeet V3 to `models.toml`; enable Vulkan/CUDA in `crates/cadence-gguf`. Also pending: a Q3-class GGUF (`transcribe-cpp 0.6.0` rejects `Q3_K`/`Q2_K`/`IQ*` in its loader allowlist, so this needs an upstream change or a patched build).
15. **Dictation-tuned endpointing + Whisper Mode:** fix Smart Turn v3's `88.6%` cutoff rate on mid-sentence dictation pauses; add low-SNR gain normalization for quiet speech (also helps item 6).
16. **Drag-and-drop file transcription** with `.txt/.md/.srt/.vtt` export; needs segment/word timestamps from `cadence-nano` / `cadence-gguf` (the host currently reports `word_timestamps: false` and the checkpoint's alignment heads are stripped from Q3).
17. **Meeting notetaker & system audio capture:** mic plus app audio (ScreenCaptureKit / Process Tap, WASAPI loopback, PipeWire), local diarization, Markdown transcripts, optional local summary, clear recording status and consent UI.
18. **Multi-language voice commands & custom triggers:** extend [commands.rs](../desktop/src/commands.rs) to all 14 Nano languages with user-defined trigger phrases.
19. **Encoder latency work for Q3:** `async_eval` per layer, fused `gate/up` and `q/k/v` projections, BatchNorm folding into the depthwise conv, compiled SwiGLU/GLU/half-step residual chains. Expected to cut dispatch counts without changing RAM; verify WER parity first.

### Tier 4: Cadence-Unique Differentiators & Production Trust

20. **Phone as zero-cloud wireless mic and remote:** finish the paused Flutter app ([phone/](../phone/)) and port the receiver from Python into Rust on `AudioBus`.
21. **60-second custom wake-word enrollment and CI bundling:** ship `hey_cadence.onnx` in the packager so wake word works on clean downloads, and turn [bench/train_wakeword.py](../bench/train_wakeword.py) into an in-app few-shot enrollment.
22. **Per-app privacy blacklist:** pause wake-word standby, history and any BYOK step when a password manager, private browser window or user-listed app is focused.
23. **Distribution:** auto-updater, Homebrew Cask, Winget/Scoop, AUR/Flatpak/`.deb`, and real-hardware Windows/Linux (X11 + Wayland) benchmarks plus real-speaker recordings (`data/dictation/real/`).

---

## 4. Recommended Execution Sequence

| Phase | Focus | Why First |
|---|---|---|
| **0. Qualify `v0.2.1`** | Tier 0 blockers: live delivery, release latency, privacy, new-user setup, hosted CI, signing and notarization | The report keeps distribution on hold until these pass |
| **1. Solidify Core** | Quiet-speech fix for Q3, Smart Turn pause cutoffs, bundle `hey_cadence.onnx`, [improvements audit](improvements.md) quick wins, real-speaker and Win/Linux tests | Makes shipped `v0.2` features dependable on all three OSes |
| **2. Daily Polish** | Auto-dictionary, engine bias hints, spoken dev syntax, Whisper Mode | Closes the remaining everyday gaps once the core is trusted |
| **3. AI Modes & Dev Flow** | Opt-in local/BYOK Modes, active-app switching, selection Command Mode, automatic repo context | Matches Superwhisper Pro and Wispr Flow intelligence without giving up local privacy |
| **4. Long-Form & Engines** | File transcription with timestamps, Vulkan/CUDA GGUF, Q3-class GGUF, expanded catalog, Q3 encoder speedups, multi-language commands | Captures MacWhisper/Handy workflows and fixes Windows/Linux CPU latency |
| **5. Platform Differentiators** | Meeting notetaker, phone mic in Rust, wake-word enrollment, privacy blacklist, package managers | Turns Cadence into a differentiated end-to-end local voice platform |
