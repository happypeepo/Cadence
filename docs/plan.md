# Cadence implementation plan (steps 2–3, then future work)

Status: updated 2026-12-10. Step 1 is done (`docs/step1_analysis.md`); steps 2 and 3 are in progress.

## Design rule: the ASR model is a plug-in

Every model, including a router across several models, sits behind one interface. The benchmark harness, the dictation pipeline and (later) the phone link all call that interface and never a model API directly. So:

- Changing the default model means editing a manifest, not code.
- Any model that passes the benchmark can ship, because the benchmark exercises the same code path the app uses.
- Models can be swapped at runtime between utterances, without restarting the app.

### Contract

```python
class ASREngine(Protocol):
    info: EngineInfo                 # id, family, languages, size, license, capabilities
    def load(self) -> None: ...
    def transcribe(self, audio: np.ndarray, *, language: str | None,
                   hints: Hints | None = None) -> Transcript: ...
    def unload(self) -> None: ...

@dataclass(frozen=True)
class Capabilities:
    languages: frozenset[str]        # ISO codes
    auto_language: bool              # can run with language=None
    hotwords: bool                   # Qwen3-ASR: yes; Nano, Phonon: no
    streaming: bool                  # partial results while speaking
    word_timestamps: bool

@dataclass
class Hints:
    hotwords: list[str] = ()         # ignored when the engine can't use them
    transcript_mode: str = "clean"   # "verbatim" for benchmarks
    prompt: str | None = None        # previous sentence, if the engine takes context

@dataclass
class Transcript:
    text: str
    language: str | None
    words: list[Word] | None
    engine_id: str
    latency_s: float
```

- Input is always mono float32 at 16 kHz. Resampling happens once, at capture, never inside an engine.
- Hints are best-effort. The engine reports through `Capabilities` what it actually used, and callers branch on capabilities, never on model names.
- `transcript_mode` defaults to `clean` for dictation. The benchmark keeps `verbatim` so its numbers stay comparable with step 1.

### Engines at launch

| Engine id | Wraps | Notes |
|---|---|---|
| `cohere-nano` | `mlx_audio` cohere_asr_v2 | all 14 languages; quantization picked from step 1 |
| `phonon2` / `phonon25` | `mlx_audio` phonon2 | no language argument; pre-packed weights, never requantize; CC-BY-4.0 attribution |
| `qwen3-asr` | `mlx_audio` qwen3_asr | hotwords supported |
| `router` | other engines | picks a child engine per utterance by language (e.g. Phonon for English, Nano for everything else); its capabilities combine its children's |

The adapters are the `transcribe()` branches in `bench/run_mlx.py` today, moved into `cadence/asr/`. The router is about 30 lines. Where the language is unknown it needs a language decision first: either the user's pinned language, or language ID on the first 2 s using `mlx_audio.lid` (ecapa_tdnn). This is measured in step 2 before the router ships.

### Manifest and registry

`models.toml` lists the installed engines and their settings (path or Hub id, quantization, languages, license, sha256). The registry reads it, checks that the files exist and their hashes match, and builds engines. A new model family needs only an adapter class and a manifest entry.

### Hot swap

The engine runs in a separate **engine host** process. The app talks to it over a Unix domain socket.

1. The app starts host B with the new manifest entry. Host A keeps serving.
2. B loads the model and passes a health check: one fixed clip, the expected text, and a latency budget.
3. The next time no utterance is in flight, the app routes new utterances to B. Utterances already in flight finish on A.
4. A exits. Process exit is the only way to be sure MLX has released all its Metal memory.
5. If B fails its health check, the app stays on A and shows the error.

Peak memory during a swap is old model plus new model. At the measured step 1 peaks (about 0.5–2.4 GB), that's fine on 24 GB.

Restarting a process also contains crashes: a model that crashes or leaks takes down the host, not the app.

## Architecture

```
mic (cpal)        ───┐
                     ├─> audio bus (16 kHz float32 ring buffer)
phone (future work) ─┘          │
                                ├─> wake word (always on, tiny)
                                ├─> Silero VAD ─> endpointer (silence + Smart Turn v3)
                                │                     │ utterance
                                ▼                     ▼
                         engine host  <── ASREngine.transcribe()
                                │ Transcript
                                ▼
                  command parser ──> action (edit, key, app control)
                         │ not a command
                         ▼
                  text insertion (per OS: AX on macOS, UI Automation/SendInput on Windows,
                                  AT-SPI/xdotool/ydotool on Linux; clipboard paste fallback)
```

**Platforms.** macOS on Apple Silicon first, then Windows and Linux. A phone app (Flutter, iOS and Android) is future work.

**Process split.**
- **Desktop app: a Rust core with a cpui UI.** One codebase for all three desktop platforms. The Rust core owns:
  - audio capture (cpal);
  - the audio bus, VAD, endpointing and the wake word;
  - the command parser;
  - the global hotkey;
  - text insertion, with a small per-OS layer;
  - the phone-link server (future work);
  - the engine manager, which spawns engine hosts, health-checks them and hot-swaps them, ported from `cadence/host/manager.py`.

  The UI is [cpui](https://github.com/DEEIX-AI/cpui): native Rust drawn on the CPU, with no web view and no browser engine, on macOS, Windows and Linux. The tray icon and global hotkey come from the `tray-icon` and `global-hotkey` crates, since cpui has neither. It replaced a Tauri + Svelte UI on 2026-12-10 (one process and 20 MB at idle, against four processes and 81 MB).
- **Small models run in the core through ONNX Runtime** (the `ort` crate): Silero VAD, Smart Turn v3 and the wake word. That makes the pipeline identical on every OS, independent of the ASR backend. Still to verify: that Smart Turn v3 and the wake-word models are available as ONNX. Silero is.
- **ASR runs in an engine host process**, behind the same contract and socket protocol as today. The protocol (`cadence/host/protocol.py`: length-prefixed JSON plus float32 audio) works from any language, so the Rust core talks to the existing Python host unchanged.

**ASR backends.** The engine contract is the boundary, and each platform gets a backend:

| Platform | Backend | Status |
|---|---|---|
| macOS (Apple Silicon) | MLX, in the Rust engine host (`crates/cadence-nano`); the Python host stays as the parity reference | default since 2026-12-10 |
| Windows, Linux | GGUF on transcribe.cpp (CPU), in a Rust engine host (`crates/cadence-gguf`, Nano at Q8_0) | built on branch `claude/tauri-release-bddf2c`, not merged; not run on Windows or Linux yet |

Each model's availability per backend becomes a column in the benchmark. Nano, Qwen3-ASR and Phonon have not been checked for ONNX or GGUF exports. Phonon's packed format may be MLX-only. The router engine is how a platform mixes backends, for example an ONNX English model with an MLX multilingual one.

**Footprint.** Where the size goes:
- **App shell:** a few MB in Rust and cpui (release binary 7.2 MB on macOS). It's not where the size goes.
- **Model weights.** Measured: 350 MB for Nano q4, 334 MB for Phonon, about 1–1.5 GB for Qwen.
- **The ASR runtime.** Measured: importing Python, MLX and mlx-audio adds 87 MB of RSS before any model loads. Its size on disk is not measured; step 2 measures it.

**Runtime decision.** Rust for everything, including Mac ASR since 2026-12-10 (see "Rust runtime for Nano q4"). Not Swift: its UI frameworks are Apple-only, and its Windows and Linux story is thin.

## Step 2: benchmark harness with baselines

**Goal:** one command that scores Cadence on every metric, with the best other open model (Parakeet v3 or Whisper large-v3-turbo) as an offline accuracy reference.

**Decided 2026-12-10: no comparison against other apps (Handy, Megaphone, VoiceInk), and no more benchmark runs for now; keep building the app.** Handy 0.10.3 (released 2026-12-07) defaults to Cohere Transcribe 2 Nano at Q8_0, the same model as Cadence, so the accuracy edge measured below is over its optional models only. Megaphone's engine (Apple SpeechAnalyzer) measured worse than Cadence on English (FLEURS 7.7% vs 5.7%, synthetic dictation 42% vs 23%) and covers 9 of the 14 languages. All three apps were uninstalled. The harness stays for Cadence's own numbers.

1. **Refactor to the ASR contract.** Move the adapters into `cadence/asr/` and make `bench/run_mlx.py` call the registry. Check that step 1 numbers reproduce with the same clips and the same error rates.
2. **Dictation data.**
   - FLEURS test split: the 14 languages, cached as today.
   - Dictation-style clips. Short, 3–10 s utterances with dictation vocabulary: punctuation words, names, numbers, emails, code identifiers, and English commands mixed in. **Open question:** record real speakers (best), synthesize with mlx-audio TTS (cheap, but it flatters ASR), or both with a label. My default is both, reported separately.
   - Negative audio for wake word false accepts: hours of non-wake speech plus background audio such as podcasts, TV and music. Count false accepts per hour on at least 10 h.
3. **Accuracy metrics, run offline.** WER/CER on files for Cadence engines and for the baselines' own models: Parakeet v3 and Whisper large-v3-turbo as a reference.
4. **End-to-end metrics, run through the real apps.** Play clips through a virtual input device (BlackHole), focus a test text field, and timestamp when the inserted text appears (AX value-changed notification). Measure:
   - Latency from end of speech to inserted text: the clip's end of speech comes from the reference alignment, and the time ends when the text appears.
   - Inserted-text WER, which also catches insertion bugs that the offline numbers miss.
   - RAM: `phys_footprint` of the app plus its helper processes during a run, sampled.
   - Disk: app bundle plus model files.

5. **Cadence-only metrics.** Neither baseline has a wake word or voice commands, so those rows are reported as "n/a (Cadence only)" and don't count towards beating them on most metrics:
   - wake word false accepts per hour and miss rate;
   - command accuracy, meaning the intent and its arguments are exactly right.
6. **Report.** One table across all metrics, with a win, loss or tie per metric and noise notes (n, and confidence intervals for WER).

**Exit criterion:** the table exists, and each loss has an owner in step 3.

**Status (2026-12-10): harness built; offline rows measured; end-to-end measured only on a stand-in.** `uv run python -m bench.step2_report` writes `results/step2_report.md` from whatever has been run:

- `bench/dictation.py`: 40 dictation prompts (spoken form, plus the written form an app should insert, which is the scoring reference). `synth` renders them with Pocket TTS (`mlx-community/pocket-tts`, mlx-audio): 8 voices, speeds 0.9/1.0/1.15, a third clean, a third FLEURS babble at 15 dB, a third pink noise at 10 dB, 2 renders each = 80 clips (70 scored; the 5 command-only prompts are kept for step 3). Cached in `data/dictation/synth` (gitignored). English only. `record --speaker NAME` records the same prompts from the default mic into `data/dictation/real/NAME/`. **Gap: no real recordings yet.**
- `bench/offline.py`: Cadence `nano-q4` (Rust host via `EngineManager`) against Parakeet v3 (`mlx-community/parakeet-tdt-0.6b-v3`) and Whisper large-v3-turbo (`mlx-community/whisper-large-v3-turbo`) through mlx-audio, every clip to every engine in rotating order. They are a model-accuracy reference only.
- `bench/e2e/run.py`: plays clips into BlackHole 2ch (already installed here), presses and releases each app's hotkey, and timestamps changes of a TextEdit document via `bench/e2e/axtool.swift` (AX polling every 2 ms). Per-app driver: `start`, `press`, `release`, `stop`, `pids`, `disk`. Every AX read and insert is pinned to TextEdit's pid, and a clip is skipped if TextEdit is not frontmost before and after it, so a focus change can't make an app type into another window (this happened in the first run; see below). RAM is `phys_footprint` of the app plus its child processes, sampled every 250 ms; disk is bundle plus model files. The driver for the Cadence app is written but untested. Run it only on an idle Mac: TextEdit must stay frontmost, and the Claude app taking focus makes it skip clips. The wait for late text (up to 20 s for the first insert, then 2 s of quiet) and keeping partial results when focus keeps being lost were added after the last run and have not been run.
- Win/loss: error rates are corpus rates with 95% bootstrap CIs over clips; win or loss only when the paired bootstrap CI of the difference excludes zero. Offline rows compare Cadence with the better of the two baseline models, on each row.

Measured (offline, 2026-12-10, 50 FLEURS clips × 14 languages + 70 synthetic clips, 1689 s; `cargo`/`rustc` from another session ran during part of it):

| Metric | Cadence nano-q4 | Parakeet v3 | Whisper turbo | Result |
|---|---|---|---|---|
| FLEURS error %, mean of 14 languages (n=700) | 6.41 [5.67, 7.16] | n/a (9 of 14 languages) | 7.67 [6.91, 8.43] | win |
| FLEURS error %, Parakeet's 9 languages (n=450) | 6.67 [5.72, 7.71] | 10.18 [9.21, 11.15] | 7.49 [6.53, 8.53] | win |
| Synthetic dictation WER % (n=70) | 22.63 [16.85, 28.93] | 28.77 [22.47, 35.95] | 28.60 [21.35, 36.41] | win |
| Engine compute p50 ms, FLEURS (n=450, contended) | 253 | 267 | 1744 | tie (within 10%) |

Per language, Cadence is clearly ahead on el, vi and ar, and inside the CIs elsewhere. Parakeet's Greek is 37%. On synthetic clips Cadence loses on clean audio (17.9 vs 15.8 for Parakeet) and wins under pink noise (29.1 vs 44.5 and 51.7); all three are high because the references are written forms ("$25", "#ff5733", "parse_config") and the TTS mangles some prompts. These scores are only good for comparing engines, not as absolute dictation quality. Compute times are 2× the uncontended 114 ms because the run overlapped a Rust build.

End to end, harness check only (`--apps fake`: a Python stand-in that records from BlackHole and inserts with nano-q4 through AX; not the Cadence app): 40 clips, end of speech to inserted text p50 ~570 ms, release to text p50 ~440 ms, 0 timeouts. Inserted WER on the same clips matches offline (FLEURS en 7.3% vs 7.8%), so capture and insertion lose nothing measurable. The first run, before the pid pinning, lost TextEdit focus on 3 of 20 FLEURS clips and read another window's field.

Not measured: the Cadence app (`desktop/` has no release bundle yet), real recordings, wake word and commands (n/a, Cadence only).

## Step 3: dictation pipeline

Built in this order. Each item has a test with recorded audio before it counts as done.

1. **Engine host.** The Python side is done: socket protocol, registry, hot swap and health check (`cadence/host`, `cadence/asr`), tested with fake engines.
   - Remaining: a test against a real MLX model checking that memory returns to baseline after a swap.
   - Port `EngineManager` to Rust as the core's engine manager, keeping the same protocol and behaviour. Its tests reuse the Python fake engines (`tests/fakes_host.py`) as real host processes.
1b. **Desktop skeleton.** A desktop app with tray and menu-bar icon, global hotkey, settings (engine, language, wake word on or off) and a status view. It builds on macOS first, with CI builds for Windows and Linux from the start so nothing macOS-only creeps into the core.

   **Update (2026-12-10): the UI moved from Tauri + Svelte to [cpui](https://github.com/DEEIX-AI/cpui)**, a native Rust UI drawn on the CPU; the tray and global hotkey come from the `tray-icon` and `global-hotkey` crates. The window is terminal-styled: an ASCII wordmark, a status line and prompt, the last dictation with copy, and `key value` settings rows (shortcut recorder, hold/toggle, mic, language, engine). Measured: release binary 7.2 MB, 20 MB footprint at idle in one process (Tauri: 81 MB in four). Tested: 9 Rust tests; `examples/hotkey_e2e.rs` holds Alt+Space while `say` speaks into BlackHole and reads the text back from TextEdit, 4 of 5 runs pasted the transcript (the miss transcribed but TextEdit read back empty; not reproduced in 3 later runs); the window seen in dark mode by screenshot. Fixed on the way: enigo must press ⌘V on the main thread (it read the keyboard layout from a worker and crashed). Not checked: light mode by eye, the tray menu clicked, Windows and Linux.
   Earlier status: built on macOS (`desktop/`, Tauri 2 + Svelte 5). Menu-bar only (no Dock icon); closing the window keeps it running. The global hotkey (default Alt+Space) supports hold-to-talk with tap-to-toggle, or toggle only. Settings (engine, language, hotkey, mode; wake word shown but disabled) are saved as JSON in the app config dir. On start it launches the selected engine host and checks it with `info`; the status view shows ready or the error. Tested: 6 Rust tests (hotkey logic, settings round trip, manifest order, real Rust host start/info/transcribe/error), `svelte-check`, the app launching under `npm run tauri dev` and spawning its host. Not tested: the window and tray by eye, the hotkey firing (both need someone at the screen). Not done: audio capture (item 2), so the hotkey only changes state; hot swap and health checks (the EngineManager port, item 1); Windows and Linux (the engine client uses Unix sockets); CI.
1c. **Notch recording indicator (macOS).** Modelled on Megaphone's overlay (`Sources/RecordingOverlay.swift`, MIT): while dictating, a borderless, non-activating panel at screen-saver level sits around the camera notch so it never takes focus or covers content.
   - Notched displays: two "wings" flank the notch, a live waveform driven by the mic level on the left and a stop button on the right, with the middle left solid black so the cutout hides the seam. Width comes from `NSScreen.auxiliaryTopLeftArea` and `auxiliaryTopRightArea`; the height matches the menu bar, so nothing hangs below it.
   - Displays without a notch (external monitors, older Macs): the same content as a small pill centred under the menu bar.
   - States: starting (mic opening), recording (waveform), transcribing (spinner), and a brief result or error message. It shows on the screen with the focused window.
   - This is a native `NSPanel` created from the Rust side (objc2), since a cross-platform app window can't sit in the notch area; the waveform level comes from the capture ring buffer (item 2). On Windows and Linux it falls back to a small floating pill near the cursor or the top of the screen.

   **Status (2026-12-10): built, compiled, not yet seen on screen.** `crates/cadence-notch` (objc2 `NSPanel`, no new dependencies: the same objc2 versions the desktop app already locks). The desktop app shows it on the hotkey: recording (five mic-level bars fed every 50 ms from the capture buffer, red dot), transcribing (spinner), hidden once the text is ready; mic, transcription and paste errors show as a 2.5 s message below the notch. Without a notch it is a pill centred at the top. Not done: the stop button (the panel ignores the mouse), the Windows/Linux pill (no-op there), live text while dictating (needs streaming transcription), and a check on a real notched screen and an external monitor.
2. **Capture and audio bus.** cpal capture in the Rust core, resampled to 16 kHz once, and a ring buffer that keeps 1 s before speech starts so the first syllable isn't clipped.

   **Status (2026-12-10): capture built in the desktop app** (`desktop/src/capture.rs`). The hotkey opens the selected mic (settings; default = system default) through cpal, downmixes to mono, and on stop resamples to 16 kHz (rubato FFT; 3–6 ms per 5 s in release builds) and transcribes with the engine host; the window shows the text and timings. Tested: resampler unit test (48 kHz tone → 16 kHz, max error < 0.01); `examples/mic.rs` loops macOS `say` through BlackHole and through the built-in speakers into the built-in mic, both transcribed correctly; five real utterances through the app's hotkey, all transcribed (log lines `cadence_metric`). Latency not measured cleanly: the step 2 offline benchmark was using the GPU at the same time (engine 185–990 ms on 3–5 s clips). Not done: the 1 s pre-roll ring buffer (the stream opens on press, so the first ~50 ms can be lost) and device hot-plug handling.

   **Quiet tail (2026-12-10).** People release the hotkey before the last word ends (a real utterance came out as "…first test of Caden."). After release the app keeps recording until the last 100 ms are quiet (below 0.15 × the p90 20 ms frame level, the segmenter's rule), at most 400 ms; releasing in silence costs nothing. Measured with `examples/tail.rs` (BlackHole loopback, "This is the first test of Cadence", one run each): released 400 ms early, no tail → "…test or case.", tail 335 ms → "…test or cadence."; released ~150 ms early, no tail → "…first test or" (last word lost), tail 413 ms → "…test or cadence."; released 250 ms early, both correct (tail 252 ms). The wait adds to stop-to-text latency only when the user is still speaking; the app logs it as `tail_ms`.
3. **VAD and endpointing.** Silero VAD (ONNX, in the Rust core) gates speech. When it reports silence, Smart Turn v3 (ONNX, 8 s window) decides whether the speaker has finished or paused mid-sentence:
   - finished: end the utterance after a short wait (start around 300 ms);
   - not finished: keep listening until a hard timeout (start around 2 s).

   `mlx_audio.realtime_vad.TurnDetector` is the reference state machine to port. Tune on the dictation clips with pauses inserted. Metrics: cut-off rate (utterance ended early) and added latency. Both numbers are starting points to tune, not measured.

3b. **Transcribe at pauses while the user talks.** Built for the phone receiver; measured 2026-12-10 (`bench/segmented.py`, Rust host, 20 FLEURS clips per language, back to back).** The encoder attends over the whole clip, so it can't be run incrementally without changing its output. Instead, `cadence/phone/segment.py` cuts the audio at pauses as it streams in; each finished segment is transcribed during speech, and at release only the last one is left.

| Settings | Error points, whole → segmented | Wait after release, whole → last segment (p50) |
|---|---|---|
| min 2 s, 300 ms pause | en 7.53→9.18, de 3.57→4.91, ja 3.32→3.52, ar 9.11→10.13, vi 5.21→7.99 | 97–142 → 24–63 ms |
| min 4 s, 400 ms pause | en +1.41, de +0.45, vi +0.87, ar −0.25 | 97–143 → 25–48 ms |
| min 6 s, 500 ms pause | en +0.47, de +0.67, vi +0.87, ar +0.26 | 98–141 → 25–50 ms |

**Decided (2026-12-10): 6 s / 500 ms.** The receiver transcribes each segment during speech, sends the text so far to the phone as `partial` messages (shown in grey), and at release transcribes only the tail (`--whole` turns this off). Measured through the receiver (`bench/phone_link.py --ports 8765,8766`): 20 FLEURS en clips streamed in real time, alternating between a segmenting receiver and a `--whole` one, both on the Rust host: release-to-text p50 132 vs 191 ms, p90 238 vs 252 ms; 1.8 segments per clip; error 7.76 vs 7.53. The p90 barely moves because clips under ~7 s never reach a cut and still pay the full post-idle cost. Not measured: the Wi-Fi hop on the phone (still PIN-locked).

   Reuse this in the desktop pipeline: `cadence/phone/segment.py` and the receiver's segment loop move into the Rust core with capture.

4. **Text insertion.** Per OS, behind one Rust trait:
   - macOS: the AX API into the focused element first, then clipboard save, ⌘V and restore.
   - Windows: UI Automation or SendInput.
   - Linux: AT-SPI or xdotool on X11, ydotool or a portal on Wayland.

   Test against TextEdit, Safari, Chrome, VS Code, Slack, Terminal and Notes on macOS, then the equivalent apps per OS.

   **Status (2026-12-10): clipboard paste built** (`desktop/src/insert.rs`, arboard + enigo): copy the transcript, press ⌘V (Ctrl+V elsewhere), restore the user's text clipboard 300 ms later unless something else changed it. AX insertion first was skipped: it fails in Electron and browser fields, and Handy and VoiceInk both paste. Tested: `examples/insert.rs` pastes into a TextEdit document via the app's code, reads it back (accents intact) and checks the clipboard was restored. Not tested: the other apps in the list above; pasting while the hotkey's Alt is still physically held (enigo posts events independent of keyboard state, so it should be ⌘V, not ⌥⌘V). Limits: a non-text clipboard (image, files) is replaced, not restored; a bundled Cadence.app needs its own Accessibility permission (dev runs inherit the terminal's).
5. **Wake word (English).** Not in mlx-audio. Candidates:
   - openWakeWord: Apache 2.0, ONNX, small, trainable on synthetic positives. Its pretrained weights may carry a non-commercial license, which needs checking before we ship them.
   - microWakeWord: TFLite, even smaller.

   Both are cheap to run all the time; the ~100–200 ms figure for them is not measured. Train "hey cadence", or a phrase you pick, on synthetic positives generated with mlx-audio TTS across voices, speeds and noise, then test on real recordings. **Open question:** the wake phrase.
6. **Voice commands (English).** A deterministic grammar over the transcript first, with no LLM:
   - editing: "new line", "new paragraph", "delete that", "undo", "select last sentence", "capitalize that";
   - control: "stop listening", "send", "switch to French".

   Commands are recognized only as the whole utterance, or after a short prefix, so dictating the word "delete" mid-sentence never triggers one. When the engine supports hotwords, command words are passed as hints. Add an LLM-based intent layer only if command accuracy on the test set calls for it.
7. **Close the gaps.** Rerun the step 2 harness. For each metric Cadence loses, decide whether to change the engine (the swap is free), tune endpointing, or adjust the insertion path. Repeat.

**Exit criterion:** to be restated. It was "ahead of Handy and VoiceInk on most metrics"; no app is compared any more (decided 2026-12-10, see step 2).

## Rust runtime for Nano q4 (replaces the Python engine host on Macs)

Decided 2026-12-09:
- Nano q4 is the only engine.
- Build a Rust runtime for it, so the Mac app needs no Python.
- Qwen3-ASR and Phonon are removed; their step 1 results stay in `docs/step1_analysis.md`.

**Approach.** Port the mlx-audio Nano implementation to Rust on top of MLX, so the quantized Metal kernels we benchmarked stay the same. Pieces:
- **MLX bindings:** `mlx-rs` (unofficial, MIT/Apache).
- **Weights:** safetensors for the MLX q4 checkpoint.
- **Tokenizer:** the HF `tokenizers` crate. Python's tokenizer is the same Rust code underneath.
- **Size of the port:** about 2,000 lines of Python: `cohere_asr_v2.py`, plus the Conformer and frontend code it reuses from `cohere_asr/`.
- **Operations it uses:** quantized Linear, Conv1d and Conv2d, LayerNorm, RMSNorm, BatchNorm and GroupNorm, RoPE, scaled-dot-product attention, and greedy decoding with a KV cache.

**Packaging.** A crate `crates/cadence-nano` with:
- a library: load, transcribe and unload, mirroring the `ASREngine` contract;
- a binary, `cadence-engine-host`, that speaks the existing host socket protocol (`cadence/host/protocol.py`).

`EngineManager` can then hot-swap between the Python and Rust hosts, which is how the two get compared.

**Milestones.** Each one passes only when its output matches the Python implementation on fixed clips:
1. **Reference fixtures.** A Python script dumps, for a few FLEURS clips across languages, the waveform, the frontend features, the encoder output, the generated token ids and the text from mlx-audio's Nano q4.
2. **Weights.** Load `models/nano-q4` (config plus quantized safetensors) and check that every tensor's name, shape and dtype matches what Python loads.
3. **Frontend.** Rust log-mel features against the fixtures, within a small max-abs tolerance.
4. **Encoder.** Conformer output against the fixtures, within a bf16-scale tolerance.
5. **Decoder and tokenizer.** Greedy decode with a KV cache. Pass when the token ids are identical to the fixtures.
6. **Engine host binary.** Speaks the socket protocol and passes the existing host tests that apply. Run the FLEURS benchmark through it:
   - Accept when at least 95% of clips are identical to Python Nano q4 and WER is within noise.
   - Report p50 and p95 latency and RSS against the Python host. Expected: RSS drops by roughly the 87 MB that Python and its imports add (an estimate). Latency should match, since the kernels are the same.
7. **Default switch.** The Rust host becomes the default on Macs, and the Python host stays as the reference for parity tests.

**Status (2026-12-10).** Milestones 1–7 are done; 1–6 each have a test in `crates/cadence-nano/tests/`.
Milestone 6, measured with `bench/rust_parity.py` after the latency fix below: FLEURS, 50 clips × 14 languages, both hosts loaded, clips alternated between them. Nothing else used the GPU during the run (another session's nano-q4 receiver was loaded but idle).

| | Rust host | Python host |
|---|---|---|
| Identical transcripts | 95.7% (lowest: pl 88%) | — |
| Mean error rate | 6.40 | 6.39 |
| Largest per-language gap | 0.12 pts | — |
| p50 / p95 latency (engine-side) | 125 / 224 ms | 126 / 222 ms |
| Per-clip latency, Rust ÷ Python | median 0.996, p90 1.019 | — |
| Host RSS after warm-up | 358 MB | 481 MB |

- **Transcripts that differ** do so by a word or a comma: bf16 near-ties, as in the decoder test. The run before the fix had 96.0% identical; the fix moves which near-ties flip, not how many (on 200 clips, 7 became identical and 7 stopped being identical).
- **RSS** after warm-up: Rust 358 MB in all three runs, Python 465–481 MB. RSS after the run varied from run to run for both hosts (MLX buffer cache, macOS memory compression), so it isn't reported.
- **Latency fix:** the gap was GPU time, not host overhead. Per token (ko clip, 72 tokens, warm), Rust and Python both spent about 1.0 ms in eval, under 0.1 ms building the graph and ~0 ms syncing to read the token. The encoder was 3.5% slower (115 vs 111 ms) because Rust ran `silu` as two kernels; Python's `nn.silu` is `mx.compile`d. Rust now keeps one compiled `silu` per thread (`mlx_rs::nn::silu` recompiles on every call, which slowed graph building by 60%). Before → after on the same 200 clips, interleaved: per-clip ratio median 1.029 → 0.996, p90 1.09–1.24 → 1.01.
- **Not changed, measured too small:** per-token weight lookups and string formatting cost at most 18 µs of ~1.08 ms (microbenchmark, upper bound); the full-width output projection runs only on the 6-token prompt step and stays for rounding parity with Python.
- **Earlier numbers** (before the fix: p95 382 vs 298 ms, ratio median 1.03, p90 1.21) came from a run that other load could have skewed: the slowest clips took 3× what the same clips take now on both hosts.
- **p90 of 1.019** is slightly above 1.0. A ratio of two noisy timings has a p90 above 1 even with equal speeds, so this may be noise; not measured (no Python-vs-Python run).
- **Idle-gap latency (measured 2026-12-10).** With 8 s idle before each request, as in dictation, both hosts are about 2x slower than back to back (the GPU clocks down; a plain matmul loop shows the same 2x in Rust and Python). Rust was worse on top of that: 271 vs 210 ms at p50 through the hosts (ratio 1.16). Ruled out: MLX version (Python on 0.32.2 behaves like 0.32.5), thread QoS (USER_INTERACTIVE changed nothing), threading (both hosts serve on one thread), CPU time (equal, ~25 ms per encoder pass after idle). Cause: the frontend did pre-emphasis, framing, log and normalization on the CPU, with GPU round trips in between; computing features before the idle gap removed the difference. Fix: the frontend is now lazy MLX ops in Python's order (`Frontend::mel`), which also brought its max difference from Python down from 5.4e-4 to 2.2e-4. After the fix, through the hosts, 12 en clips, 8 s idle, interleaved: ratio median 1.010, Rust p50/p90 234/336 ms, Python 199/291 ms (12 clips, so p90 is noisy); 11/12 identical. Back to back, 140 clips (`bench/rust_parity.py --n 10`): p50 114 vs 115 ms, p95 186 vs 194 ms, 96.4% identical, error rate 6.37 vs 6.29. Diagnostic: `cargo run --release -p cadence-nano --example idle -- models/nano-q4 <dir of .f32 clips> 8`. Not done: an idle-gap mode in `bench/rust_parity.py`.
- **Milestone 7, done (2026-12-10):** `nano-q4` in `models.toml` now runs on the Rust host; the Python host is `nano-q4-python`, kept as the parity reference (`bench/rust_parity.py`, `tests/test_models_smoke.py`). Selecting `nano-q4` needs the release binary (`cargo build --release -p cadence-nano`); without it the engine fails to start with that instruction. Results from before this switch use the old ids (`nano-q4` = Python, `nano-q4-rust` = Rust).

**Limits.**
- This covers Macs only. Windows and Linux still need their own backend (ONNX, see "ASR backends"), and nobody has checked whether Nano is published as ONNX.
- `mlx-rs` builds MLX from source, so it needs CMake and Xcode's Metal toolchain. Its MLX version must stay compatible with the checkpoint format; the Python side uses MLX 0.32.5.

## Future work

Not on the path to done (beating Handy and VoiceInk on desktop dictation). Picked up after step 3.

### Phone as mic and remote (paused 2026-12-10)

Moved here from step 4 so the desktop app and the benchmark come first. What exists and works: the Flutter app on Android (QR pairing, push-to-talk, live partial text), the Python test receiver (`cadence/phone/receiver.py`) and the protocol (`docs/phone-protocol.md`). Left when it resumes:
- the Wi-Fi latency measurement on the phone (blocked on unlocking it);
- iOS; Bonjour discovery; background audio; the Mac's display name (still `Unknown_<mac address>`);
- dropout recovery and battery drain;
- moving the receiver into the Rust core as another source on the audio bus.

The phone acts as a mic or remote. It's another source on the audio bus, so nothing downstream changes.

1. **Discovery and pairing.** The Mac advertises over Bonjour (`_cadence._tcp`). Pairing works by scanning a QR code on the Mac that carries a one-time key, after which the devices hold a long-term shared key. Everything is LAN-only, with no cloud relay.
2. **Transport.** A WebSocket over TLS, pinned to the key from pairing. Audio starts as raw PCM16 at 16 kHz in 20 ms frames (256 kbit/s, trivial on a LAN). Opus comes later, only if Wi-Fi measurements call for it. A small control channel carries push-to-talk down and up, the target app, and command buttons.
3. **Phone app.** **Decided:** Flutter, one codebase for iOS and Android. It has a push-to-talk button and a live transcript sent back from the Mac. The phone is only a mic and remote, with no ASR on the device, so Flutter's weak spot (native ML) doesn't matter. Things to watch:
   - mic capture through a plugin, with platform channels only where it falls short;
   - background audio rules: iOS needs the audio background mode, Android a foreground service;
   - mDNS discovery, which needs the local-network permission on iOS;
   - QR scanning for pairing.

   Until the Mac pipeline exists, the app is built against the protocol spec plus a small Python test receiver. The real receiver moves into the Rust core.
4. **Metrics.** Added latency from phone capture to the bus (target under 100 ms on the same Wi-Fi, not measured), dropout recovery, and battery drain per hour of standby.

**Status (2026-12-10):** first device test passed. Android phone (Realme RMX3031), debug build, Python test receiver with nano-q4 on the same Wi-Fi: QR pairing worked and a push-to-talk utterance came back as text. Checked by eye only; no latency, dropout or battery numbers yet. Not done: iOS, Bonjour discovery, background audio, the Mac's display name (still the fallback `Unknown_<mac address>`).

**Link latency, Mac side only (2026-12-10, measured):** `bench/phone_link.py` streams 12 FLEURS en clips (4–11 s) through the receiver at real time in 20 ms frames, over TLS on the LAN IP; the traffic never leaves the Mac, so Wi-Fi is not included. Release-to-text minus transcription time: p50 2.0 ms, max 34.5 ms. Frames arrived 20.1–20.9 ms apart at p95 (max gap 29 ms), with none lost. The two slowest overheads (26 and 34 ms) were the first two utterances, which also had slow transcription (1.3 s and 3.6 s); the run overlapped a Rust/Python benchmark on the GPU, so treat transcription times from it as contaminated (p50 204 ms against 132 ms in the uncontended parity run). Still to measure: the same on the phone over Wi-Fi. The app now shows release-to-text per utterance and logs a `cadence_metric` line; the receiver logs `phone_metric` lines. Blocked: the phone is PIN-locked and has to be unlocked by its owner.

### Meeting notetaker and transcriber

Not started; nothing here is measured or decided. A second mode next to dictation: record a meeting, transcribe it, and produce notes. Pieces it would need:
- **Capture:** the other side's audio as well as the mic. On macOS, ScreenCaptureKit (or a Core Audio process tap) for app audio such as Zoom, Meet or Teams in the browser; per-OS equivalents later.
- **Long-form transcription:** Nano already chunks long audio (35 s chunks cut at quiet points); the transcribe-at-pauses work in step 3 applies directly, so text can appear during the meeting.
- **Speakers:** diarization (who said what). No model chosen; needs a local one that runs alongside Nano.
- **Timestamps:** per segment at least; mlx-audio's Nano has word-timestamp heads, not yet ported to Rust.
- **Notes:** summary, decisions and action items from a local LLM. Model not chosen; it has to fit in memory next to the ASR model on a 16–24 GB Mac.
- **Output:** a transcript and notes file (Markdown), searchable history.

Open questions: which meeting apps to support first; how to notify participants that a meeting is being recorded (recording-consent laws vary by place); live notes during the meeting or only after; how much disk and RAM a 1-hour meeting costs.

## Repo layout

```
cadence/
  asr/        engine contract, adapters, router, registry   (step 2.1)
  host/       engine host process and socket protocol       (step 3.1)
  pipeline/   VAD, endpointer, wake word, commands          (step 3)
desktop/      Rust core + cpui UI (macOS, Windows, Linux)   (step 3)
crates/       Rust crates: cadence-nano (Nano q4 runtime + engine host)
phone/        Flutter app (iOS + Android)                    (future work)
bench/        harness (calls cadence.asr)
models.toml   installed engine manifest
```

## Decisions for the desktop prototype (2026-12-09)

- **UI:** cpui (native Rust; replaced Tauri + Svelte on 2026-12-10).
- **Global hotkey:** both modes. Hold to talk and release to send, or tap to start and tap again to stop, matching the phone app's button.
- **Mac engine during the prototype:** the Rust core spawns the Rust engine host (`target/release/cadence-engine-host`) from the repo; the Python host is still reachable for `nano-q4-python`. Dev-only paths; packaging comes later.
- **Cross-platform checks until a remote and CI exist:** `cargo check` for the Windows and Linux targets, run on the Mac, with OS-specific code behind `cfg` gates. This catches compile errors, not runtime behaviour.

## Open questions (my defaults in brackets)

1. Dictation test data: real recordings, synthetic, or both? [both, reported separately]
2. Wake phrase? ["hey cadence"]
3. ~~App shell?~~ Decided: Rust core with a cpui UI (Tauri until 2026-12-10). Mac ASR moved to the Rust engine host on 2026-12-10.
4. ~~Phone platform first?~~ Decided: Flutter for iOS and Android.
5. Default `transcript_mode` for dictation: clean or verbatim? [clean]

## Risks

- The models may have no ONNX or GGUF exports, which would leave Windows and Linux without our chosen models. Check before committing to a cross-platform default.
- Wayland restricts global hotkeys and synthetic input. Linux text insertion may need a portal or ydotool, with setup steps for the user.
- openWakeWord's pretrained weights may be licensed non-commercial. Train our own wake word, or use microWakeWord.
- Smart Turn v3 is trained on conversational turns, not dictation pauses. It may need tuning or fine-tuning on dictation clips.
- Nano has no streaming. Transcribing at pauses (step 3) gives partial text for utterances over ~7 s; shorter ones show nothing until the endpoint fires.
