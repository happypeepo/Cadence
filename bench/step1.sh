#!/usr/bin/env bash
# Step 1: convert Nano to 4-bit MLX, transcribe FLEURS, compare with the PyTorch reference, build the report.
# N=50 bash bench/step1.sh
# The original comparison (Nano bf16/q8, Phonon, Qwen3-ASR) is in git history and docs/step1_analysis.md.
set -euo pipefail
# Body in a function: bash parses it whole, so editing this file mid-run is safe.
main() {
cd "$(dirname "$0")/.."
N="${N:-50}"
REF_DEVICE="${REF_DEVICE:-cpu}"

[ -f models/nano-q4/config.json ] || uv run python -m mlx_audio.convert \
  --hf-path CohereLabs/cohere-transcribe-2.0-nano --mlx-path models/nano-q4 \
  --model-domain stt --dtype bfloat16 --quantize --q-bits 4

# Cache clips first so no benchmark process imports `datasets` (it inflates RSS by ~3 GB).
uv run python -m bench.common --n "$N"
uv run python -m bench.run_mlx --n "$N" --family cohere --model models/nano-q4 --variant nano-q4
uv run python -m bench.reference --n "$N" --device "$REF_DEVICE"
uv run python -m bench.memory nano-q4
uv run python -m bench.report
}
main "$@"
