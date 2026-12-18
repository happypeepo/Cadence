"""Generate and update Homebrew Cask, Winget, Scoop, AUR, and Flatpak manifests from release assets."""

from __future__ import annotations

import argparse
import json
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REPO = "happypeepo/Cadence"


def parse_sha256_dir(sha_dir: Path) -> dict[str, str]:
    digests: dict[str, str] = {}
    for sha_file in sorted(sha_dir.glob("*.sha256")):
        for raw in sha_file.read_text().splitlines():
            line = raw.strip()
            if not line:
                continue
            parts = line.split(None, 1)
            if len(parts) != 2:
                continue
            digest, fname = parts[0].lower(), Path(parts[1].lstrip("*")).name
            if re.fullmatch(r"[0-9a-f]{64}", digest):
                digests[fname] = digest
    return digests


def render_homebrew(version: str, sha_mac: str) -> str:
    return f'''cask "cadence" do
  version "{version}"
  sha256 "{sha_mac}"

  url "https://github.com/{REPO}/releases/download/v#{{version}}/Cadence_#{{version}}_aarch64.dmg"
  name "Cadence"
  desc "100% local offline voice dictation, Draw screen annotation, and meeting Notetaker"
  homepage "https://heycadence.xyz"

  depends_on arch: :arm64
  depends_on macos: ">= :ventura"

  app "Cadence.app"
  binary "#{{appdir}}/Cadence.app/Contents/MacOS/cadence-desktop", target: "cadence"

  zap trash: [
    "~/Library/Application Support/dev.cadence.desktop",
  ]
end
'''


def render_winget_version(version: str) -> str:
    return f"""PackageIdentifier: Cadence.Cadence
PackageVersion: {version}
DefaultLocale: en-US
ManifestType: version
ManifestVersion: 1.6.0
"""


def render_winget_locale(version: str) -> str:
    return f"""PackageIdentifier: Cadence.Cadence
PackageVersion: {version}
PackageLocale: en-US
Publisher: Cadence
PublisherUrl: https://heycadence.xyz
PublisherSupportUrl: https://github.com/{REPO}/issues
PackageName: Cadence
PackageUrl: https://heycadence.xyz
License: PolyForm-Noncommercial-1.0.0
LicenseUrl: https://github.com/{REPO}/blob/main/LICENSE
ShortDescription: 100% local offline voice dictation, Draw annotation, and meeting Notetaker.
ReleaseNotesUrl: https://github.com/{REPO}/releases/tag/v{version}
ManifestType: defaultLocale
ManifestVersion: 1.6.0
"""


def render_winget_installer(version: str, sha_win: str) -> str:
    return f"""PackageIdentifier: Cadence.Cadence
PackageVersion: {version}
InstallerType: nullsoft
Scope: user
UpgradeBehavior: install
Installers:
  - Architecture: x64
    InstallerUrl: https://github.com/{REPO}/releases/download/v{version}/cadence-desktop_{version}_x64-setup.exe
    InstallerSha256: {sha_win.upper()}
ManifestType: installer
ManifestVersion: 1.6.0
"""


def render_scoop(version: str, sha_win: str) -> str:
    obj = {
        "version": version,
        "description": "100% local offline voice dictation, Draw screen annotation, and meeting Notetaker.",
        "homepage": "https://heycadence.xyz",
        "license": {
            "identifier": "PolyForm-Noncommercial-1.0.0",
            "url": f"https://github.com/{REPO}/blob/main/LICENSE",
        },
        "architecture": {
            "64bit": {
                "url": f"https://github.com/{REPO}/releases/download/v{version}/cadence-desktop_{version}_x64-setup.exe",
                "hash": sha_win.lower(),
            }
        },
        "installer": {"args": ["/S"]},
        "uninstaller": {"file": "uninstall.exe", "args": ["/S"]},
        "bin": ["cadence-desktop.exe"],
        "checkver": {
            "github": f"https://github.com/{REPO}",
        },
        "autoupdate": {
            "architecture": {
                "64bit": {
                    "url": f"https://github.com/{REPO}/releases/download/v$version/cadence-desktop_$version_x64-setup.exe"
                }
            }
        },
    }
    return json.dumps(obj, indent=2) + "\n"


def render_aur_pkgbuild(version: str, sha_linux: str) -> str:
    return f"""# Maintainer: Cadence <https://github.com/{REPO}>
pkgname=cadence-bin
pkgver={version}
pkgrel=1
pkgdesc="100% local offline voice dictation, Draw screen annotation, and meeting Notetaker"
arch=('x86_64')
url="https://heycadence.xyz"
license=('custom:PolyForm-Noncommercial-1.0.0')
depends=('alsa-lib' 'xdotool' 'libx11' 'libxcb' 'libxkbcommon' 'libxkbcommon-x11' 'wayland' 'fontconfig' 'openssl')
provides=('cadence')
conflicts=('cadence')
source=("https://github.com/{REPO}/releases/download/v${{pkgver}}/Cadence_${{pkgver}}_x86_64-linux.tar.gz")
sha256sums=('{sha_linux}')

package() {{
  cd "$srcdir/Cadence_${{pkgver}}_x86_64-linux"
  install -Dm755 cadence-desktop "$pkgdir/usr/bin/cadence-desktop"
  install -Dm755 cadence-gguf-host "$pkgdir/usr/bin/cadence-gguf-host"
  install -Dm644 models.toml "$pkgdir/usr/lib/cadence-desktop/models.toml"
  install -Dm644 LICENSE "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
  install -Dm644 OFL.txt "$pkgdir/usr/lib/cadence-desktop/OFL.txt"
  if [ -f hey_cadence.onnx ]; then
    install -Dm644 hey_cadence.onnx "$pkgdir/usr/lib/cadence-desktop/hey_cadence.onnx"
  fi
}}
"""


def render_aur_srcinfo(version: str, sha_linux: str) -> str:
    return f"""pkgbase = cadence-bin
\tpkgdesc = 100% local offline voice dictation, Draw screen annotation, and meeting Notetaker
\tpkgver = {version}
\tpkgrel = 1
\turl = https://heycadence.xyz
\tarch = x86_64
\tlicense = custom:PolyForm-Noncommercial-1.0.0
\tdepends = alsa-lib
\tdepends = xdotool
\tdepends = libx11
\tdepends = libxcb
\tdepends = libxkbcommon
\tdepends = libxkbcommon-x11
\tdepends = wayland
\tdepends = fontconfig
\tdepends = openssl
\tprovides = cadence
\tconflicts = cadence
\tsource = https://github.com/{REPO}/releases/download/v{version}/Cadence_{version}_x86_64-linux.tar.gz
\tsha256sums = {sha_linux}

pkgname = cadence-bin
"""


def render_flatpak_manifest(version: str, sha_linux: str) -> str:
    return f"""app-id: dev.cadence.desktop
runtime: org.freedesktop.Platform
runtime-version: '24.08'
sdk: org.freedesktop.Sdk
command: cadence-desktop
finish-args:
  - --share=ipc
  - --socket=wayland
  - --socket=fallback-x11
  - --socket=pulseaudio
  - --device=dri
  - --talk-name=org.kde.StatusNotifierWatcher
  - --talk-name=org.freedesktop.portal.Desktop
  - --filesystem=xdg-config/dev.cadence.desktop:create
modules:
  - name: cadence
    buildsystem: simple
    build-commands:
      - install -Dm755 cadence-desktop /app/bin/cadence-desktop
      - install -Dm755 cadence-gguf-host /app/bin/cadence-gguf-host
      - install -Dm644 models.toml /app/lib/cadence-desktop/models.toml
      - install -Dm644 LICENSE /app/lib/cadence-desktop/LICENSE
      - install -Dm644 OFL.txt /app/lib/cadence-desktop/OFL.txt
      - if [ -f hey_cadence.onnx ]; then install -Dm644 hey_cadence.onnx /app/lib/cadence-desktop/hey_cadence.onnx; fi
      - install -Dm644 dev.cadence.desktop.desktop /app/share/applications/dev.cadence.desktop.desktop
      - install -Dm644 dev.cadence.desktop.metainfo.xml /app/share/metainfo/dev.cadence.desktop.metainfo.xml
    sources:
      - type: archive
        url: https://github.com/{REPO}/releases/download/v{version}/Cadence_{version}_x86_64-linux.tar.gz
        sha256: {sha_linux}
      - type: file
        path: dev.cadence.desktop.desktop
      - type: file
        path: dev.cadence.desktop.metainfo.xml
"""


def write_manifests(
    out_dir: Path,
    version: str,
    sha_mac: str,
    sha_win: str,
    sha_linux: str,
) -> None:
    (out_dir / "homebrew").mkdir(parents=True, exist_ok=True)
    (out_dir / "winget").mkdir(parents=True, exist_ok=True)
    (out_dir / "scoop").mkdir(parents=True, exist_ok=True)
    (out_dir / "aur").mkdir(parents=True, exist_ok=True)
    (out_dir / "flatpak").mkdir(parents=True, exist_ok=True)

    (out_dir / "homebrew/cadence.rb").write_text(render_homebrew(version, sha_mac))
    (out_dir / "winget/Cadence.Cadence.yaml").write_text(render_winget_version(version))
    (out_dir / "winget/Cadence.Cadence.locale.en-US.yaml").write_text(render_winget_locale(version))
    (out_dir / "winget/Cadence.Cadence.installer.yaml").write_text(
        render_winget_installer(version, sha_win)
    )
    (out_dir / "scoop/cadence.json").write_text(render_scoop(version, sha_win))
    (out_dir / "aur/PKGBUILD").write_text(render_aur_pkgbuild(version, sha_linux))
    (out_dir / "aur/.SRCINFO").write_text(render_aur_srcinfo(version, sha_linux))
    (out_dir / "flatpak/dev.cadence.desktop.yml").write_text(
        render_flatpak_manifest(version, sha_linux)
    )


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", required=True, help="Release version without leading v (e.g. 0.3.0)")
    parser.add_argument("--sha-dir", type=Path, help="Directory with release *.sha256 files")
    parser.add_argument("--out-dir", type=Path, default=ROOT / "packaging")
    args = parser.parse_args()

    version = args.version.lstrip("v")
    digests = parse_sha256_dir(args.sha_dir) if args.sha_dir else {}
    placeholder = "0" * 64
    sha_mac = digests.get(f"Cadence_{version}_aarch64.dmg", placeholder)
    sha_win = digests.get(f"cadence-desktop_{version}_x64-setup.exe", placeholder)
    sha_linux = digests.get(f"Cadence_{version}_x86_64-linux.tar.gz", placeholder)

    write_manifests(args.out_dir, version, sha_mac, sha_win, sha_linux)


if __name__ == "__main__":
    main()
