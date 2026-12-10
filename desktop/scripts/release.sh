#!/usr/bin/env bash
# Release build of the desktop app with its engine hosts bundled as sidecars (CI and local).
# bash desktop/scripts/release.sh [extra `tauri build` args, e.g. --bundles dmg]
# Apple Silicon: the MLX host (+ mlx.metallib) and the GGUF host. Elsewhere: the GGUF host only.
set -euo pipefail
cd "$(dirname "$0")/../.."
triple=$(rustc -vV | sed -n 's/^host: //p')
target=${CARGO_TARGET_DIR:-target}
ext=""; [[ $triple == *windows* ]] && ext=".exe"
bin=desktop/src-tauri/binaries
mkdir -p "$bin"

cargo build --release -p cadence-gguf
cp "$target/release/cadence-gguf-host$ext" "$bin/cadence-gguf-host-$triple$ext"
config=desktop/src-tauri/tauri.release.conf.json
if [[ $triple == aarch64-apple-darwin ]]; then
  cargo build --release -p cadence-nano --bin cadence-engine-host
  cp "$target/release/cadence-engine-host" "$bin/cadence-engine-host-$triple"
  # MLX loads mlx.metallib from next to its binary first (mlx/backend/metal/device.cpp).
  metallib=$(ls -t "$target"/release/build/mlx-sys-*/out/build/lib/mlx.metallib | head -1)
  cp "$metallib" "$bin/mlx.metallib"
  config=desktop/src-tauri/tauri.release.macos.conf.json
fi
cd desktop
npm ci
npm run tauri build -- --config "src-tauri/$(basename "$config")" "$@"
