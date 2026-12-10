# cadence-apple-host (Apple SpeechAnalyzer engine host): test

Measured 2026-12-10 13:08 with `uv run python -m bench.apple_host --n 20` (release build, en-US, whole-utterance transcription over the engine socket).

| check | result |
|---|---|
| empty audio | pass |
| silence | pass |
| unsupported language (ar) | pass |
| unknown op | pass |
| odd payload | pass |
| not-installed locale (fr) -> ModelNotInstalled or text | pass |
| shutdown op | pass |

| set | clips | WER |
|---|---|---|
| FLEURS en | 20 | 9.4% |
| `say` dictation prompts (written-form refs) | 35 | 22.5% |

| what | value |
|---|---|
| host latency per utterance (ms) | median 110, p90 222, max 273 |
| start to READY | 513 ms |
| binary size | 0.4 MB |
| host footprint, idle before first transcription | 3.6 MB |
| host footprint, peak while transcribing | 10.0 MB |
| host footprint, idle after | 10.0 MB |
| localspeechrecognition footprint: before not running, peak while transcribing 26 MB, 6 MB 3 s after |
Separate run, 20 transcriptions (RSS, `ps`): localspeechrecognition not running before, peak 95 MB, 39 MB 3 s after,
exited within 20 s of the host's shutdown; aned 49 MB before, 50 MB peak (always running, shared by the system).
localspeechrecognition's RSS is mostly the memory-mapped model file; its footprint (dirty memory) peaked at 26 MB.

Apple's English model is one asset for all English locales: com.apple.speech.asr.transcription.en, 379 MB in
/System/Library/AssetsV2/com_apple_MobileAsset_UAF_Speech_AutomaticSpeechRecognition (already on this Mac).
Other languages' sizes are not measured: the local catalog lists only installed assets, and none was downloaded.
`--install` (AssetInventory download) was not run for the same reason.
