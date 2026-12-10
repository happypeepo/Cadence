#!/usr/bin/env bash
# Release packages of the desktop app with its engine host(s) (CI and local), via cargo-packager.
# bash desktop/scripts/release.sh [formats, e.g. app,dmg | nsis | appimage,deb]
# Apple Silicon: the MLX host (+ mlx.metallib) and the GGUF host. Elsewhere: the GGUF host only.
# Packages land in $CARGO_TARGET_DIR/release/packages.
set -euo pipefail
cd "$(dirname "$0")/../.."
formats=${1:-}
triple=$(rustc -vV | sed -n 's/^host: //p')
target=${CARGO_TARGET_DIR:-target}
[[ $target == /* || $target == ?:* ]] || target="$PWD/$target"
export CARGO_TARGET_DIR=$target
ext=""; [[ $triple == *windows* ]] && ext=".exe"
bin="$target/release/sidecars"
mkdir -p "$bin"

cargo build --release -p cadence-desktop -p cadence-gguf
cp "$target/release/cadence-gguf-host$ext" "$bin/cadence-gguf-host-$triple$ext"
external="\"$bin/cadence-gguf-host\""
if [[ $triple == aarch64-apple-darwin ]]; then
  cargo build --release -p cadence-nano --bin cadence-engine-host
  cp "$target/release/cadence-engine-host" "$bin/cadence-engine-host-$triple"
  # MLX loads mlx.metallib from next to its binary first (mlx/backend/metal/device.cpp). Shipped as an
  # "external binary" because that's how cargo-packager puts a file into Contents/MacOS.
  find_metallib() { find "$target"/release/build/mlx-sys-*/out "$HOME/.mlx" -name mlx.metallib 2>/dev/null | head -1 || true; }
  metallib=$(find_metallib)
  if [[ -z $metallib ]]; then # a restored CI cache can keep mlx-sys built without its out dir
    cargo clean --release -p mlx-sys
    cargo build --release -p cadence-nano --bin cadence-engine-host
    metallib=$(find_metallib)
  fi
  [[ -n $metallib ]] || { echo "mlx.metallib not found" >&2; exit 1; }
  cp "$metallib" "$bin/mlx.metallib-$triple"
  external="$external, \"$bin/cadence-engine-host\", \"$bin/mlx.metallib\""
fi

# Top-level keys first: appended after packager.toml they would land in its last [table].
config=desktop/packager.gen.toml
version=$(sed -n 's/^version = "\(.*\)"/\1/p' desktop/Cargo.toml | head -1)
{ echo "version = \"$version\""
  echo "binaries-dir = \"$target/release\""
  echo "out-dir = \"$target/release/packages\""
  echo "external-binaries = [$external]"
  cat desktop/packager.toml; } > "$config"
cargo packager --config "$config" ${formats:+--formats "$formats"}
