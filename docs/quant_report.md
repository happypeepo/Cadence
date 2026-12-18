# Nano low-bit holdout results

**Offer Q3 as the compact option and keep Q4 as the default.** On the Apple M4, Q3 saved 148 MB on disk and 94 MB at idle. Its 14-language error rate rose 0.15 percentage points, with most of the net increase coming from Korean. Q2 is a candidate for an opt-in low-memory mode. Q1 is unsuitable for release.

## Quality, size and latency

Each row covers the same 700 FLEURS test clips. Lower is better in every column. The delta uses unrounded scores. These are single-run point estimates, and small differences on 50 clips per language may reflect sample variation.

| Model | Disk MB | Idle MB | Peak MB | p50 ms | p95 ms | 14-lang % | Δ vs Q4 (pp) |
|---|---:|---:|---:|---:|---:|---:|---:|
| Q4 | 367.08 | 371.33 | 673.53 | 130.52 | 212.10 | 6.42 | — |
| Q3 | 219.46 | 277.28 | 297.06 | 136.18 | 220.31 | 6.57 | +0.15 |
| Q2 | 191.41 | 250.38 | 270.37 | 143.11 | 229.86 | 7.02 | +0.60 |
| Q1 | 139.43 | 215.29 | 527.91 | 138.01 | 232.16 | 31.36 | +24.94 |

- **Q3** cut peak RSS by 56% versus Q4. Median latency rose 5.66 ms. Its validation lead over Q4 reversed on the holdout. Korean CER rose from 2.86% to 4.81%, while Japanese CER fell from 5.63% to 4.90%. Across the other 13 languages, the mean increase was only 0.01 percentage points. Keep Q4 available for Korean and test more Korean speech before a wider rollout.
- **Q2** saved another 28 MB on disk and 27 MB at peak versus Q3, at a cost of 0.45 additional percentage points of error and 6.93 ms of median latency. The largest regressions versus Q4 were Polish (+3.00 points), Greek (+1.79) and Vietnamese (+1.44). It makes sense when a deployment values the smaller footprint enough to accept those regressions.
- **Q1** had the smallest file and lowest idle RSS, but peak RSS exceeded Q2 by 258 MB. Polish WER reached 72.29% and Greek WER 60.88%. The high error rate and runtime expansion of binary weights make Q1 a research artifact.

The RSS comparison includes each winning recipe's cache settings. Q4 and Q1 used the default MLX allocator cache. A 700-clip peak depends on clip order and workload. For example, Q4 peaked at 491.19 MB on the [shorter validation set](../results/quant_baseline.json). These peaks measure the combined effects of weight compression, runtime configuration and workload.

## English holdout

WER in percent, 100 clips per row. Per-split error counts, bootstrap intervals and timings are in the [Q4](../results/public_bench.json), [Q3](../results/public_bench_q3.json), [Q2](../results/public_bench_q2.json) and [Q1](../results/public_bench_q1.json) results.

| English split | Q4 | Q3 | Q2 | Q1 |
|---|---:|---:|---:|---:|
| FLEURS English | 6.18 | 6.32 | 6.66 | 14.43 |
| LibriSpeech Clean | 1.14 | 1.11 | 1.14 | 3.25 |
| LibriSpeech Other | 2.67 | 2.90 | 3.35 | 9.54 |
| Common Voice | 7.43 | 8.62 | 8.93 | 25.93 |
| AMI | 7.37 | 7.76 | 7.48 | 13.00 |
| Earnings22 | 8.52 | 8.49 | 8.93 | 18.44 |

Common Voice was the largest English regression for every low-bit tier. Relative to Q4, WER rose by 1.19 points for Q3, 1.50 for Q2 and 18.50 for Q1. Q3 stayed within 0.03 points of Q4 on both LibriSpeech Clean and Earnings22. Q2 matched Q4 on LibriSpeech Clean but lost 0.68 points on Other. Clean read speech alone understates the trade-off.

## FLEURS by language

Percent error over 50 clips per language. Rows use WER unless marked CER.

| Language | Q4 | Q3 | Q2 | Q1 |
|---|---:|---:|---:|---:|
| English | 5.69 | 5.50 | 5.79 | 14.23 |
| French | 6.71 | 6.86 | 6.86 | 37.91 |
| German | 4.19 | 4.28 | 4.19 | 20.89 |
| Italian | 5.06 | 4.60 | 5.22 | 12.38 |
| Spanish | 4.37 | 4.53 | 4.37 | 14.08 |
| Portuguese | 8.57 | 8.32 | 7.65 | 21.88 |
| Greek | 9.33 | 9.42 | 11.12 | 60.88 |
| Dutch | 6.68 | 7.30 | 7.03 | 40.69 |
| Polish | 9.58 | 9.47 | 12.59 | 72.29 |
| Mandarin Chinese (CER) | 6.59 | 7.01 | 7.90 | 36.53 |
| Japanese (CER) | 5.63 | 4.90 | 5.51 | 14.58 |
| Korean (CER) | 2.86 | 4.81 | 3.58 | 20.92 |
| Vietnamese | 7.08 | 7.58 | 8.52 | 48.45 |
| Arabic | 7.54 | 7.42 | 7.99 | 23.28 |

## What the measurements cover

We froze the [winning recipes and SHA-256 digests](../results/quant_winners.json) before opening the test splits. The [search log](../results/quant_experiments.jsonl) covers 38 attempts, including three failed Q1 warmups. Calibration used 60 FLEURS training clips in six languages. The search used a separate 240-clip validation set. No holdout clip matched the decoded audio of any calibration or validation clip by SHA-256.

- **Multilingual test.** Each model transcribed the first 50 FLEURS test clips in each of 14 languages. The score is the unweighted mean of 14 corpus error rates. Each rate divides total edit errors by reference units. Japanese, Korean and Mandarin Chinese use characters. Other languages use words. [Raw counts and host profiles](../results/quant_holdout.json) include a fresh Q4 control. The archived Q4 figures differed slightly between the handoff and the [earlier report](../results/step1_report.md), so we measured all four models on identical inputs.
- **Public English test.** The [public benchmark](../bench/public_bench.py) uses the first 100 eligible FLEURS English examples and every third eligible example in each sorted ESB split, starting with the first and stopping at 100. Audio must be 1.5–25 seconds with a nonempty normalized reference. We reused the published [Q4 scores](../results/public_bench.json). Each cached split matched its Q4 clip count, reference word count and rounded audio duration. The earlier run did not record per-clip hashes, so agreement was checked at the split level. The 50 English clips above are included in the 100-clip FLEURS sample. No combined score double-counts them.
- **Runtime.** Apple M4 with 24 GB unified memory, release Rust host, MLX Metal, batch size one, known language and verbatim mode. A fresh host warmed up and transcribed 1.5 seconds of silence before scoring. We sampled the host process RSS every 10 ms from startup through shutdown. Idle is the reading after warmup. Peak is the highest observed reading. RSS excludes the Python driver and is not a measurement of total unified memory use. Latencies are the host's per-clip times over the 700 multilingual clips. Disk is the sum of model directory file sizes. All sizes use decimal MB.

## Checkpoint and runtime changes

All three variants start from the MLX BF16 conversion of `CohereLabs/cohere-transcribe-2.0-nano`. They strip `word_timestamp_head` and `word_boundary_head`, so they target Cadence transcription with word timestamps disabled. These are mixed-precision budget tiers. The nominal bits below average the actual stored codes over quantized weights. The second bit-cost column includes affine scales and biases but excludes unquantized tensors and sidecar files.

| Tier | Code bits per weight | Including scales and biases | Allocation |
|---|---:|---:|---|
| Q3 | 3.000 | 3.908 | Groups of 32, widened to 64 in decoder layers and second pointwise convolutions. Block error compensation in decoder layers. |
| Q2 | 2.917 | 3.399 | Two-bit early and middle feed-forward layers, three-bit late layers and attention, four-bit decoder and five-bit tied embedding. Block error compensation in encoder layers 1–9 on the two-bit feed-forward paths. |
| Q1 | 1.958 | 2.458 | Binary weights in 26 feed-forward groups. Two bits for the other 22 groups and most remaining encoder projections. Three-bit decoder and five-bit tied embedding. |

The [encoder loader](../crates/cadence-nano/src/encoder.rs) reads per-layer bit widths and group sizes from `config.quantization`, falling back to checkpoint defaults. A quantized 1×1 convolution runs as a linear projection over channels. The [decoder](../crates/cadence-nano/src/decoder.rs) uses the embedding override for both token lookup and output logits. The linked Rust MLX kernels rejected native one-bit affine input. The [checkpoint loader](../crates/cadence-nano/src/lib.rs) expands binary codes into two-bit slots once at load time, preserving the values and affine parameters. Q1's disk savings therefore exceed its runtime savings.

The single-model [host](../crates/cadence-nano/src/bin/cadence-engine-host.rs) applies the recipe's optional MLX allocator cache limit, 12 MB for Q3 and 8 MB for Q2. Q4 and Q1 keep the default. This controls reusable buffers. Total process memory can exceed the limit. In a validation control, keeping the original Q3 weights and changing only the cache limit to 4 MB preserved all seven subset scores. Peak RSS fell from 394.23 to 288.03 MB while median latency rose from 90.13 to 103.79 ms. This explains why a smaller checkpoint alone cannot account for the peak RSS improvement.

**GGUF scope.** The earlier audit of `transcribe-cpp 0.6.0` found that `TRANSCRIBE_QUANT_LINEAR_TYPES` in `transcribe-weights-util.h` rejects `Q3_K`, `Q2_K` and all `IQ*` types. Neither `llama-quantize` nor `llama-imatrix` was installed. The measurements here cover MLX only.

## Reproduce the holdout

Use this branch on Apple Silicon with the repo's Python environment, MLX 0.32.5 and mlx-audio revision `602f00a`. Keep production Q4 in `~/Library/Application Support/dev.cadence.desktop/models/nano-q4/`. The three local winners live under `models/q/best-q{3,2,1}`. The runner verifies their weight digests and recipes before starting.

```sh
export HF_HUB_DISABLE_PROGRESS_BARS=1 TQDM_DISABLE=1 HF_HUB_DOWNLOAD_TIMEOUT=300
mkdir -p logs
cargo build --release -p cadence-nano --bin cadence-engine-host >logs/holdout_build.log 2>&1
cargo test -p cadence-nano -- --nocapture >logs/quant_holdout_cargo.log 2>&1
.venv/bin/python -m bench.quant_holdout >logs/holdout.log 2>&1
```

The runner calls the public benchmark with `n=100` and reuses decoded clips across tiers. Use `--suite public` or `--suite fleurs` for a single suite. The FLEURS cache is under `data/fleurs/` and the English cache is under `data/quant/holdout/`. For the multilingual run we checked the first 50 English and 50 German source-archive clips against the Parquet stream. IDs, references and decoded audio matched for all 100. The archive loader pins FLEURS revision `70bb2e84b976b7e960aa89f1c648e09c59f894dd`.

To rebuild missing winners before running the commands above, start with the original BF16 conversion in `models/nano-bf16/`. This rebuilds from the committed recipes without repeating model selection. Keep existing winner directories intact.

```sh
export HF_HUB_DISABLE_PROGRESS_BARS=1 TQDM_DISABLE=1 HF_HUB_DOWNLOAD_TIMEOUT=300
mkdir -p logs
.venv/bin/python -m bench.quant_data >logs/holdout_data.log 2>&1
.venv/bin/python -m bench.quant_calib >logs/holdout_calib.log 2>&1
.venv/bin/python - <<'PY' >logs/holdout_rebuild.log 2>&1
import json
from bench.common import RESULTS, ROOT
from bench.quant_make import build
for winner in json.loads((RESULTS / "quant_winners.json").read_text()).values():
    target = ROOT / winner["checkpoint"]
    if not target.exists():
        build(winner["recipe"], target)
PY
```

Local weights and decoded audio stay outside Git. The Rust suite ran seven checks, including mixed-precision pointwise execution and lossless binary expansion. Five fixture-dependent checks returned early because the fixtures were absent. The host runs above exercise the selected checkpoints end to end.
