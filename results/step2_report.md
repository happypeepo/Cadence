# Step 2 results: Cadence against Handy and VoiceInk

Lower is better everywhere. Offline rows compare Cadence (nano-q4, Rust host) with the better of the two models both apps can run (Parakeet v3, Whisper large-v3-turbo), both run through mlx-audio on the same clips, interleaved.

| Metric | Cadence | Handy | VoiceInk | vs Handy | vs VoiceInk | Notes |
|---|---|---|---|---|---|---|
| Error rate %: FLEURS, mean over Nano's 14 languages | 6.41 [5.67, 7.16] | 7.67 [6.91, 8.43] (whisper-turbo) | same (whisper-turbo) | win | win | n=700 clips; 95% CI |
| Error rate %: FLEURS, the 9 languages Parakeet v3 covers | 6.67 [5.72, 7.71] | 7.49 [6.53, 8.53] (whisper-turbo) | same (whisper-turbo) | win | win | n=450 clips; 95% CI; vs parakeet-v3: 10.18 [9.21, 11.15] (win) |
| Error rate %: Dictation clips, synthetic (TTS) | 22.63 [16.85, 28.93] | 28.60 [21.35, 36.41] (whisper-turbo) | same (whisper-turbo) | win | win | n=70 clips; 95% CI; vs parakeet-v3: 28.77 [22.47, 35.95] (win) |
| Error rate %: Dictation clips, real speakers | not measured | - | - | - | - | no clips yet |
| Engine compute p50 ms, FLEURS (offline, model only) | 253 | 267 (parakeet-v3, mlx-audio) | same (parakeet-v3) | tie | tie | n=450 clips all engines ran; MLX ports, not the apps' runtimes (Handy: ONNX/whisper.cpp); tie within 10% |
| End of speech to inserted text, ms p50 / p95 | not measured | not measured | not measured | not measured | not measured |  |
| Inserted-text WER % | not measured | not measured | not measured | not measured | not measured |  |
| RAM MB, phys_footprint app + helpers, median / peak | not measured | not measured | not measured | not measured | not measured |  |
| Disk MB, bundle + models | not measured | not measured | not measured | not measured | not measured |  |
| Wake word false accepts / h, miss rate | not built yet | n/a (Cadence only) | n/a (Cadence only) | n/a | n/a | not counted |
| Voice command accuracy | not built yet | n/a (Cadence only) | n/a (Cadence only) | n/a | n/a | not counted |

Measured comparisons, vs Handy: tie 1, win 3; vs VoiceInk: tie 1, win 3. Rows not measured don't count.

Offline run 2026-12-10 03:26, 1689 s wall, transcript mode `verbatim`. Other processes seen (pgrep cargo|rustc|node|tauri|swift): start ['node'], during ['cargo', 'node', 'rustc'], end ['node'].

## Offline detail: FLEURS error % by language [95% CI]

| lang | cadence | parakeet-v3 | whisper-turbo |
|---|---|---|---|
| en | 5.69 [3.26, 9.05] | 6.17 [3.74, 9.04] | 6.26 [3.98, 9.20] |
| fr | 6.63 [4.42, 9.28] | 6.48 [4.44, 8.81] | 7.91 [5.54, 10.76] |
| de | 4.19 [2.62, 5.93] | 5.12 [3.66, 6.86] | 4.19 [2.67, 6.07] |
| it | 5.06 [2.27, 9.14] | 5.14 [2.12, 9.38] | 6.07 [2.86, 10.39] |
| es | 4.37 [2.12, 7.52] | 4.53 [2.37, 7.54] | 4.13 [1.94, 7.10] |
| pt | 8.40 [4.65, 13.23] | 8.32 [4.93, 12.38] | 8.07 [4.72, 12.41] |
| el | 9.17 [6.54, 12.66] | 37.09 [33.28, 40.84] | 14.04 [11.58, 16.81] |
| nl | 6.68 [4.67, 9.07] | 8.82 [6.76, 10.89] | 7.84 [5.62, 10.46] |
| pl | 9.82 [6.40, 13.74] | 9.93 [7.00, 13.29] | 8.89 [6.09, 12.50] |
| zh (CER) | 6.65 [4.61, 9.08] | n/a | 6.29 [4.07, 8.89] |
| ja (CER) | 5.63 [3.72, 7.89] | n/a | 4.74 [3.31, 6.42] |
| ko (CER) | 2.81 [1.29, 4.88] | n/a | 3.72 [2.11, 5.70] |
| vi | 7.08 [4.47, 10.29] | n/a | 12.06 [8.63, 16.15] |
| ar | 7.54 [4.81, 10.66] | n/a | 13.16 [9.44, 17.40] |

Synthetic dictation clips by noise condition (WER %, written-form reference):

| noise | n | cadence | parakeet-v3 | whisper-turbo |
|---|---|---|---|---|
| babble 15 dB | 24 | 21.08 | 26.47 | 19.12 |
| clean | 22 | 17.93 | 15.76 | 16.30 |
| pink 10 dB | 24 | 29.12 | 44.51 | 51.65 |

Engine compute ms on the 450 FLEURS clips all engines ran (p50 / p95): cadence 253 / 534, parakeet-v3 267 / 621, whisper-turbo 1744 / 2329

## End-to-end

- `fake` (harness self-test target, not a product): 40 clips (synth,fleurs), end of speech to text p50 571 ms, p95 761 ms; release to text p50 453 ms; inserted WER 17.16 [10.28, 26.15]; timeouts 0; RAM median/peak 843 / 1264 MB; other load during run: node.
