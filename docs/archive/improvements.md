# Cadence Performance, Size & Reliability Improvements

**Audit baseline:** `main` (`1a34274`) and installed `/Applications/Cadence.app` (**254,325,986 B / 242.54 MiB**), audited on 2026-12-11 across four tracks: binary packaging, audio/ONNX hot paths, engine hosts/IPC, and desktop UI/paste/architecture.

> Every file path, line number, and byte measurement below comes from reading the current source and inspecting the packaged Mach-O binaries. Changes marked *(needs benchmark)* require running the corresponding test/benchmark suite once applied.

---

## 1. Binary Size & Packaging (`242.5 MiB` → `~40–55 MiB` `.app`)

### Current `/Applications/Cadence.app` Breakdown

| Artifact | Size | % of Bundle | Primary Composition |
|---|---:|---:|---|
| `Contents/Resources/mlx.metallib` | 182,351,120 B (173.90 MiB) | 71.70% | AOT Metal shaders (`MODULE_LIST` 159.5 MB + `REFLECTION_LIST` 19.5 MB + `FUNCTION_LIST` 3.0 MB; 55.01 MiB zlib) |
| `Contents/MacOS/cadence-desktop` | 38,432,256 B (36.65 MiB) | 15.11% | `__TEXT` 25.80 MiB (`ort` static runtime ~14+ MiB), `__LINKEDIT` 10.03 MiB (`symtab+str` 9.48 MiB, 90,384 syms) |
| `Contents/MacOS/cadence-engine-host` | 21,197,584 B (20.22 MiB) | 8.33% | `__TEXT` 15.94 MiB (`libmlx.a` 82%, `tokenizers` 7.4%), `__LINKEDIT` 3.76 MiB (`symtab+str` 3.47 MiB) |
| `Contents/MacOS/cadence-gguf-host` | 10,265,168 B (9.79 MiB) | 4.04% | `__DATA.__ggml_metallib` 5.47 MiB + `__TEXT` 3.53 MiB + `__LINKEDIT` 0.73 MiB (`symtab+str` 0.64 MiB) |
| `Contents/Resources/icon.icns` | 1,692,759 B (1.61 MiB) | 0.67% | Unquantized noisy dark RGBA PNGs (`ic10` 973 KB) + duplicated 512px/256px chunks |
| `Contents/MacOS/cadence-apple-host` | 379,376 B (0.36 MiB) | 0.15% | `__TEXT` 144 KB + `__LINKEDIT` 194 KB (`symtab+str` 154 KB — 52.5% of file) |

### Size Optimizations (Ranked)

1. **Switch `mlx-rs` from AOT shaders to `metal-jit` (~160–170 MiB saved `.app`, ~50 MiB `.dmg`)**
   - **Where:** `crates/cadence-nano/Cargo.toml:9`, `desktop/scripts/release.sh:22-31`.
   - **Cause:** `mlx-rs = "0.34"` defaults to `["accelerate", "metal"]`, compiling every AOT Metal kernel/dtype permutation into a `173.9 MiB` metallib.
   - **Fix:** Enable `mlx-rs = { version = "0.34", features = ["metal-jit"] }` so MLX ships only minimal core kernels and compiles op kernels via macOS's Metal compiler (cached by the OS). Export `MLX_RS_METAL_PATH` explicitly in `desktop/scripts/release.sh` so `find` never picks up a stale non-JIT `~/.mlx` build.
   - **Verify:** Benchmark first-utterance cold JIT latency vs. warm latency and startup health-check budget *(needs benchmark)*.

2. **Add `[profile.release]` to workspace `Cargo.toml` + strip Swift host (~17–20 MiB saved across all 3 OSes)**
   - **Where:** `Cargo.toml`, `desktop/scripts/release.sh:32-33`.
   - **Cause:** Workspace `Cargo.toml` defines zero `[profile.release]` options. Unstripped `LC_SYMTAB` symbol/string tables alone waste **13.7 MiB** across the four binaries (`9.48 + 3.47 + 0.64 + 0.15 MiB`), plus `__eh_frame`/`__gcc_except_tab` unwind tables (`0` `catch_unwind` calls exist in Rust code).
   - **Fix:** Add to root `Cargo.toml`:
     ```toml
     [profile.release]
     strip = "symbols"
     lto = "thin"
     codegen-units = 1
     panic = "abort"
     ```
     And run `strip -x` on `cadence-apple-host` before `codesign` in `desktop/scripts/release.sh`.

3. **Stop bundling `cadence-gguf-host` on Apple Silicon — OR evaluate GGUF+Metal replacing MLX**
   - **Where:** `desktop/scripts/release.sh:18-20`, `desktop/src/engine.rs:80`, `crates/cadence-gguf/Cargo.toml:18-19`, `desktop/src/view.rs:45`.
   - **Cause:** `cadence-gguf-host` (`9.79 MiB`, including `5.47 MiB` embedded `__ggml_metallib`) is bundled on macOS even though `Settings::default()` never picks it on Apple Silicon (`view.rs:45` also mislabels it `"nano (cpu)"`).
   - **Option A (drop GGUF on Apple Silicon):** Gate `cadence-gguf-host` out of `aarch64-apple-darwin` in `release.sh` and set `"gguf" => !cfg!(all(target_os = "macos", target_arch = "aarch64"))` in `engine.rs:80` (**saves `9.8 MiB`** immediately).
   - **Option B (strategic alternative):** Benchmark `cadence-gguf-host` with **Metal** enabled on Apple Silicon. Since the entire GGUF+Metal host is `9.8 MiB` total (vs. `194 MiB` AOT MLX or ~20–25 MiB JIT MLX), matching MLX latency/WER would let Cadence standardize on one Rust engine host across macOS/Windows/Linux and drop C++/MLX builds (~184 MiB net vs. baseline) *(needs benchmark)*.

4. **Switch `ureq` from `rustls`/`aws-lc-sys` to `native-tls` (~1.6–2.2 MiB saved + faster builds)**
   - **Where:** `desktop/Cargo.toml:22-24`, `desktop/src/engine.rs:196-201`.
   - **Cause:** `ureq = "3"` enables `rustls` + `aws-lc-rs` + `aws-lc-sys` (`>=1.46 MiB` of `__text` including post-quantum primitives `_mlkem*`, `_mldsa*`) just to download pinned model URLs, even though `ort` already pulls `native-tls`.
   - **Fix:** Use `ureq = { version = "3", default-features = false, features = ["native-tls"] }` (on Linux, confirm `libssl-dev` in CI and `libssl3` in `desktop/packager.toml`).

5. **Quantize & deduplicate desktop icons (~1.2–1.4 MiB saved)**
   - **Where:** `desktop/icons/icon.{icns,png,ico}`, `apple/AppIcon.icns`.
   - **Cause:** `icon.png` contains 20,998 unique colors from dark-background gradient noise, and `icon.icns` stores duplicate `512px` (`ic09`/`ic14`, 551 KB) and `256px` (`ic08`/`ic13`, 140 KB) PNG chunks.
   - **Fix:** Re-save clean quantized palette/indexed PNGs (`pngquant` + `oxipng -o max --strip all`) before running `iconutil`.

6. **Switch DMG format `UDZO` → `ULFO`/`ULMO` (~10–25% smaller DMG download)**
   - **Where:** `desktop/scripts/release.sh`.
   - **Fix:** Since `desktop/packager.toml:16` sets `minimum-system-version = "13.0"`, LZFSE (`-format ULFO`) or LZMA (`-format ULMO`) compresses Mach-O bundles markedly better than zlib (`UDZO`).

7. **Drop unused Cargo features & minor deps (faster builds; optional `tokenizers` trim)**
   - **Where:** `desktop/Cargo.toml:24, 30`, `crates/cadence-nano/Cargo.toml:12`.
   - Remove unused `ort` features `"ndarray"` (0 usages in `desktop/`) and `"copy-dylibs"` (no-op with static `libonnxruntime.a` on macOS/Linux; check Windows archive first).
   - Remove unused `objc2-app-kit` feature `"NSRunningApplication"` (`desktop/Cargo.toml:30`).
   - *(Low priority)* `crates/cadence-nano` pulls `tokenizers` + `fancy-regex` (~1.07 MiB `__text`) solely to encode 5 static prompt tokens and decode token IDs in `model.rs:60-85`.

8. *(Larger effort)* **Minimal ORT build or pure-Rust ONNX runner (~10–16 MiB saved)**
   - Static `libonnxruntime.a` (`80 MB` archive) contributes ~16–18 MiB stripped inside `cadence-desktop` solely to run 5 small CPU models. A custom `--minimal_build` / `--include_ops_by_model` ORT build (via `ORT_LIB_LOCATION`) or migrating to a lightweight pure-Rust runtime (`tract-onnx` / `burn`) cuts ORT footprint by ~60–75% *(needs parity & latency benchmark)*.

---

## 2. Latency & Inference Speed

### Paste & Main-Thread UI Latency (`desktop/src/insert.rs`)

1. **Eliminate `100 ms–4.0 s` macOS UI freezes caused by `Enigo::drop()`**
   - **Where:** `desktop/src/insert.rs:46-55, 79-94, 103-136` (verified in `enigo-0.6.1/src/macos/macos_impl.rs:920-928`).
   - **Cause:** On macOS, `Enigo::drop()` synchronously sleeps **`20 ms × posted_event_count`** on the calling (main UI) thread. Constructing and dropping a fresh `Enigo` per paste sleeps **~80–100 ms**; `DeleteThat` / `SelectLastSentence` / `CapitalizeThat` post `2 × chars().count()` CGEvents, freezing the main thread for **~2.0 s** (50 chars) to **~4.0 s** (100 chars). Every `Key::Unicode` also scans 128 keycodes × 2 modifiers (`256 × UCKeyTranslate`) without early exit.
   - **Fix:** Reuse one persistent `Enigo` instance on the main thread, or post `CGEvent` directly on macOS (like `apple/Sources/CadenceCore/Paste.swift:22-28`, caching layout keycodes until input source change).

### `cadence-nano` MLX GPU Latency (`crates/cadence-nano/`)

2. **Add `{"op": "warm"}` RPC triggered on PTT press / wake word (`~234 ms → ~114 ms` post-idle)**
   - **Where:** `crates/cadence-nano/src/bin/cadence-engine-host.rs:112-125`, `desktop/src/lib.rs:524-545`.
   - **Cause:** Apple Silicon GPUs down-clock after ~8 s idle, making the first utterance **~2× slower** (`234 ms` vs `114 ms` p50). `examples/idle.rs:50-55` already demonstrated that a ~15 ms bf16 matmul pre-warm removes the gap.
   - **Fix:** Expose a non-transcribing `warm` op in `cadence-engine-host` and fire it asynchronously when PTT starts or the wake word triggers—ramping GPU clocks *while* the user speaks.

3. **Pipeline decoding with `async_eval` instead of synchronous per-token `item_exact()`**
   - **Where:** `crates/cadence-nano/src/model.rs:110-118`, `crates/cadence-nano/src/decoder.rs:83-85`.
   - **Cause:** Every decode token uploads `Array::from_slice` and calls `argmax_axis(...).item_exact::<u32>()`, creating a full CPU↔GPU stall between steps.
   - **Fix:** Change `Decoder::step` to accept an on-device `ids: &Array`, schedule `mlx_rs::transforms::async_eval([&next_tok])?` for step `t+1` before reading `prev_tok.item_exact::<u32>()`.

4. **Replace per-token `HashMap<String, Array>` lookups & `format!()` allocs with typed structs**
   - **Where:** `crates/cadence-nano/src/encoder.rs:44-95, 168-215`, `crates/cadence-nano/src/decoder.rs:63, 88-152`.
   - **Cause:** ~60+ `format!()` `String` allocations and `HashMap` hashes per layer per token.
   - **Fix:** Resolve all `Linear`/`Conv1d`/`EncoderLayer`/`DecoderLayer` weights once during `load()` and drop the `HashMap`.

5. **Encoder barriers, BatchNorm folding, redundant `prefix_mask`, and kernel fusion**
   - **Where:** `crates/cadence-nano/src/encoder.rs:102-117, 134-161, 170, 206-214`, `model.rs:106-107`, `frontend.rs:77, 84`.
   - Replace per-layer synchronous `x.eval()?` (`encoder.rs:139`) with `async_eval([&x])?`.
   - Pre-fold eval-mode BatchNorm (`alpha = weight * rsqrt(var + eps)`, `beta = bias - mean * alpha`) once at load.
   - Reuse `prefix_mask` across `stride = 1` conv layers (layers 3 and 6), reuse the encoder's `valid` mask in `model.rs:106-107`, skip SDPA mask when `length == t`, and hoist constant `scalar(0.5)`.
   - Compile fused helpers (`swiglu`, `glu_masked`, `bn_silu`) via shapeless `mlx::compile`.
   - Bound Metal allocator cache in `cadence-engine-host` (`mlx_rs::memory::set_cache_limit`) and call `clear_cache()` after idle periods to stabilize RSS.

### `cadence-gguf` Latency, Memory & Correctness (`crates/cadence-gguf/`)

6. **Fix F32 KV cache, uncapped `n_ctx` reallocations, E-core thread spill & `<320`-sample error**
   - **Where:** `crates/cadence-gguf/src/bin/cadence-gguf-host.rs:130-132, 201-207`, `crates/cadence-gguf/Cargo.toml:16-21`.
   - **Cause (verified in `transcribe-cpp-sys` `cohere_v2/model.cpp`):**
     - `SessionOptions::default()` uses `KvType::Auto`, which allocates **F32** KV caches (`cohere_v2/model.cpp:586`), doubling KV RAM and attention bandwidth.
     - `n_ctx: 0` defaults to full 4096 context and **reallocates + zeroes** the entire KV buffer on every duration change (`ensure_cache`).
     - `n_threads: 0` defaults to `min(hardware_concurrency, 8)`, spilling onto Apple Silicon E-cores / x86 hyperthreads while capping >8-core CPUs at 8.
     - `cohere_v2` frontend fails with `TRANSCRIBE_ERR_INVALID_ARG` when `audio.len() < 320` (<20 ms tail segments).
   - **Fix:** Use `model.session_with(&SessionOptions { kv_type: KvType::F16, n_ctx: 1024, n_threads: perf_cores })` *(verify WER parity on FLEURS)*, short-circuit `audio.len() < 320` to empty text, and expose `vulkan`/`cuda` Cargo features in `crates/cadence-gguf/Cargo.toml` for Windows/Linux GPUs.

### IPC Layer (`desktop/src/engine.rs` & All 3 Hosts)

7. **Windows `TCP_NODELAY`, coalesced headers, zero-copy PCM, timeouts & payload caps**
   - **Where:** `desktop/src/engine.rs:356-418`, `cadence-engine-host.rs:57-98`, `cadence-gguf-host.rs:85-168`, `apple/Sources/cadence-apple-host/main.swift:122-206`.
   - Set `stream.set_nodelay(true)` under `#[cfg(windows)]` on client and server (eliminates Nagle/Delayed-ACK stalls up to 40–200 ms/RPC).
   - Coalesce 4-byte length + JSON header writes (or `write_vectored` + `BufReader`), use typed `#[derive(Serialize, Deserialize)]` header structs, and pass little-endian `&[f32]` slices directly as `&[u8]` without full-clip intermediate `Vec<u8>`/`Data`/`[Float]` copies.
   - Add read/write socket timeouts (preventing deadlock in `retire_slot`/`EngineHost::drop` if a host hangs), enforce `MAX_HEADER` + `payload_bytes` cap (e.g. `64 MB`) on client and hosts, and handle `EINTR` in `main.swift`.

### `cadence-apple-host` (`apple/Sources/`)

8. **Cache XPC calls, pre-warm audio format, replace 5 ms/300 ms sleep loop & fix Swift 6 Sendable**
   - **Where:** `apple/Sources/cadence-apple-host/main.swift:25-34, 72-79, 107, 131-150`, `apple/Sources/CadenceCore/Dictation.swift:15-29, 50-64, 168-237`.
   - Cache `supportedLocales`, resolved `language -> Locale`, `status`, and `AVAudioConverter`, and pre-warm `formats[id]` at startup.
   - Replace the 5 ms `Task.sleep` loop in `Collected.waitBriefly()` (which burns the full **300 ms** on silence) with a `CheckedContinuation` + timeout race.
   - Fix `nonisolated(unsafe)` / `Sendable` captures and detached `--install` progress thread so `--strict-concurrency` compiles without warnings or leaked threads.

---

## 3. Idle CPU, Battery, Memory & Audio / ONNX Hot Paths

1. **Tame 5 busy-spinning ONNX thread pools (~40–60 OS threads in standby)**
   - **Where:** `desktop/src/lib.rs:53`, `desktop/src/vad.rs:177, 395`, `desktop/src/wakeword.rs:154-160`.
   - **Cause:** Default `Session::builder` leaves `intra_threads = 0` (~core count per session × 5 sessions) with `allow_spinning = 1`, waking and busy-spinning dozens of worker threads every 80 ms on sub-millisecond models.
   - **Fix:** Configure `.with_intra_threads(1)?.with_inter_threads(1)?.with_parallel_execution(false)?.with_intra_op_spinning(false)?.with_inter_op_spinning(false)?` on `SileroVad`, `mel_session`, `emb_session`, and `cls_session` (0 worker threads), and `.with_intra_threads(2)?.with_inter_threads(1)?` + spinning off on `SmartTurn`.

2. **Eliminate `66.7×/s` `malloc`s on the CPAL real-time audio callback & optimize `AudioBus` standby**
   - **Where:** `desktop/src/capture.rs:84-102, 247-277, 353, 472-490`, `desktop/src/lib.rs:377-397, 883-923`.
   - Replace `std::mem::take` (`capture.rs:353, 474`, which resets `raw` capacity to 0 so the RT callback reallocates 67×/sec) with `raw_scratch.clear(); std::mem::swap(...)`. Fast-path mono `f32` (`extend_from_slice`).
   - Replace `latest_rms: Mutex<f32>` with `AtomicU32` (`f32::to_bits`), replace `want_device.1` lock check with `AtomicBool`, reuse `in_buf`/`out_buf` via `process_into_buffer` in `StreamResampler::push`, and skip redundant resets / duplicate concurrent CPAL capture when PTT pauses standby.
   - In `WakeWordDetector` (`wakeword.rs:90-99, 169-292`), store reusable flat arrays + `TensorRef::from_array_view` (fixing 37.5 allocs/sec), initialize `left_context` cleanly so ORT's memory planner sees constant `[1, 1760]` shape (check step-0 training parity), skip `cls_session` during active cooldown (`cooldown > 0`), and optionally bypass `emb_session`+`cls_session` during sustained silence (`<-55 dBFS`).

3. **Sparse `whisper_mel_80` (~30× less mel work) & single silence-frame FFT shortcut**
   - **Where:** `desktop/src/vad.rs:280-349`.
   - Store `(start_bin, end_bin)` non-zero ranges per Slaney mel row (~95% zeros skipped).
   - Compute mean/variance directly from `&audio_16k[tail..]` and compute the leading zero-padded silence frame once instead of running up to ~600 identical FFTs on short utterances; reuse buffers on `SmartTurn` (removes `1.29 MB` transient allocs/call).

4. **Eliminate `O(N² log N)` per-frame RMS sorting**
   - **Where:** `desktop/src/segment.rs:37-79`, `desktop/src/capture.rs:176-185, 417`.
   - Both `Segmenter::push` and `QuietTracker::is_quiet` clone + full-sort the entire RMS vector every 20 ms frame (`QuietTracker` does so while holding the `LiveState` lock). Switch to an incremental two-heap p90 or reusable-scratch `select_nth_unstable_by` outside the lock.

5. **Stop 20 Hz full CPU repaints of `Window::MAIN` & redundant tray updates**
   - **Where:** `desktop/src/lib.rs:492-501, 727-763`, `desktop/src/view.rs:86-87, 143-336`, `crates/cadence-notch/src/lib.rs:254, 298-312`.
   - Calling `waker.wake()` at 20 Hz forces `cpui` to CPU-rasterize the full 520×660 `Window::MAIN` on macOS even though only `Notch` shows `indicator_level`. Drive `Notch` meters from a main-thread timer (or only wake `cpui` when the floating pill is open off-macOS), move `sync_tray_and_pill(app)` outside the per-`Msg` loop in `update()`, and cache last `(tooltip, title)`.
   - In `view.rs`: precompute static `wordmark()` geometry once in `OnceLock` (removes ~693 linear `Vec::contains` scans/frame), delete the no-op `split(' ').collect().join(" ")` on `L86-87`, and use static slices for dropdown option labels.
   - In `cadence-notch`: fix the `1.5 px` bar vertical misalignment (`L254`), store `band_mid_y`, snap `level` to `0.0` below `1e-3`, and skip `setFrame` calls when bar heights are unchanged.

---

## 4. Bugs, Reliability Gaps & Dead Code

### High-Impact Bugs & Races Found

| Issue | Where | Impact & Fix |
|---|---|---|
| **Smart Turn 88.6% pause cutoffs** | `desktop/src/vad.rs:41-51, 103-161, 458-490` | `min_silence_ms: 300` fires at 320 ms (cutting 400 ms pauses before speech resumes), `turn_threshold: 0.5` is too permissive for dictation, and `full_utterance_audio` passes untrimmed silence + prior turns. Raise defaults (`500–600 ms`, `0.85–0.90`), slice `[speech_start..]` trimmed to ~200 ms tail, and add 2-frame (64 ms) VAD debounce *(needs `endpoint_bench` re-run)*. |
| **Standby segmenter 200 ms offset & wake-tail cutoff** | `desktop/src/lib.rs:907-931, 957-999` | `audio` includes `PRE_ROLL_KEEP` (`3200` samples = 200 ms) that `segmenter` never sees, shifting every cut 200 ms early (mid-word); feeding wake-tail into `endpointer` can trigger `SpeechEnded` before dictation starts. Feed pre-roll to `segmenter`, don't feed wake tail into `endpointer`, and drain stale `rx` chunks after `finish_hands_free`. |
| **Bare `"F"` accepted as global hotkey** | `desktop/src/hotkey.rs:54` | `!key.starts_with('F')` matches plain letter `F`, hijacking normal typing. Check `F1..F12` properly (`key.len() > 1`). |
| **`stop_standby()` main-thread block & race** | `desktop/src/lib.rs:154-161, 345-407, 626-643` | Dropping `StandbyHandle` joins `AudioBus` (sleeping up to 2 s on device backoff) on the main thread; disabling `wake_word` mid-utterance leaves UI stuck in `Recording`; rapid toggles spawn duplicate ORT pipelines. Join on a worker thread, add a `standby_gen` token, reset active indicator state on stop, and sync mic/lang on `StandbyStarted`. |
| **Meter thread accumulation & detached threads** | `desktop/src/lib.rs:482-501, 595-598, 708-711` | Toggling dictation within 50 ms leaks extra 20 Hz meter threads; each paste/notch toast spawns a detached OS thread (and loses pending clipboard restore on quit). Use per-session stop tokens or one persistent timer worker. |
| **Swap `A -> B -> C` UI desync** | `desktop/src/lib.rs:306-343, 658-684` | If `C` fails after `B` already entered `manager.swap()`, `Msg::Engine` reverts UI state to `A` while `EngineManager` holds `B`. Also `L310-312` disables wake standby during active hot-swap unnecessarily. |
| **Host `SIGPIPE` crash & `restart()` stampede** | `desktop/src/engine.rs:336-341, 484, 517-549`, `lib.rs:782-791` | Closing host stdout reader after `READY` causes `SIGPIPE` if anything prints later; concurrent callers on `Died` call `restart()` twice; `self.retiring` `JoinHandle`s accumulate unboundedly; `apple_speech_available()` forks `sw_vers` (use `sysctlbyname`); `download_verified()` skips HTTP keep-alive and `BufWriter`. Use Windows Job Objects (`KILL_ON_JOB_CLOSE`) for `cadence-gguf-host`. |
| **Non-text clipboard wipe & Linux X11 drops** | `desktop/src/insert.rs:35-69, 105-127`, `lib.rs:589` | `clipboard.clear()` wipes images/files 300 ms after paste; dropping `arboard::Clipboard` loses X11 selection ownership; `enigo` leaks held `Alt` on Windows/Linux; `chars().count()` over-deletes combining accents/emoji; `Undo` leaves `last_inserted` stale. Port `NSPasteboardItem` + `changeCount` from `Paste.swift` and keep a persistent `Clipboard`. |
| **Repeated `models.toml` disk reads & RAM double** | `desktop/src/lib.rs:70-90, 207-210, 802-841` | `paths()` / `runnable_engines()` re-parse `models.toml` 3×; `run_utterance()` keeps both `LiveState.audio_16k` and `streamed`; `Cadence::new()` doesn't validate saved `settings.engine` against `self.engines`. |

### Dead & Duplicated Code to Prune

- **`apple/Sources/Cadence/` & unused `CadenceCore` (~1,185 LOC + assets):** Standalone SwiftUI app (`Apple` prototype) superseded by `desktop/`. Production builds only compile `apple/Sources/cadence-apple-host` + `AppleSpeech` in `Dictation.swift` (~350 LOC). Once `Paste.swift`'s `NSPasteboardItem` restore is ported to `desktop/src/insert.rs`, the rest of `apple/` and `bench/swift_app.py` can be archived/removed.
- **Duplicate `language_name()` table:** Identical 14-language match in `desktop/src/view.rs:33-39` and `desktop/src/commands.rs:58-76`.
- **Duplicate helpers & dead `pub` APIs:** `insert::paste()` vs. `send_combo()`, `EngineManager::start()` vs. `swap()` (identical bodies), `Notch::new()`, `Notch::phase()`, `Segmenter::last_cut()`, `Recording::rms()`, stale Tauri/pre-pill comments.

---

## 5. Suggested Rollout Order

1. **Zero-risk Packaging & Cleanup Batch:** Add workspace `[profile.release]` + Swift `strip -x` + `ULFO` DMG + quantized icons + drop unused Cargo features (`~20 MiB` saved on all platforms, faster builds) + fix bare `"F"` hotkey and stale comments.
2. **Standby Battery, Memory & Stability Batch:** `ort` single-thread + spin-off (`vad.rs`, `wakeword.rs`), CPAL `std::mem::swap` scratch buffer, wakeword buffer reuse + cooldown skip, fix standby pre-roll/stop races + meter thread leak, `EngineManager` stdout drain + timeouts + `TCP_NODELAY` + `cadence-gguf` `KvType::F16` / `n_ctx: 1024` / `<320` guard.
3. **UX Snappiness Batch:** Persistent `Enigo` / direct `CGEvent` + `NSPasteboardItem` restore (`insert.rs`), stop 20 Hz `Window::MAIN` redraws on macOS, cache `wordmark()` & `paths()`, and tune `vad.rs` Smart Turn thresholds (verify via `endpoint_bench`).
4. **MLX & Size Leap Batch *(needs benchmark)*:** `cadence-nano` `warm` RPC + `async_eval` decode pipelining + typed weights; evaluate `mlx-rs` `metal-jit` (and optionally GGUF+Metal on Apple Silicon) for the `~160–184 MiB` bundle reduction.
