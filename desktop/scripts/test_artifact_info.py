"""No credentials, installers, models or GUI required."""
import hashlib
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from artifact_info import ROOT, check_bundle, provenance, write_metadata


class ReleaseTests(unittest.TestCase):
    def test_debian_resource_directory_shares_the_binary_name(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            binaries = root / "usr/bin"
            resources = root / "usr/lib/cadence-desktop"
            binaries.mkdir(parents=True)
            resources.mkdir(parents=True)
            for name in ("models.toml", "LICENSE"):
                (resources / name).write_bytes((ROOT / name).read_bytes())
            (resources / "hey_cadence.onnx").write_bytes((ROOT / "desktop/assets/hey_cadence.onnx").read_bytes())
            for name in ("cadence-desktop", "cadence-gguf-host"):
                (binaries / name).write_bytes(b"fixture")
            check_bundle(root, ROOT / "models.toml", "linux")
            (resources / "cadence-desktop").write_bytes(b"duplicate")
            with self.assertRaisesRegex(ValueError, "Expected one cadence-desktop"):
                check_bundle(root, ROOT / "models.toml", "linux")

    def test_manifest_and_hosts_required(self):
        with tempfile.TemporaryDirectory() as temp:
            d = Path(temp)
            source = d / "models.toml"
            source.write_text("source")
            for platform in ("mac", "windows", "linux"):
                app = d / platform
                mac = platform == "mac"
                resources = app / "Contents/Resources" if mac else app
                binaries = app / "Contents/MacOS" if mac else app
                resources.mkdir(parents=True)
                binaries.mkdir(parents=True, exist_ok=True)
                suffix = ".exe" if platform == "windows" else ""
                (resources / "models.toml").write_text("source")
                (resources / "LICENSE").write_bytes((ROOT / "LICENSE").read_bytes())
                (resources / "hey_cadence.onnx").write_bytes((ROOT / "desktop/assets/hey_cadence.onnx").read_bytes())
                (binaries / ("cadence-desktop" + suffix)).write_text("desktop")
                if mac:
                    (binaries / "cadence-apple-host").write_text("apple")
                    (binaries / "cadence-engine-host").write_text("mlx")
                    (resources / "mlx.metallib").write_text("metal")
                with self.assertRaises(ValueError):
                    check_bundle(app, source, platform)
                (binaries / ("cadence-gguf-host" + suffix)).write_text("gguf")
                check_bundle(app, source, platform)
                (resources / "models.toml").write_text("stale")
                with self.assertRaisesRegex(ValueError, "differs"):
                    check_bundle(app, source, platform)

    def test_final_digests_include_provenance_and_require_every_file(self):
        with tempfile.TemporaryDirectory() as temp:
            d = Path(temp)
            info = {"product": "desktop", "version": "0.2.1", "target": "test"}
            (d / "one").write_bytes(b"final bytes")
            with self.assertRaises(ValueError):
                write_metadata(d, info, ["one", "absent"])
            write_metadata(d, info, ["one"])
            metadata = next(d.glob("*.build.json"))
            expected = hashlib.sha256(b"final bytes").hexdigest()
            self.assertEqual(json.loads(metadata.read_text())["assets"], {"one": expected})
            self.assertEqual(next(d.glob("*.sha256")).read_text().splitlines(), [
                f"{expected}  one", f"{hashlib.sha256(metadata.read_bytes()).hexdigest()}  {metadata.name}"
            ])

    @patch.dict(os.environ, {"GITHUB_REF_TYPE": "tag", "GITHUB_REF_NAME": "v0.0.0-wrong"})
    def test_wrong_tag_rejected(self):
        for product in ("desktop", "mcp"):
            with self.assertRaisesRegex(ValueError, "release tag"):
                provenance(product)
