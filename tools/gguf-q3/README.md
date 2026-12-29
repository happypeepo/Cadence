# Local Cadence Nano Q3 GGUF builds (v0.4)

These are portable previews for Windows x64 and Linux x64 targeting v0.4.x desktop builds. The stock transcribe.cpp 0.6.0 loader rejects Q3_K tensors. The bundled helper enables them for Cohere v2 linear layers only. The Q3_K_M recipe uses Q3_K for 250 matrices, Q4_K for sensitive down projections, Q6_K for embeddings and higher precision where the original policy requires it. The Mac MLX files are a different format.

Extract the archive into a writable, private directory. Quit Cadence first. Use **Start Cadence Q3.cmd** on Windows or **./start-cadence-q3.sh** on Linux. These launchers redirect the settings and model directory to the extracted profile. Keep launch at login off. During pinned v0.4 packaging, `desktop/assets/hey_cadence.onnx` is verified against its pinned SHA-256 and bundled into `bin/` for the built-in wake word. If the app reports a missing model, re-extract the bundle. The stock repair button still advertises the 335 MB Q4 download and uses the verified Q3 release asset pinned in `q3.toml` (unchanged byte-identical 228,251,072-byte asset from `v0.2.1`) for repairs. The regular v0.4.x package is the fallback.

## Optional GPU builds (Vulkan / CUDA)

Cross-compiled portable builds default to the CPU backend so they run everywhere without GPU runtime dependencies. When building `cadence-gguf-host` natively on a Windows or Linux machine with a Vulkan SDK or CUDA toolkit installed, enable GPU acceleration with `--features vulkan` or `--features cuda` (and select/override at runtime via `CADENCE_GGUF_BACKEND=auto|vulkan|cuda|cpu`).

## Rebuild locally from an Apple Silicon Mac

Run from the repository root. Use a temporary directory with no spaces. Prerequisites include Xcode, CMake, Rust 1.95 with the x86_64-unknown-linux-gnu and x86_64-pc-windows-gnu targets, Homebrew mingw-w64, uv, and 7-Zip. Set HF to the original CohereLabs/cohere-transcribe-2.0-nano snapshot at bb5db01cc62986c11ea68c7e141ca95a262cc35b. Set Q4 to the verified Q4_K_M file pinned in models.toml. Only the metadata, tokenizer and two frontend buffers are taken from Q4. All learned weights come from the BF16 checkpoint. The rebuilt Q4 must match the original byte for byte.

```sh
set -eu
q=$(mktemp -d /tmp/cad-q3.XXXXXX)
git clone https://github.com/handy-computer/transcribe.cpp.git "$q/transcribe"
git -C "$q/transcribe" checkout --detach fcdf11ce393741db1bf7a84c9d3b6d74c6684866
git -C "$q/transcribe" apply "$PWD/tools/gguf-q3/q3.patch"
cmake -S "$q/transcribe" -B "$q/build" -DCMAKE_BUILD_TYPE=Release -DTRANSCRIBE_BUILD_TESTS=OFF -DTRANSCRIBE_BUILD_EXAMPLES=OFF -DTRANSCRIBE_BUILD_TOOLS=ON -DTRANSCRIBE_INSTALL=ON -DCMAKE_INSTALL_PREFIX="$q/native"
cmake --build "$q/build" --target transcribe-quantize transcribe -j4
cmake --install "$q/build"
uv run --no-project --python 3.12 --with torch --with safetensors --with gguf==0.19.0 --with huggingface-hub python tools/gguf-q3/from_source.py "$q/transcribe" "$HF" "$Q4" "$q/bf16.gguf"
mkdir -p target/gguf-q3
"$q/build/bin/transcribe-quantize" "$q/bf16.gguf" "$q/check.gguf" --quant Q4_K_M
cmp "$Q4" "$q/check.gguf"
"$q/build/bin/transcribe-quantize" "$q/bf16.gguf" target/gguf-q3/cohere-transcribe-2.0-nano-Q3_K_M.gguf --quant Q3_K_M
uv run --no-project --python 3.12 --with gguf==0.19.0 python tools/gguf-q3/strip.py
uv venv --python 3.12 "$q/tools"
uv pip install --python "$q/tools/bin/python" ziglang==0.13.0
bash tools/gguf-q3/cross.sh linux "$q"
bash tools/gguf-q3/cross.sh windows "$q"
bash tools/gguf-q3/link.sh "$q"
TRANSCRIBE_DIR="$q/native" CARGO_TARGET_DIR="$q/rust" cargo build --locked --release -p cadence-gguf
TRANSCRIBE_DIR="$q/native" CARGO_TARGET_DIR="$q/rust" cargo test --locked --release -p cadence-gguf
```

Extract the official v0.4.x Windows installer with 7-Zip and unpack the Linux portable archive. Supply `WIN_DESKTOP`, `LINUX_DESKTOP`, `VERSION` (defaults to `0.4.0`), `WIN_SHA`, and `LINUX_SHA` as the respective paths and pinned SHA-256 digests. The packager checks both binary hashes, the exact Q3 digest from `q3.toml`, and `desktop/assets/hey_cadence.onnx` (verified against its pinned SHA-256 and copied into `bin/`). Use `--allow-unpinned` only for local synthetic packaging tests. Use an Apache 2.0 license copy for the model.

```sh
cp ~/.cargo/registry/src/*/anyhow-1.0.105/LICENSE-APACHE "$q/Apache-2.0.txt"
python3 tools/gguf-q3/package.py "$q" "$WIN_DESKTOP" "$LINUX_DESKTOP" \
  --version "${VERSION:-0.4.0}" \
  --win-sha "$WIN_SHA" \
  --linux-sha "$LINUX_SHA"
(cd target/gguf-q3/public && shasum -a 256 -c "Cadence-${VERSION:-0.4.0}-Q3.sha256")
```

## Test scope

The 228,251,072 byte model omits timestamp heads. On the Mac CPU, the text-only model matched all 700 transcripts from the full Q3 model across 14 languages with explicit language selection and verbatim mode. Packaging tests run via `python3 -m unittest discover -s tools/gguf-q3 -p 'test_*.py'`. Desktop testing on Windows and Linux is still pending.
