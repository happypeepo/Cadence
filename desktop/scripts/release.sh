#!/usr/bin/env bash
# Release packages of the desktop app with its engine host(s) (CI and local), via cargo-packager.
# bash desktop/scripts/release.sh [formats, e.g. app,dmg | nsis | appimage,deb]
# Apple Silicon: the Apple SpeechAnalyzer host (needs Xcode 26), the MLX host (+ mlx.metallib) and the GGUF host.
# Elsewhere: the GGUF host only.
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
  export MLX_RS_METAL_PATH="$target/release/mlx-metal-jit"
  cargo build --release -p cadence-nano --bin cadence-engine-host
  cp "$target/release/cadence-engine-host" "$bin/cadence-engine-host-$triple"
  find_metallib() { find "$MLX_RS_METAL_PATH" "$target"/release/build/mlx-sys-*/out -name mlx.metallib 2>/dev/null | head -1 || true; }
  metallib=$(find_metallib)
  if [[ -z $metallib ]]; then # a restored CI cache can keep mlx-sys built without its out dir
    cargo clean --release -p mlx-sys
    cargo build --release -p cadence-nano --bin cadence-engine-host
    metallib=$(find_metallib)
  fi
  [[ -n $metallib ]] || { echo "mlx.metallib not found" >&2; exit 1; }
  swift build -c release --package-path apple --product cadence-apple-host
  cp apple/.build/release/cadence-apple-host "$bin/cadence-apple-host-$triple"
  strip -x "$bin/cadence-apple-host-$triple"
  # Contents/MacOS/ may only hold Mach-O binaries for valid macOS codesigning; mlx.metallib goes in Contents/Resources.
  external="$external, \"$bin/cadence-engine-host\", \"$bin/cadence-apple-host\""
fi

# Top-level keys first: appended after packager.toml they would land in its last [table].
config=desktop/packager.gen.toml
trap 'rm -f "$config"' EXIT
version=$(sed -n 's/^version = "\(.*\)"/\1/p' desktop/Cargo.toml | head -1)
{ echo "version = \"$version\""
  echo "binaries-dir = \"$target/release\""
  echo "out-dir = \"$target/release/packages\""
  echo "external-binaries = [$external]"
  cat desktop/packager.toml; } > "$config"

pkgs="$target/release/packages"
if [[ $triple == aarch64-apple-darwin ]]; then
  cargo packager --config "$config" --formats app
  app_dir="$pkgs/Cadence.app"
  cp "$metallib" "$app_dir/Contents/Resources/mlx.metallib"
  for helper in cadence-apple-host cadence-engine-host cadence-gguf-host; do
    codesign --force --sign - --timestamp=none "$app_dir/Contents/MacOS/$helper"
  done
  codesign --force --sign - --timestamp=none "$app_dir"
  codesign --verify --deep --strict --verbose=2 "$app_dir"
  if [[ -z $formats || ,$formats, == *,dmg,* ]]; then
    dmg_stage="$target/release/dmg-stage"
    rm -rf "$dmg_stage" && mkdir -p "$dmg_stage"
    ditto "$app_dir" "$dmg_stage/Cadence.app"
    ln -s /Applications "$dmg_stage/Applications"
    rm -f "$pkgs/Cadence_${version}_aarch64.dmg"
    hdiutil create -volname "Cadence" -srcfolder "$dmg_stage" -ov -format UDZO "$pkgs/Cadence_${version}_aarch64.dmg"
    rm -rf "$dmg_stage"
  fi
else
  cargo packager --config "$config" ${formats:+--formats "$formats"}
fi

# Linux: also a portable tar.gz (app, GGUF host and models.toml in one folder; lib.rs finds models.toml beside
# the executable). shortcut: no AppImage: cargo-packager 0.11.8 writes AppRun as 0744, which current appimagetool
# rejects; add it back once cargo-packager fixes that.
if [[ $triple == *linux* ]]; then
  name="Cadence_${version}_x86_64-linux"
  stage="$target/release/packages/$name"
  rm -rf "$stage" && mkdir -p "$stage"
  cp "$target/release/cadence-desktop" "$target/release/cadence-gguf-host" models.toml "$stage/"
  tar -czf "$target/release/packages/$name.tar.gz" -C "$target/release/packages" "$name"
fi

# Fail if a package lacks the engine host or models.toml (the app can't transcribe without them).
check() { for f in cadence-gguf-host models.toml; do grep -q "$f" <<<"$1" || { echo "$2 lacks $f" >&2; exit 1; }; done; echo "$2: host and models.toml present"; }
case $triple in
  *windows*) check "$(cat "$pkgs"/.cargo-packager/nsis/*/installer.nsi 2>/dev/null || find "$pkgs/.cargo-packager" -name '*.nsi' -exec cat {} +)" "NSIS installer" ;;
  *linux*) for d in "$pkgs"/*.deb; do check "$(dpkg-deb -c "$d")" "$(basename "$d")"; done ;;
  *apple*)
    macos_list=$(ls "$pkgs/Cadence.app/Contents/MacOS")
    res_list=$(ls "$pkgs/Cadence.app/Contents/Resources")
    for f in cadence-apple-host cadence-engine-host cadence-gguf-host; do
      grep -q "$f" <<<"$macos_list" || { echo "Cadence.app lacks $f in Contents/MacOS" >&2; exit 1; }
    done
    grep -q "mlx.metallib" <<<"$macos_list" && { echo "Cadence.app must not place mlx.metallib in Contents/MacOS" >&2; exit 1; }
    grep -q "mlx.metallib" <<<"$res_list" || { echo "Cadence.app lacks mlx.metallib in Contents/Resources" >&2; exit 1; }
    check "$macos_list"$'\n'"$res_list" "Cadence.app"
    ;;
esac
