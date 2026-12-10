# Step 2 results: Cadence scorecard

Lower is better unless stated. Offline rows compare Cadence (nano-q4, Rust host) with the better of Parakeet v3 and Whisper large-v3-turbo (mlx-audio ports) on the same clips, interleaved. No other app is compared end to end.

| Metric | Cadence | Best other open model | vs Best other open model | Notes |
|---|---|---|---|---|
| Languages of Nano's 14 the model covers (higher is better) | 14 | 14 | tie | capability, not measured accuracy |
| Error rate %: FLEURS, mean over Nano's 14 languages | 6.41 [5.67, 7.16] | 7.67 [6.91, 8.43] (whisper-turbo) | win | Best other open model n=700; 95% CI |
| Error rate %: FLEURS, mean over the reference model's own languages | see cells | 10.18 [9.21, 11.15] (parakeet-v3, 9 langs); Cadence 6.67 on the same | win | Best other open model n=450; 95% CI |
| Error rate %: dictation clips, synthetic (TTS) | 22.63 [16.92, 29.03] | 28.77 [22.17, 35.77] (parakeet-v3) | win | Best other open model n=70; 95% CI |
| Error rate %: dictation clips, real speakers | not measured | not measured | not measured | no clips yet |
| Engine compute p50 ms, FLEURS (offline, model only) | - | 261 (parakeet-v3); Cadence 249 on the same 450 | tie | MLX ports; tie within 10% |
| End of speech to inserted text, ms p50 / p95 | 571 / 761 (stand-in) | n/a (no app) | n/a | Cadence n=40 |
| Inserted-text WER % | 17.16 [10.14, 27.63] (stand-in) | n/a (no app) | n/a | Cadence n=40 |
| RAM MB, phys_footprint app + helpers, median / peak | 843 / 1264 (stand-in) | n/a (no app) | n/a | Cadence n=40 |
| Disk MB, bundle + models | n/a (stand-in) | n/a (no app) | not measured | Cadence n=40 |
| Wake word false accepts / h, miss rate | 1.74 FA/h (1.15 h FLEURS); 15.0% clean / 16.7% all miss | n/a (Cadence only) | n/a | threshold 0.85, patience 2, synthetic voices |
| Voice command accuracy | 95.0% overall (6/10 TP, 0/70 FP) | n/a (Cadence only) | n/a | nano-q4 clean mode, 80 synthetic clips |

Measured comparisons, vs Best other open model: tie 2, win 3. Rows not measured or n/a don't count.

- Offline run 2026-12-10 03:26: engines cadence, parakeet-v3, whisper-turbo; sets fleurs,synth; languages all; 1689 s. Other processes seen (pgrep cargo|rustc|node|tauri|swift): start ['node'], during ['cargo', 'node', 'rustc'], end ['node'].
- Offline run 2026-12-10 03:51: engines cadence, parakeet-v3, whisper-turbo, apple-speech; sets fleurs,synth; languages en; 173 s. Other processes seen (pgrep cargo|rustc|node|tauri|swift): start ['node'], during ['node'], end ['node'].

Transcript mode `verbatim`.

## Offline detail: FLEURS error % by language [95% CI]

| lang | cadence | parakeet-v3 | whisper-turbo |
|---|---|---|---|
| en | 5.69 [3.35, 8.81] (n=50) | 6.17 [3.84, 9.21] (n=50) | 6.26 [3.93, 9.35] (n=50) |
| fr | 6.63 [4.47, 9.16] (n=50) | 6.48 [4.45, 8.95] (n=50) | 7.91 [5.53, 10.58] (n=50) |
| de | 4.19 [2.67, 5.96] (n=50) | 5.12 [3.55, 6.84] (n=50) | 4.19 [2.69, 5.96] (n=50) |
| it | 5.06 [2.22, 8.93] (n=50) | 5.14 [2.19, 9.28] (n=50) | 6.07 [2.92, 10.32] (n=50) |
| es | 4.37 [2.18, 7.44] (n=50) | 4.53 [2.39, 7.66] (n=50) | 4.13 [1.91, 7.16] (n=50) |
| pt | 8.40 [4.60, 13.64] (n=50) | 8.32 [5.01, 12.37] (n=50) | 8.07 [4.58, 12.41] (n=50) |
| el | 9.17 [6.59, 12.33] (n=50) | 37.09 [33.39, 40.99] (n=50) | 14.04 [11.50, 16.94] (n=50) |
| nl | 6.68 [4.64, 9.08] (n=50) | 8.82 [6.95, 10.92] (n=50) | 7.84 [5.55, 10.52] (n=50) |
| pl | 9.82 [6.43, 14.03] (n=50) | 9.93 [7.02, 13.54] (n=50) | 8.89 [6.07, 12.14] (n=50) |
| zh (CER) | 6.65 [4.65, 9.27] (n=50) | n/a | 6.29 [4.02, 8.89] (n=50) |
| ja (CER) | 5.63 [3.73, 7.95] (n=50) | n/a | 4.74 [3.27, 6.35] (n=50) |
| ko (CER) | 2.81 [1.31, 4.77] (n=50) | n/a | 3.72 [2.14, 5.81] (n=50) |
| vi | 7.08 [4.43, 10.29] (n=50) | n/a | 12.06 [8.69, 15.83] (n=50) |
| ar | 7.54 [4.62, 10.79] (n=50) | n/a | 13.16 [9.41, 17.05] (n=50) |

Synthetic dictation clips by noise condition (WER %, written-form reference):

| noise | n | cadence | parakeet-v3 | whisper-turbo |
|---|---|---|---|---|
| babble 15 dB | 24 | 21.08 | 26.47 | 19.12 |
| clean | 22 | 17.93 | 15.76 | 16.30 |
| pink 10 dB | 24 | 29.12 | 44.51 | 57.69 |

## End-to-end & Step 3 pipeline checks

- Cadence stand-in (`fake`: Python, nano-q4 on the Rust host, AX insert; not the desktop app): 40 clips (synth,fleurs), end of speech to text p50 571 ms, p95 761 ms; release to text p50 453 ms; inserted WER 17.16 [10.21, 26.72]; timeouts 0; RAM median/peak 843 / 1264 MB; other load during run: node.
- GGUF CPU parity (`CADENCE_GGUF_BACKEND=cpu uv run python -m bench.rust_parity --engines nano-q4 nano-q4-gguf --langs en de es ja --n 10 --out gguf_cpu`, 40 clips): `nano-q4-gguf` error rate mean 5.34% (p50 351.5 ms, p95 633.4 ms, RSS 391–403 MB) vs `nano-q4` MLX 5.42% (p50 128.5 ms, p95 194.0 ms, RSS 348–355 MB); 72.5% identical transcripts.
- Endpointing (`cargo run --release -p cadence-desktop --example endpoint_bench`, 80 synthetic clips): 80/80 utterance ends detected (p50 338 ms, p95 566 ms past `eos_s`), 62/70 (88.6%) false cutoffs on artificial 400/800 ms mid-sentence pauses.
- Voice commands (`uv run python -m bench.commands`, `results/step2/commands.json`): 6/10 command true positives, 0/70 dictation false positives, 95.0% overall accuracy.
- Wake word (`uv run --with onnx --with onnxruntime python -m bench.train_wakeword --eval-only --patience 2 --threshold 0.85`, `results/step2/wakeword.json`): 15.0% clean / 16.7% all miss rate on held-out voices (`eponine`, `azelma`), 3/120 confusable FP, 2/350 false accepts (1.74 FA/h across 1.15 h held-out FLEURS; 0 on English).
- Packaged macOS bundle (`bash desktop/scripts/release.sh app`): `target/release/packages/Cadence.app` is 241 MB (`cadence-desktop` 37 MB with static ONNX Runtime, `cadence-engine-host` 20 MB, `cadence-gguf-host` 9.8 MB, `mlx.metallib` 174 MB, `models.toml`). Live `.app` E2E (`bench/e2e/run.py --apps cadence`) still requires interactive macOS Accessibility approval for the bundle.
