# Step 1 results

## Error rate (%) by language

WER, except CER for ja, ko, zh. `n` = clips per language.

| lang | n | nano-bf16 | nano-q4 | nano-q8 | phonon2-en | phonon25 | phonon25-en | qwen3asr-bf16 | qwen3asr-hub8 | qwen3asr-q4 | qwen3asr-q8 | reference |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| en | 50 | 5.69 | 5.69 | 5.69 | 6.36 | 5.60 | 6.17 | 5.50 | 5.50 | 6.45 | 5.50 | 5.60 |
| fr | 50 | 6.41 | 6.63 | 6.48 | - | 8.29 | - | 9.95 | 9.34 | 13.34 | 9.34 | 6.41 |
| de | 50 | 4.28 | 4.19 | 4.28 | - | 5.70 | - | 6.38 | 6.29 | 9.06 | 6.29 | 4.28 |
| it | 50 | 4.91 | 5.06 | 4.91 | - | 7.01 | - | 8.49 | 8.18 | 9.97 | 8.18 | 4.91 |
| es | 50 | 4.21 | 4.37 | 4.21 | - | 4.69 | - | 5.42 | 5.26 | 7.28 | 5.26 | 4.21 |
| pt | 50 | 8.40 | 8.57 | 8.40 | - | 9.73 | - | 10.82 | 11.06 | 13.48 | 11.06 | 8.40 |
| el | 50 | 8.12 | 9.17 | 8.04 | - | 35.88 | - | 54.14 | 54.38 | 67.86 | 54.38 | 8.12 |
| nl | 50 | 6.59 | 6.59 | 6.77 | - | 11.75 | - | 15.23 | 15.49 | 20.84 | 15.49 | 6.59 |
| pl | 50 | 9.12 | 9.70 | 9.24 | - | 12.24 | - | 29.68 | 29.56 | 40.18 | 29.56 | 9.35 |
| zh | 50 | 5.99 | 6.53 | 5.87 | - | - | - | 5.27 | 5.27 | 5.39 | 5.27 | 6.05 |
| ja | 50 | 5.14 | 5.55 | 5.63 | - | - | - | 9.72 | 9.80 | 178.37 | 9.80 | 5.55 |
| ko | 50 | 2.50 | 2.86 | 2.72 | - | - | - | 3.99 | 4.13 | 5.44 | 4.13 | 2.81 |
| vi | 50 | 7.94 | 7.08 | 7.51 | - | - | - | 10.83 | 11.26 | 16.90 | 11.26 | 7.44 |
| ar | 50 | 6.97 | 7.42 | 6.97 | - | - | - | 19.91 | 19.91 | 27.78 | 19.91 | 6.86 |

## MLX parity against the PyTorch reference (Nano)

Exact = share of clips whose normalized MLX text equals the reference's. Divergence = error rate of MLX output scored against the reference output.

| lang | nano-bf16 exact | nano-bf16 diverg. | nano-q4 exact | nano-q4 diverg. | nano-q8 exact | nano-q8 diverg. |
|---|---|---|---|---|---|---|
| en | 96% | 0.19 | 92% | 0.47 | 96% | 0.19 |
| fr | 98% | 0.07 | 88% | 0.45 | 96% | 0.15 |
| de | 94% | 0.67 | 86% | 1.52 | 94% | 0.67 |
| it | 96% | 0.15 | 86% | 0.83 | 96% | 0.15 |
| es | 94% | 0.40 | 90% | 0.64 | 94% | 0.40 |
| pt | 100% | 0.00 | 92% | 0.41 | 100% | 0.00 |
| el | 94% | 0.89 | 66% | 3.32 | 92% | 0.97 |
| nl | 98% | 0.27 | 82% | 1.24 | 96% | 0.62 |
| pl | 96% | 0.34 | 76% | 2.15 | 94% | 0.45 |
| zh | 96% | 0.12 | 80% | 0.97 | 92% | 0.30 |
| ja | 94% | 0.77 | 88% | 0.57 | 96% | 0.29 |
| ko | 94% | 0.36 | 80% | 0.63 | 94% | 0.14 |
| vi | 90% | 1.20 | 68% | 2.05 | 90% | 0.92 |
| ar | 98% | 0.11 | 82% | 1.10 | 98% | 0.11 |

## Runtime (M4 Air, 24 GB)

Disk = weights the runtime loads; download = Hub repo size (Phonon-2.5 downloads a compressed archive). Model RSS = resident memory added by loading the model and transcribing one clip, measured in a fresh process (`bench.memory`); on Apple Silicon it includes the model's Metal buffers. Peak Metal covers the whole run, including the longest clips. Latency is wall time per clip after one warm-up call. `~10s` = clips of 7–13 s.

| variant | disk MB | download MB | load s | model RSS MB | peak Metal MB | p50 s | p95 s | p50 ~10s | p95 ~10s | n ~10s | RTFx |
|---|---|---|---|---|---|---|---|---|---|---|---|
| nano-bf16 | 897 | - | 4.55 | 936 | 1047 | 0.187 | 0.332 | 0.174 | 0.262 | 406 | 57.5 |
| nano-q4 | 350 | - | 1.69 | 397 | 506 | 0.125 | 0.209 | 0.118 | 0.164 | 406 | 86.4 |
| nano-q8 | 540 | - | 4.32 | 588 | 699 | 0.144 | 0.253 | 0.134 | 0.191 | 406 | 74.8 |
| phonon2-en | 334 | 334 | 0.55 | 365 | 916 | 0.242 | 0.411 | 0.250 | 0.296 | 32 | 38.6 |
| phonon25 | 334 | 155 | 0.71 | 394 | 1479 | 0.299 | 0.600 | 0.282 | 0.388 | 258 | 34.5 |
| phonon25-en | 334 | 156 | 0.53 | 391 | 916 | 0.247 | 0.361 | 0.253 | 0.298 | 32 | 38.4 |
| qwen3asr-bf16 | 1497 | - | 5.13 | 1753 | 2609 | 0.791 | 1.997 | 0.735 | 1.842 | 406 | 12.7 |
| qwen3asr-hub8 | 964 | 964 | 7.06 | 1224 | 2076 | 0.527 | 1.249 | 0.491 | 1.122 | 406 | 19.6 |
| qwen3asr-q4 | 680 | - | 7.12 | 937 | 1970 | 0.602 | 1.420 | 0.553 | 1.243 | 406 | 13.9 |
| qwen3asr-q8 | 964 | - | 4.47 | 1221 | 2076 | 0.632 | 1.530 | 0.570 | 1.305 | 406 | 16.2 |
