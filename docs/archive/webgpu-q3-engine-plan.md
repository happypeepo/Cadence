# Browser-native Q3 WebGPU Engine Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Run the same Q3 checkpoint the Mac app uses directly in the browser on WebGPU, with the weights staying packed at 3 bits in GPU memory.

**Architecture:** A small JavaScript and WGSL engine in `web/public/runtime/q3/` replaces ONNX Runtime for the speech model only. It streams the existing `model.safetensors` into GPU buffers in 8 MiB chunks, unpacks weights inside the matrix-multiply shader, and returns tokens to the existing worker. Rust WASM, Silero VAD, Smart Turn, dictionary and commands stay as they are.

**Tech Stack:** WebGPU, WGSL, plain ES modules, Playwright, existing Rust MLX crate for reference outputs. No new dependencies.

**Spec:** The "third approach" proposal from chat on 2026-12-16. Its requirements are restated below, with corrections from the code and checkpoint.

**Status:** Approved 2026-12-16: Q3 replaces Q4 on WebGPU after Task 8, sleep after five idle minutes, built inline in one session.

## What I checked, and what changes from the proposal

| Proposal | Finding | Effect on the plan |
|---|---|---|
| 217.4 MB of packed weights | Confirmed: 217,613,190-byte file, 1,550 tensors, 335 of them quantized. Largest tensor is 6.3 MB. | Fits default WebGPU limits. One aligned buffer region per tensor. |
| A new ~230 MB pack | The existing Hugging Face file works as is. It allows cross-site and ranged requests (tested). With tokenizer, VAD and Smart Turn: 230.3 MB. | Nothing to convert, upload or republish. |
| Encoder buffers of 25–60 MB | The first convolution alone would need about 102 MB for a 31 s clip in FP32. | Run the convolution front end in short time tiles, about 4 MB each. |
| FP16 activations | The model's normalization epsilon (2.4e-10) becomes zero in FP16. Estimated FP32 working memory is only about 45 MB. | Use FP32 everywhere. FP16 is an optional speed follow-up, only if Task 8 misses its speed target. |
| Incremental decoding, bounded cache | The browser already stops at 511 tokens. | Fixed 512-position cache, about 8 MB. |
| "Current browser Q4: unmeasured" | Still true, so there is no baseline to claim a saving against. | Measure it first, using the same method. |
| 300–440 MB active | GPU total is estimated at about 265 MB (below). ONNX Runtime for VAD and Smart Turn comes on top. | Keep the 400 MB target. Prove it by measurement. |

Estimated GPU memory for the longest segment (31 s, 388 encoder frames):

| Item | MB |
|---|---:|
| Weights, including small tensors expanded to FP32 | 220 |
| Reused encoder buffers, including attention scores | 20 |
| Convolution tile | 4 |
| Cross-attention and self-attention caches | 21 |
| **Total** | **about 265** |

## Global Constraints

- Model: `happypeepo/cohere-transcribe-2.0-nano-3bit` at revision `bdc45fc5e4f804eee15b4202ae0f999e11333f8d`, `model.safetensors` SHA-256 `26eb9715c85af4138a426fa08010ba0635a18ed835710568f6d6b343d5daa598`.
- Never create a dequantized copy of a quantized tensor, on the GPU or in JavaScript.
- FP32 arithmetic. Request no optional WebGPU features. Stay within default limits: 8 storage buffers per stage, 128 MiB per binding, 256 workgroup invocations.
- Memory target on the M4 Air: at most 400 MB steady incremental; 300 MB is a stretch goal.
- Q4 on WASM CPU stays as the fallback for browsers without WebGPU.
- Audio and text never leave the device. Model downloads stay opt-in.
- Work in a separate git worktree on branch `claude/webgpu-q3`. Claim `web/` on the agent channel first. No push or deployment without the user's approval.

## Model facts the implementer needs

- Encoder: 24 layers, width 768, 8 heads, feed-forward 2304, depthwise kernel 9. Decoder: 4 layers, width 1024, 8 query heads, 4 key/value heads, head size 128, feed-forward 3072. Vocabulary 16384, output tied to embeddings.
- Order of operations: follow `crates/cadence-nano/src/encoder.rs` and `decoder.rs`. RoPE is MLX's non-traditional form (pairs `i`, `i + d/2`), base 10000, applied after query/key normalization.
- Packing: code `i` in a row is 3 bits at bit `3*i` of a little-endian bit stream, so codes can cross `u32` boundaries. `weight = scale * code + bias`. Scales and biases are BF16; expand with `bitcast<f32>(bits << 16)`.
- Group size is 32, except 64 in decoder layers and `pointwise_conv2`. Derive it: `inputs = words * 32 / 3`, `group = inputs / scales.shape[1]`.
- `features()` in the WASM core returns valid frames only. The encoder and cross-attention therefore need no padding masks. Only the decoder prompt needs a causal mask.

## Review Focus

1. The GPU device is lost mid-dictation (sleep, driver reset): show an error and allow reload, never hang. Test in Task 6.
2. Download interrupted or a chunk corrupted: keep verified chunks, fetch only what is missing. Test in Task 3.
3. Very short segment (0.1 s, 10 mel frames) and the longest segment (31 s): both complete without invalid buffer sizes. Test in Task 5.
4. Language set to Auto: the native engine sends `<|unklang|>`, while the current browser code omits it. Q3 must match native. Test in Task 5.
5. Auto-sleep firing while recording or transcribing: it must not. Test in Task 7.

## Files

| File | Responsibility |
|---|---|
| `web/public/runtime/q3/kernels.js` | WGSL shaders and pipelines |
| `web/public/runtime/q3/weights.js` | Safetensors header, chunked verified download, GPU upload |
| `web/public/runtime/q3/encoder.js` | Tiled convolution front end and 24 encoder layers |
| `web/public/runtime/q3/decoder.js` | Prompt, caches and greedy decoding |
| `web/public/runtime/engine.js` | Choose Q3 or Q4; shared tokenizer and text decoding |
| `web/scripts/memory-probe.mjs` | Memory and latency for either backend |
| `web/tests/q3.spec.mjs` | Shader, loader and full-model browser tests |
| `crates/cadence-nano/examples/web_fixtures.rs` | Native reference outputs |

---

### Task 1: Measure the current Q4 baseline

**Files:** Create `web/scripts/memory-probe.mjs`.

**Interfaces:** Produces `node scripts/memory-probe.mjs <q4-webgpu|q4-wasm|q3-webgpu>`, printing JSON `{ backend, loadPeakMB, steadyMB, transcribePeakMB, initMs, encoderMs, decoderMs }`.

- [ ] Launch Chromium through Playwright, open the playground and record a baseline before the model loads. Find the renderer and GPU process IDs with CDP `SystemInfo.getProcessInfo`. Sum macOS `footprint` for both, sampled every 100 ms, minus the baseline.
- [ ] Run `note.wav` (4.5 s) and a 30 s clip, 11 times each. Report the median of runs 2–11.
- [ ] Run both Q4 backends. Expected: latency near the recorded WebGPU run in `browser.json` (94 ms encoder, 98 ms decoder), plus the first real memory figures.
- [ ] Commit the script and put the results in the commit message.

### Task 2: Packed 3-bit multiply, with a go/no-go gate

**Files:** Create `q3/kernels.js`, `tests/q3.spec.mjs`.

**Interfaces:** Produces `createDevice(): Promise<GPUDevice>` and `class Kernels { constructor(device); linear(pass, { weight, scales, biases, bias, x, out, rows }) }`. A tensor is `{ buffer, offset, size, shape }`.

- [ ] Write test `linear matches a CPU reference`: seeded random codes, scales and biases for shapes 768→2304 (group 32), 768→768 (group 64) and 1024→16384 (group 32), with 1, 6 and 56 rows. Assert relative error at most `1e-4`. Skip with a clear message when there is no GPU adapter.
- [ ] Run `npm run build && npx playwright test q3.spec.mjs`. Expected: fails because the module is missing.
- [ ] Implement `linear`. Per output: `sum over groups of scale * dot(codes, x) + bias * sum(x)`. Compute the per-group input sums once per row in a small first pass. Unpack 32 codes from 3 words at a time.
- [ ] Run the test in Chromium and WebKit. Expected: passes in both.
- [ ] Time all linear layers of a 24-layer encoder with 56 and 388 rows.
- [ ] **Gate:** 56 rows must take at most 140 ms on the M4 (1.5 × today's Q4 encoder). If tuning workgroup and tile sizes cannot reach it, stop and report to the user before any further work.
- [ ] Commit.

### Task 3: Stream packed weights to the GPU

**Files:** Create `q3/weights.js`, `scripts/chunks.mjs`. Modify `runtime/assets.json`, `tests/q3.spec.mjs`.

**Interfaces:** Produces `openWeights(device, asset, onProgress): Promise<Weights>`, where `weights.get(name)` returns a tensor and `weights.destroy()` frees GPU memory. The asset entry gains `chunk: 8388608` and `chunks: string[]` (26 SHA-256 values).

- [ ] `chunks.mjs` reads a local model, checks the whole-file SHA-256 above, then writes the chunk hashes.
- [ ] Write tests, serving the local model through Playwright request routing with range support:
  - `loads all tensors`: 1,550 names; `embed_tokens.weight` has shape `[16384, 96]`; GPU bytes read back match the file for three tensors, including one that crosses a chunk boundary.
  - `resumes after interruption`: abort at chunk 10, retry, and assert only chunks 10–25 are requested.
  - `rejects a corrupt chunk`: flip one byte; assert an integrity error, the bad chunk is not cached, and a retry succeeds.
- [ ] Run them. Expected: they fail.
- [ ] Implement: fetch a range, verify it, cache it under `/weights/<chunk hash>`, copy it to the GPU and release it. Align tensors to 256 bytes. Keep quantized tensors packed. Expand only the small unquantized BF16 tensors to FP32.
- [ ] Run the tests. Expected: they pass, with no more than two chunks held in JavaScript at once.
- [ ] Commit.

### Task 4: Encoder, checked against the native engine

**Files:** Create `web_fixtures.rs`, `q3/encoder.js`. Modify `q3/kernels.js`, `tests/q3.spec.mjs`.

**Interfaces:** Consumes `Kernels.linear`, `Weights.get`. Produces `class Encoder { constructor(device, kernels, weights); run(mel: Float32Array): { buffer, frames }; destroy() }`.

- [ ] `web_fixtures.rs` reads raw mel features made by the web WASM core, casts BF16 weights to FP32 and writes subsampler output, layer 0 output, final encoding, decoder memory and tokens to the ignored `fixtures/web-q3/`. Also write tokens from normal BF16 execution.
- [ ] Use six inputs: the three bundled WAVs, one German clip, one Japanese clip and a 30 s clip.
- [ ] Write test `encoder matches native`: mean absolute difference at most `1e-3` after the subsampler and layer 0, and at most `1e-2` for the final encoding (the limit in the native parity test).
- [ ] Write test `tiled front end matches untiled`: 10, 127, 128, 129 and 3100 mel frames, maximum difference `1e-5`.
- [ ] Run them. Expected: they fail.
- [ ] Add shaders for convolution, RMS normalization, RoPE, attention, gated feed-forward, depthwise convolution and batch normalization. Fold batch normalization constants at load.
- [ ] Tile the front end: start on multiples of 8 mel frames, include one extra output frame on each interior side and discard it. Each output needs mel frames `8t - 7` to `8t + 7`, so this is exact.
- [ ] Allocate working buffers once, reuse them across all 24 layers, and grow them only for a longer segment.
- [ ] Run the tests. Expected: they pass in Chromium and WebKit. Commit.

### Task 5: Decoder

**Files:** Create `q3/decoder.js`. Modify `q3/kernels.js`, `tests/q3.spec.mjs`.

**Interfaces:** Produces `class Decoder { constructor(device, kernels, weights); run(encoded, prompt: number[], limit = 511): Promise<number[]>; destroy() }`. Tokens exclude end-of-text (ID 3).

- [ ] Write test `tokens match native FP32` for all six fixtures: exact equality.
- [ ] Write test `segment length limits`: 10 and 3100 mel frames complete with no WebGPU validation error.
- [ ] Write test `auto language uses unklang`: prompt ends with token 21.
- [ ] Run them. Expected: they fail.
- [ ] Implement the 512-position self-attention cache and one cross-attention cache per segment. Pick the best token on the GPU and read back only token IDs.
- [ ] Submit four decode steps at a time and discard anything after end-of-text, so each token does not wait for a GPU readback.
- [ ] Run the tests. Expected: they pass. Commit.

### Task 6: Connect it to the playground

**Files:** Modify `runtime/engine.js`, `runtime/worker.js`, `runtime/assets.json`, `lib/useEngine.js`, `pages/playground.jsx`, `scripts/runtime.mjs`, `scripts/browser-probe.mjs`, `tests/inference.mjs`.

**Interfaces:** `load(backend, assets)` and `transcribe(engine, pcm, lang, mode)` keep their signatures and result shapes. `assets.json` becomes `{ shared, webgpu, wasm }`; `assetsFor(backend)` merges the matching groups. Backends are `webgpu` (Q3), `webgpu-q4` (temporary, tests only) and `wasm` (Q4).

- [ ] Write test `download size follows backend`: 230 MB for WebGPU, 306 MB for WASM. Cached bytes count individual Q3 chunks.
- [ ] Write test `device loss is recoverable`: destroy the device during a segment; assert the page shows an error and loads again.
- [ ] Run them. Expected: they fail.
- [ ] Wire in Q3. On that path, load the plain WASM build of ONNX Runtime (14.8 MB) instead of the WebGPU one (28.7 MB), for VAD and Smart Turn.
- [ ] Run `npm test`, `npm run e2e` and `node tests/inference.mjs`. Expected: all pass, including file, microphone, dictionary and offline reload on WebGPU.
- [ ] Commit.

### Task 7: Idle auto-sleep

**Files:** Modify `lib/useEngine.js`, `pages/playground.jsx`, `tests/q3.spec.mjs`.

**Interfaces:** Adds phase `Sleeping`. Starting a recording, sample or file from that phase reloads from cache first.

- [ ] Write test `sleeps after five idle minutes and wakes from cache` using Playwright's clock: no network requests on wake, and the next transcript is correct.
- [ ] Write test `never sleeps while active`: advance ten minutes while recording in wake-listening mode; the engine stays loaded.
- [ ] Run them. Expected: they fail.
- [ ] Implement by ending the worker, which frees all GPU and WASM memory. Keep the transcript and settings.
- [ ] Run the tests. Expected: they pass. Record wake time with the probe. Commit.

### Task 8: Prove it, then switch over

**Files:** Modify `web/README.md`, `web/public/notices.txt`, `web/public/browser.json`, and the model text in `pages/{docs,playground,benchmarks}.jsx`. Remove `webgpu-q4`.

- [ ] **Accuracy:** run the 700-clip, 14-language FLEURS set from `results/q3-700` through the browser. Pass: overall error no more than 0.30 points above native Q3 (6.57%), and no language more than 1.5 points worse.
- [ ] **Memory:** run Task 1's probe. Pass: at most 400 MB steady and 450 MB at the loading peak.
- [ ] **Speed:** pass when encoder plus decoder is no slower than Q4 WebGPU, measured in Task 1, for both clips.
- [ ] **Browsers:** Chromium and Safari on this Mac. Chrome on Windows and Firefox with WebGPU are untested until hardware is available; say so on the site.
- [ ] If a gate fails, report the numbers and keep Q4 WebGPU as the default. Do not loosen the gate.
- [ ] If all pass, remove Q4 WebGPU and its ONNX Runtime files, then update site text with measured numbers only.
- [ ] Run `npm test`, `npm run build`, `npm run e2e`. Expected: all pass. Commit.

## Not included

FP16 or subgroup shaders, Q3 on WASM CPU, word timestamps, multi-tab model sharing, and publishing the engine as a separate package.

## Decisions for the reviewer

1. **Replace or add?** Recommended: Q3 replaces Q4 on WebGPU once it passes Task 8. Q4 remains only for CPU fallback.
2. **Sleep after five idle minutes?** Recommended as the default, with no setting.
3. **Stop at the Task 2 gate?** Recommended. It tests the biggest risk, shader speed, before most of the work.

## Results (2026-12-16, M4 MacBook Air, headless Chromium)

**The memory gate fails by up to 27 MB steady, with an unexplained loading spike. The project owner reviewed these numbers and accepted the miss, so Q3 replaces Q4 on WebGPU.** The limits were not changed.

| Gate | Limit | Q3 measured | Q4 WebGPU | Result |
|---|---|---|---|---|
| Accuracy, 700 FLEURS clips | at most 6.87% overall, no language over +1.5 points | 6.576% (native Q3 6.571%), worst language +0.25 points, 658 of 700 transcripts identical to native | not run | Pass |
| Speed, encoder + decoder, 4.5 s clip | no slower than Q4 | 47 + 52 ms | 94 + 94 ms | Pass |
| Speed, encoder + decoder, 30 s clip | no slower than Q4 | 301 + 310 ms | 355 + 632 ms | Pass |
| Steady memory, Task 1 probe | 400 MB | 406–427 MB (5 runs) | 985 MB | **Fail** |
| Loading peak, Task 1 probe | 450 MB | 449–456 MB in 4 runs, 1,005 MB in one | 1,150 MB | **Fail** |

- While transcribing, Q3 peaked at 468–484 MB (4.5 s clip) and 547–562 MB (30 s clip), leaving out the 1,005 MB run's 1,043 MB on the short clip. Q4 peaked at 1,437 MB. Working buffers are freed after each recording, so the steady figure excludes them.
- GitHub's website check skips every full-model Q3 test, because it has neither the model nor the fixtures. Run them locally with `Q3_MODEL` set.
- The loading peaks above are for a cached model. A first download over a fast local link peaked at 629–698 MB.
- The 1,005 MB peak is unexplained. Similar spikes appeared in about one run in five.
- The probe was later changed to wait 15 s before its baseline and 28 s before its steady reading. On that version Q3 settles at 365–384 MB and Q4 at 898–960 MB. The gate is judged on the original timing.
- Firefox had no WebGPU adapter in these tests. Chrome on Windows is untested. WebKit runs the engine tests only, not the memory probe.
