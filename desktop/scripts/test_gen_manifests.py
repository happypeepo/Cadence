"""Tests for Homebrew, Winget, Scoop, AUR, and Flatpak manifest generation."""

import json
from pathlib import Path
import tempfile
import unittest

from gen_manifests import parse_sha256_dir, write_manifests


class ManifestGeneratorTests(unittest.TestCase):
    def test_parses_sha256_dir_and_renders_all_package_managers(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sha_dir = root / "dist"
            sha_dir.mkdir()
            mac_sha = "1" * 64
            win_sha = "a" * 64
            lin_sha = "b" * 64
            (sha_dir / "cadence-desktop-0.3.0-aarch64-apple-darwin.sha256").write_text(
                f"{mac_sha}  Cadence_0.3.0_aarch64.dmg\n"
            )
            (sha_dir / "cadence-desktop-0.3.0-x86_64-pc-windows-msvc.sha256").write_text(
                f"{win_sha}  cadence-desktop_0.3.0_x64-setup.exe\n"
            )
            (sha_dir / "cadence-desktop-0.3.0-x86_64-unknown-linux-gnu.sha256").write_text(
                f"{lin_sha}  Cadence_0.3.0_x86_64-linux.tar.gz\n"
            )

            digests = parse_sha256_dir(sha_dir)
            out_dir = root / "packaging"
            write_manifests(
                out_dir,
                "0.3.0",
                digests["Cadence_0.3.0_aarch64.dmg"],
                digests["cadence-desktop_0.3.0_x64-setup.exe"],
                digests["Cadence_0.3.0_x86_64-linux.tar.gz"],
            )

            brew = (out_dir / "homebrew/cadence.rb").read_text()
            self.assertIn(f'sha256 "{mac_sha}"', brew)
            self.assertIn('version "0.3.0"', brew)

            winget = (out_dir / "winget/Cadence.Cadence.installer.yaml").read_text()
            self.assertIn(win_sha.upper(), winget)

            scoop = json.loads((out_dir / "scoop/cadence.json").read_text())
            self.assertEqual(scoop["version"], "0.3.0")
            self.assertEqual(scoop["architecture"]["64bit"]["hash"], win_sha)

            pkgbuild = (out_dir / "aur/PKGBUILD").read_text()
            self.assertIn(lin_sha, pkgbuild)
            self.assertIn("hey_cadence.onnx", pkgbuild)

            flatpak = (out_dir / "flatpak/dev.cadence.desktop.yml").read_text()
            self.assertIn(lin_sha, flatpak)
            self.assertIn("org.freedesktop.portal.Desktop", flatpak)
