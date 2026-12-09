#!/usr/bin/env bash
# Step 1: convert, transcribe FLEURS with every candidate, build the report.
# N=50 bash bench/step1.sh
set -euo pipefail
# Body in a function: bash parses it whole, so editing this file mid-run is safe.
main() {
cd "$(dirname "$0")/.."
N="${N:-50}"
REF_DEVICE="${REF_DEVICE:-cpu}"
NANO=CohereLabs/cohere-transcribe-2.0-nano
QWEN=Qwen/Qwen3-ASR-0.6B

convert() {  # convert <hf id> <out dir> [extra args]
  local src=$1 dst=$2; shift 2
  [ -f "$dst/config.json" ] && return
  uv run python -m mlx_audio.convert --hf-path "$src" --mlx-path "$dst" --model-domain stt --dtype bfloat16 "$@"
}

convert $NANO models/nano-bf16
convert $NANO models/nano-q8 --quantize --q-bits 8
convert $NANO models/nano-q4 --quantize --q-bits 4
convert $QWEN models/qwen3asr-bf16
convert $QWEN models/qwen3asr-q8 --quantize --q-bits 8
convert $QWEN models/qwen3asr-q4 --quantize --q-bits 4

# Cache clips first so no benchmark process imports `datasets` (it inflates RSS by ~3 GB).
uv run python -m bench.common --n "$N"

run() { uv run python -m bench.run_mlx --n "$N" "$@"; }
run --family cohere --model models/nano-bf16 --variant nano-bf16
run --family cohere --model models/nano-q8 --variant nano-q8
run --family cohere --model models/nano-q4 --variant nano-q4
run --family phonon --model mlx-community/Phonon-2 --variant phonon2-en
run --family phonon --model FermionResearch/Phonon-2.5-English --variant phonon25-en
run --family phonon --model FermionResearch/Phonon-2.5 --variant phonon25
run --family qwen --model mlx-community/Qwen3-ASR-0.6B-8bit --variant qwen3asr-hub8
run --family qwen --model models/qwen3asr-bf16 --variant qwen3asr-bf16
run --family qwen --model models/qwen3asr-q8 --variant qwen3asr-q8
run --family qwen --model models/qwen3asr-q4 --variant qwen3asr-q4

uv run python -m bench.reference --n "$N" --device "$REF_DEVICE"
uv run python -m bench.memory
uv run python -m bench.report
}
main "$@"
