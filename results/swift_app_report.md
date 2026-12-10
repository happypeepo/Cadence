# Cadence for Mac (Swift, Apple SpeechAnalyzer): end-to-end test

Measured 2026-12-10 11:47 on this Mac with `uv run python -m bench.swift_app --n 20`, locale en-US. Audio played into BlackHole 2ch and recorded by the app's own pipeline (no hotkey, indicator or paste). Stop is sent when playback ends. Other sessions' processes (19 node processes) were running during the run.

| set | clips | WER (live, as pasted) | WER (offline, whole file) |
|---|---|---|---|
| FLEURS en | 20 | 10.4% | 9.4% |
| `say` dictation prompts (written-form refs) | 35 | 23.2% | - |

| stop-to-text (ms) | median | p90 | max |
|---|---|---|---|
| all 55 utterances | 155 | 207 | 266 |
| of which quiet tail | 13 | 74 | 96 |

Live text: a median of 17 volatile updates per utterance.
