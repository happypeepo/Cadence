#!/bin/zsh
# Builds dist/Cadence.app (ad-hoc signed) and dist/Cadence-mac-<version>.zip.
set -euo pipefail
cd "${0:A:h}"
swift build -c release --arch arm64
app=dist/Cadence.app
rm -rf dist && mkdir -p $app/Contents/{MacOS,Resources}
cp .build/release/Cadence $app/Contents/MacOS/
cp Info.plist $app/Contents/
[[ -f AppIcon.icns ]] && cp AppIcon.icns $app/Contents/Resources/
codesign --force --sign - $app  # no hardened runtime: it would need the audio-input entitlement
version=$(/usr/libexec/PlistBuddy -c "Print CFBundleShortVersionString" Info.plist)
ditto -c -k --keepParent $app dist/Cadence-mac-$version.zip
echo dist/Cadence-mac-$version.zip
