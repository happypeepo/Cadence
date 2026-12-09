# Step 2 results: Cadence against Handy, VoiceInk and Megaphone

Lower is better unless stated. Offline rows compare Cadence (nano-q4, Rust host) with the best model each app can run, on the same clips, interleaved: Parakeet v3 or Whisper large-v3-turbo for Handy and VoiceInk (mlx-audio ports), Apple SpeechAnalyzer for Megaphone (without its Foundation Models cleanup).

| Metric | Cadence | Handy | VoiceInk | Megaphone | vs Handy | vs VoiceInk | vs Megaphone | Notes |
|---|---|---|---|---|---|---|---|---|
| Languages of Nano's 14 the model covers (higher is better) | 14 | 14 | 14 | 9 | tie | tie | win | capability, not measured accuracy |
| Error rate %: FLEURS, mean over Nano's 14 languages | 6.41 [5.66, 7.17] | 7.67 [6.91, 8.43] (whisper-turbo) | 7.67 [6.91, 8.43] (whisper-turbo) | n/a (9 of 14) | win | win | n/a | Handy n=700; VoiceInk n=700; 95% CI |
| Error rate %: FLEURS, mean over the app model's own languages | see cells | 10.18 [9.26, 11.22] (parakeet-v3, 9 langs); Cadence 6.67 on the same | 10.18 [9.25, 11.25] (parakeet-v3, 9 langs); Cadence 6.67 on the same | 7.69 [5.35, 10.96] (apple-speech, 1 langs); Cadence 5.69 on the same | win | win | win | Handy n=450; VoiceInk n=450; Megaphone n=50; 95% CI |
| Error rate %: dictation clips, synthetic (TTS) | 22.63 [16.78, 29.00] | 28.77 [22.28, 35.79] (parakeet-v3) | 28.77 [22.44, 35.74] (parakeet-v3) | 42.46 [34.54, 50.87] (apple-speech) | win | win | win | Handy n=70; VoiceInk n=70; Megaphone n=70; 95% CI |
| Error rate %: dictation clips, real speakers | not measured | not measured | not measured | not measured | not measured | not measured | not measured | no clips yet |
| Engine compute p50 ms, FLEURS (offline, model only) | - | 261 (parakeet-v3); Cadence 249 on the same 450 | 261 (parakeet-v3); Cadence 249 on the same 450 | 198 (apple-speech); Cadence 109 on the same 50 | tie | tie | win | MLX/Apple runtimes, not the apps' own; tie within 10% |
| End of speech to inserted text, ms p50 / p95 | not measured | not measured | not measured | not measured | not measured | not measured | not measured |  |
| Inserted-text WER % | not measured | not measured | not measured | not measured | not measured | not measured | not measured |  |
| RAM MB, phys_footprint app + helpers, median / peak | not measured | not measured | not measured | not measured | not measured | not measured | not measured |  |
| Disk MB, bundle + models | not measured | not measured | not measured | not measured | not measured | not measured | not measured |  |
| Wake word false accepts / h, miss rate | not built yet | n/a (Cadence only) | n/a (Cadence only) | n/a (Cadence only) | n/a | n/a | n/a | not counted |
| Voice command accuracy | not built yet | n/a (Cadence only) | n/a (Cadence only) | n/a (Cadence only) | n/a | n/a | n/a | not counted |

Measured comparisons, vs Handy: tie 2, win 3; vs VoiceInk: tie 2, win 3; vs Megaphone: win 4. Rows not measured or n/a don't count.

- Offline run 2026-12-10 03:26: engines cadence, parakeet-v3, whisper-turbo; sets fleurs,synth; languages all; 1689 s. Other processes seen (pgrep cargo|rustc|node|tauri|swift): start ['node'], during ['cargo', 'node', 'rustc'], end ['node'].
- Offline run 2026-12-10 03:51: engines cadence, parakeet-v3, whisper-turbo, apple-speech; sets fleurs,synth; languages en; 173 s. Other processes seen (pgrep cargo|rustc|node|tauri|swift): start ['node'], during ['node'], end ['node'].

Transcript mode `verbatim`.

## Offline detail: FLEURS error % by language [95% CI]

| lang | cadence | apple-speech | parakeet-v3 | whisper-turbo |
|---|---|---|---|---|
| en | 5.69 [3.27, 8.81] (n=50) | 7.69 [5.22, 10.70] (n=50) | 6.17 [3.80, 9.32] (n=50) | 6.26 [3.92, 9.22] (n=50) |
| fr | 6.63 [4.44, 9.29] (n=50) | not run | 6.48 [4.44, 8.91] (n=50) | 7.91 [5.47, 10.67] (n=50) |
| de | 4.19 [2.63, 6.08] (n=50) | not run | 5.12 [3.60, 6.88] (n=50) | 4.19 [2.65, 5.93] (n=50) |
| it | 5.06 [2.35, 9.25] (n=50) | not run | 5.14 [2.10, 9.09] (n=50) | 6.07 [2.99, 10.52] (n=50) |
| es | 4.37 [2.12, 7.35] (n=50) | not run | 4.53 [2.33, 7.55] (n=50) | 4.13 [1.90, 7.19] (n=50) |
| pt | 8.40 [4.62, 13.41] (n=50) | not run | 8.32 [5.02, 12.63] (n=50) | 8.07 [4.75, 12.14] (n=50) |
| el | 9.17 [6.61, 12.39] (n=50) | n/a | 37.09 [33.33, 40.83] (n=50) | 14.04 [11.66, 16.75] (n=50) |
| nl | 6.68 [4.67, 8.98] (n=50) | n/a | 8.82 [6.94, 10.88] (n=50) | 7.84 [5.58, 10.49] (n=50) |
| pl | 9.82 [6.49, 13.97] (n=50) | n/a | 9.93 [7.00, 13.72] (n=50) | 8.89 [6.13, 12.25] (n=50) |
| zh (CER) | 6.65 [4.54, 9.11] (n=50) | not run | n/a | 6.29 [4.09, 8.74] (n=50) |
| ja (CER) | 5.63 [3.65, 7.81] (n=50) | not run | n/a | 4.74 [3.31, 6.34] (n=50) |
| ko (CER) | 2.81 [1.23, 4.77] (n=50) | not run | n/a | 3.72 [2.14, 5.92] (n=50) |
| vi | 7.08 [4.55, 10.34] (n=50) | n/a | n/a | 12.06 [8.80, 16.17] (n=50) |
| ar | 7.54 [4.66, 10.64] (n=50) | n/a | n/a | 13.16 [9.45, 17.06] (n=50) |

Synthetic dictation clips by noise condition (WER %, written-form reference):

| noise | n | cadence | apple-speech | parakeet-v3 | whisper-turbo |
|---|---|---|---|---|---|
| babble 15 dB | 24 | 21.08 | 37.75 | 26.47 | 19.12 |
| clean | 22 | 17.93 | 27.17 | 15.76 | 16.30 |
| pink 10 dB | 24 | 29.12 | 63.19 | 44.51 | 57.69 |

## End-to-end

- `fake` (harness self-test target, not a product): 40 clips (synth,fleurs), end of speech to text p50 571 ms, p95 761 ms; release to text p50 453 ms; inserted WER 17.16 [10.16, 26.49]; timeouts 0; RAM median/peak 843 / 1264 MB; other load during run: node.
