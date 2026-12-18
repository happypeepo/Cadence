#!/usr/bin/env bash
# Release packages of the desktop app with its engine host(s) (CI and local), via cargo-packager.
# bash desktop/scripts/release.sh [formats, e.g. app,dmg | nsis | deb]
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
# Signing and notarization are explicitly paired. A partial setup must not silently
# downgrade to an ad hoc build. CI runs without signing credentials by default.
identity=${CADENCE_SIGN_IDENTITY:-}
profile=${CADENCE_NOTARY_PROFILE:-}
sign_args=(--sign - --timestamp=none)
if [[ -n $identity || -n $profile ]]; then
  [[ $triple == aarch64-apple-darwin && $identity == "Developer ID Application: "* && -n $profile ]] || {
    echo "Set both CADENCE_SIGN_IDENTITY (Developer ID Application) and CADENCE_NOTARY_PROFILE on macOS." >&2
    exit 1
  }
  [[ -z $formats || ,$formats, == *,dmg,* ]] || { echo "Notarization requires the dmg format." >&2; exit 1; }
  sign_args=(--sign "$identity" --timestamp --options runtime)
fi
python=python3
[[ $triple == *windows* ]] && python=python
"$python" -c 'import sys; sys.exit("Release packaging needs Python 3.11+") if sys.version_info < (3,11) else None'
artifact_info() { "$python" desktop/scripts/artifact_info.py "$@"; }
bin="$target/release/sidecars"
mkdir -p "$bin"

cargo build --locked --release -p cadence-desktop -p cadence-gguf
cp "$target/release/cadence-gguf-host$ext" "$bin/cadence-gguf-host-$triple$ext"
external="\"$bin/cadence-gguf-host\""
if [[ $triple == aarch64-apple-darwin ]]; then
  export MLX_RS_METAL_PATH="$target/release/mlx-metal-jit"
  cargo build --locked --release -p cadence-nano --bin cadence-engine-host
  cp "$target/release/cadence-engine-host" "$bin/cadence-engine-host-$triple"
  find_metallib() { find "$MLX_RS_METAL_PATH" "$target"/release/build/mlx-sys-*/out -name mlx.metallib 2>/dev/null | head -1 || true; }
  metallib=$(find_metallib)
  if [[ -z $metallib ]]; then # a restored CI cache can keep mlx-sys built without its out dir
    cargo clean --release -p mlx-sys
    cargo build --locked --release -p cadence-nano --bin cadence-engine-host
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
stage=$(mktemp -d "$target/release/packaging.XXXXXX")
trap 'rm -f "$config"; rm -rf "$stage"' EXIT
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
  artifact_info check-bundle "$app_dir" mac
  for helper in cadence-apple-host cadence-engine-host cadence-gguf-host; do
    codesign --force "${sign_args[@]}" "$app_dir/Contents/MacOS/$helper"
  done
  codesign --force "${sign_args[@]}" "$app_dir"
  codesign --verify --deep --strict --verbose=2 "$app_dir"
  [[ $("$app_dir/Contents/MacOS/cadence-desktop" --version) == "cadence-desktop $version" ]]
  if [[ -z $formats || ,$formats, == *,dmg,* ]]; then
    dmg="Cadence_${version}_aarch64.dmg"
    ditto "$app_dir" "$stage/Cadence.app"
    ln -s /Applications "$stage/Applications"
    hdiutil create -volname "Cadence" -srcfolder "$stage" -ov -format UDZO "$pkgs/$dmg"
    if [[ -n $identity ]]; then
      codesign --force --sign "$identity" --timestamp "$pkgs/$dmg"
      xcrun notarytool submit "$pkgs/$dmg" --keychain-profile "$profile" --wait
      xcrun stapler staple "$pkgs/$dmg"
      xcrun stapler validate "$pkgs/$dmg"
      spctl --assess --type open --context context:primary-signature "$pkgs/$dmg"
    fi
    hdiutil verify "$pkgs/$dmg"
    artifact_info desktop "$pkgs" "$dmg"
  fi
  exit 0
fi

cargo packager --config "$config" ${formats:+--formats "$formats"}
case $triple in
  *windows*)
    # Validate the actual NSIS payload, not just its packager script.
    installer="cadence-desktop_${version}_x64-setup.exe"
    7z x -y "-o$stage" "$pkgs/$installer"
    artifact_info check-bundle "$stage" windows
    artifact_info desktop "$pkgs" "$installer"
    ;;
  *linux*)
    deb="cadence-desktop_${version}_amd64.deb"
    dpkg-deb -x "$pkgs/$deb" "$stage/deb"
    artifact_info check-bundle "$stage/deb" linux
    [[ $("$stage/deb/usr/bin/cadence-desktop" --version) == "cadence-desktop $version" ]]
    name="Cadence_${version}_x86_64-linux"
    mkdir "$stage/$name"
    cp "$target/release/cadence-desktop" "$target/release/cadence-gguf-host" models.toml LICENSE desktop/fonts/OFL.txt desktop/assets/hey_cadence.onnx "$stage/$name/"
    artifact_info check-bundle "$stage/$name" linux
    tar -czf "$pkgs/$name.tar.gz" -C "$stage" "$name"
    artifact_info desktop "$pkgs" "$deb" "$name.tar.gz"
    ;;
  *) echo "Unsupported target $triple" >&2; exit 1 ;;
esac
