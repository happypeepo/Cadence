# Step 1: ASR on Apple Silicon, analysis

Measured on 2026-12-09 on an M4 MacBook Air (24 GB) with 50 FLEURS test clips per language. The full tables are in `results/step1_report.md`, regenerated with `uv run python -m bench.report`.

Everything here is measured unless it is marked as an estimate.

## Bottom line

**Make Nano q4 (`models/nano-q4`, our own 4-bit MLX conversion of Cohere Transcribe 2.0 Nano) the default, as a single model for all 14 languages. No router for now.**

| | Nano q4 | Nano bf16 | Phonon-2 (en) | Qwen3-ASR 8-bit (hub) |
|---|---|---|---|---|
| mean error, 14 languages | **6.39%** | 6.16% | en only | 13.96% |
| mean error, 9 European languages | **6.66%** | 6.41% | – (Phonon-2.5: 11.21%) | 16.12% |
| English WER | 5.69% | 5.69% | 6.36% | 5.50% |
| disk | **350 MB** | 897 MB | 334 MB | 964 MB |
| model RSS | **397 MB** | 936 MB | 365 MB | 1,224 MB |
| p50 / p95 latency, 7–13 s clips | **0.118 / 0.164 s** | 0.174 / 0.262 s | 0.250 / 0.296 s | 0.491 / 1.122 s |

- **Accuracy:** Nano q4 wins or ties on every language except Chinese.
- **Size and speed:** it's the smallest multilingual model, and the fastest model overall.
- **Quantization cost:** 4-bit costs 0.23 points of mean error against bf16 and nothing in English.

## Which model wins each language

Each language has 50 clips, about 900–2,500 reference words (characters for zh, ja and ko). Gaps under about 1 point are within noise; see the caveats.

| lang | best | runner-up | note |
|---|---|---|---|
| en | Qwen 5.50 | Phonon-2.5 5.60, Nano 5.69, Phonon-2.5-en 6.17, Phonon-2 6.36 | **All tied.** Paired bootstrap, 95% interval of the difference against Nano q4: Phonon-2.5 [−1.07, +0.87], Phonon-2 [−0.51, +1.70], Qwen [−1.13, +0.89] points. |
| fr de it es pt nl pl | Nano | Phonon-2.5, by 0.5–5 points | Nano is clearly ahead in nl, pl, it and de. es is close (4.21 against 4.69). |
| el | Nano 8.1 | Phonon-2.5 35.9, Qwen 54.1 | Qwen spells out letters on Greek (`Ο. Γ. Ε. Ν. …`). |
| zh | Qwen 5.27 | Nano bf16 5.99, q4 6.53 | The only language Qwen wins, by under 1.3 points of CER. Possibly noise. |
| ja ko vi ar | Nano | Qwen, 1.5–13 points behind | |

**At a matched footprint** (about 350–400 MB on disk and in RAM), the choice in English is Nano q4 or Phonon-2, and they tie. In every other language, Nano q4 has no rival in its size class: Phonon-2.5 is the same size but trails it by 4.5 points on average across the European languages, and Qwen needs 2.7 times the disk.

## Cost of 4-bit quantization

| | bf16 | q8 | q4 | q4 cost |
|---|---|---|---|---|
| Nano, mean of 14 languages | 6.16 | 6.19 | 6.39 | **+0.23** points (en: +0.00; worst: el +1.05, ja +0.41) |
| Qwen, mean of 14 languages | 13.95 | 13.96 | 30.17 | **+16.2** points. Broken. |

- **Nano q4 is safe.** It's 2.6 times smaller on disk than bf16 and 1.5 times faster at p50.
- **Our Qwen q4 conversion is not usable.**
  - One Japanese clip fell into a repetition loop until it hit the 8,192-token cap (`鉄鉄鉄…`), giving a Japanese CER of 178%.
  - Every other language lost 1–16 points as well.
  - Plain 4-bit affine quantization isn't enough for Qwen. A mixed-bit recipe (`--quant-predicate`) might fix it. Not tried.
- **Our Qwen q8 matches the published `mlx-community/Qwen3-ASR-0.6B-8bit`**: same error rate in every language and the same size, 964 MB. That's a cross-check that our conversion pipeline works.

## MLX parity against the PyTorch reference (Nano)

The reference is transformers `main`, run in fp32 on CPU with greedy decoding and `transcript_mode="verbatim"`, the same mode MLX used.

| | identical clips, after normalization | divergence: MLX scored against the reference output |
|---|---|---|
| nano-bf16 | 90–100%, 96% on average | 0.00–1.20 points |
| nano-q8 | 90–100% | 0.00–0.97 points |
| nano-q4 | 66–92% | 0.41–3.32 points (el and vi are highest) |

- **Error rates match the reference:** a mean of 6.16% for MLX bf16 against 6.18% for PyTorch, and they agree to within 0.5 points in every language (the largest gap is Vietnamese: 7.94 for MLX against 7.44 for the reference).
- **So the MLX port is faithful.** The leftover differences fit bf16 against fp32 arithmetic flipping a greedy decision now and then. That's not proven, but it's consistent with the data.
- **Upstream:** this comparison is the parity test that mlx-audio lacks, and it's worth contributing.

## Latency

Latency is the wall time of one `generate()` call on a clip after warm-up, on 7–13 s clips. These numbers are measured. Dictation utterances run 3–10 s, so latency after endpointing should be at or below them; that part is an estimate.

| | p50 | p95 | RTFx |
|---|---|---|---|
| nano-q4 | 0.118 s | 0.164 s | 86 |
| nano-q8 | 0.134 s | 0.191 s | 75 |
| nano-bf16 | 0.174 s | 0.262 s | 58 |
| phonon2-en / phonon25-en | 0.25 s | 0.30 s | 38 (32 clips only) |
| phonon25 | 0.28 s | 0.39 s | 35 |
| qwen3asr-hub8 | 0.49 s | 1.12 s | 20 |

- Nano q4 is the fastest model measured, about 2 times faster than Phonon at p50.
- Qwen is 4–7 times slower than Nano q4, and its long tail comes from autoregressive decoding over a bigger language model.
- One caveat on `qwen3asr-q4`'s latency: unit tests and a Flutter test ran on the same machine during part of that model's run. Every other model ran on a quiet machine.

## Footprint

- **Model RSS** comes from `bench.memory`: resident memory after loading the model and transcribing one clip, measured in a fresh process. On Apple Silicon it includes Metal buffers.
- **Peak Metal** is measured over the whole run, so it includes the longest clips.

| | disk | download | model RSS | peak Metal |
|---|---|---|---|---|
| nano-q4 | 350 MB | 889 MB* | 397 MB | 506 MB |
| phonon2-en | 334 MB | 334 MB | 365 MB | 916 MB |
| phonon25 | 334 MB unpacked | 155 MB archive | 394 MB | 1,479 MB |
| qwen3asr-hub8 | 964 MB | 964 MB | 1,224 MB | 2,076 MB |

\* Today, `step1.sh` converts locally from the original Hub weights. A shipped app would download a pre-converted 350 MB q4.

- Phonon-2 is 334 MB on disk, not the "about 164 MB" in the handoff. Phonon-2.5 downloads a 155 MB archive and unpacks it to 334 MB.
- Phonon's peak Metal (0.9–1.5 GB) is well above its resident weights, so its activations grow with clip length. Nano q4 peaks at 506 MB.
- Not measured yet: the Python, MLX and mlx-audio runtime on disk. Importing them adds 87 MB of RSS. Step 2 measures disk.

## Recommendation: one model, not a router

The default should be **Nano q4, alone.**

- **The router would add cost for no measured gain.** It would add Phonon-2's 334 MB of disk and 365 MB of RAM (about doubling the footprint), plus slower English (0.25 s p50 against 0.12 s), for an English difference our 50 clips can't distinguish from zero.
- **The size budget favours one model.** Nano q4 is 350 MB on disk and about 0.4 GB in RAM for all 14 languages. The router would be 684 MB on disk and about 0.76 GB.
- **What would change this:** step 2's dictation-style clips. Short utterances, names, numbers and commands are where English models are often tuned differently. If Phonon beats Nano there by more than the noise, the router is one line in `models.toml` (`router-phonon-nano`, already defined and checked with real models through the engine host).
- **Qwen3-ASR stays in the manifest for one reason: hotwords.** It's the only candidate that supports biasing toward a vocabulary, which may matter for voice commands and names. It isn't a default candidate: it's 2–5 times worse outside English and Chinese, 4–7 times slower, and about 3 times bigger.
- **Phonon CC-BY-4.0:** this needs attribution only if Phonon ships, so it doesn't apply to the recommended default.

## Caveats

1. **Normalization differs from each vendor's,** so these numbers aren't comparable with the model cards. Two effects hit all models:
   - Numerals against spelled-out numbers: "12" against "dwanaście" counts as an error.
   - Missing diacritics count as errors. For Arabic I strip harakat and tatweel before scoring, because Whisper's basic normalizer turned those combining marks into spaces and split words. That fix dropped Nano's Arabic WER from 12.6% to 7.0% and Qwen's from 25.2% to 19.9%.
2. **50 clips per language is enough to rank but not to separate gaps under about 1 point.** For example, Nano q4 beats bf16 in Vietnamese (7.08 against 7.94), which is noise. The English bootstrap intervals above show the scale.
3. **FLEURS is read speech in full sentences.** Dictation, with short utterances, commands, names and code, is untested until step 2.
4. **Not measured here:**
   - hallucination on silence or noise (the vendor reports 0.61% for Nano);
   - streaming;
   - code-switching (the vendor reports 14.9% for Nano, a weak spot);
   - word timestamps.
5. **Peak Metal for multi-language runs** depends on the longest clip in the set, so it isn't directly comparable with the English-only runs.

## Also found and fixed during step 1

- `datasets` 5.2 needs `torchcodec` to decode audio, so FLEURS is now decoded from raw bytes with soundfile.
- Streaming FLEURS held about 3 GB of parquet in RSS, which swamped the model footprint. Clips are now cached as `.npz` files, and model RSS is measured in its own process.
- Disk size for Hub models now comes from the HF cache, and Phonon-2.5 reports its unpacked checkpoint.
- Whisper's basic normalizer split Arabic words at diacritics. Harakat and tatweel are now stripped before scoring.
- `step1.sh` runs inside a function, so editing it mid-run can't corrupt the run.
