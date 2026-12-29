"""Unit tests for tools/gguf-q3/package.py v0.4 parameterization, verification, and bundling."""
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import unittest
import zipfile

HERE = Path(__file__).resolve().parent
SCRIPT = HERE / "package.py"
Q3_TOML = HERE / "q3.toml"
MODEL_NAME = "nano-Q3_K_M-text.gguf"


def sha256(path: Path) -> str:
    with path.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


class PackageTest(unittest.TestCase):
    def _make_work_tree(self, root: Path, with_onnx: bool = True):
        work = root / "work"
        out = root / "out"
        out.mkdir(parents=True)

        # Synthetic model matching q3.toml filename.
        model = out / MODEL_NAME
        model.write_bytes(b"synthetic-q3-model")

        # Synthetic desktop binaries + matching helper magic bytes (MZ / ELF).
        win_desktop = root / "win-cadence-desktop.exe"
        win_desktop.write_bytes(b"MZ-synthetic-windows-desktop")
        linux_desktop = root / "linux-cadence-desktop"
        linux_desktop.write_bytes(b"\x7fELF-synthetic-linux-desktop")

        win_host = work / "rust/x86_64-pc-windows-gnu/release/cadence-gguf-host.exe"
        win_host.parent.mkdir(parents=True)
        win_host.write_bytes(b"MZ-synthetic-windows-helper")

        linux_host = work / "rust/x86_64-unknown-linux-gnu/release/cadence-gguf-host"
        linux_host.parent.mkdir(parents=True)
        linux_host.write_bytes(b"\x7fELF-synthetic-linux-helper")

        # License fixtures expected by package.py.
        for rel in (
            "transcribe/LICENSE",
            "transcribe/ggml/LICENSE",
            "transcribe/THIRD-PARTY-LICENSES.md",
            "Apache-2.0.txt",
            "mingw-COPYING",
            "tools/lib/python3.12/site-packages/ziglang/lib/libcxx/LICENSE.TXT",
            "tools/lib/python3.12/site-packages/ziglang/lib/libcxxabi/LICENSE.TXT",
        ):
            p = work / rel
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(f"license for {rel}\n")

        onnx = None
        if with_onnx:
            onnx = root / "hey_cadence.onnx"
            onnx.write_bytes(b"synthetic-onnx-wakeword")

        return work, out, model, win_desktop, linux_desktop, onnx

    def _run_packager(self, *args: str, env_override: dict | None = None):
        env = os.environ.copy()
        if env_override:
            env.update(env_override)
        return subprocess.run(
            [sys.executable, str(SCRIPT), *args],
            capture_output=True,
            text=True,
            env=env,
        )

    def test_q3_toml_metadata_and_repo_onnx_digest_are_pinned(self):
        data = tomllib.loads(Q3_TOML.read_text())
        self.assertEqual(list(data), ["nano-q3-gguf"])
        entry = data["nano-q3-gguf"]
        self.assertEqual(entry["family"], "cohere")
        self.assertEqual(entry["runtime"], "gguf")
        self.assertEqual(entry["license"], "Apache-2.0")
        self.assertNotIn("/resolve/main", entry["source"])
        self.assertEqual(len(entry["files"][MODEL_NAME]), 64)

        repo_onnx = HERE.parents[1] / "desktop/assets/hey_cadence.onnx"
        self.assertTrue(repo_onnx.is_file())
        sys.path.insert(0, str(HERE))
        try:
            import package as pkg
            self.assertEqual(pkg.DEFAULT_VERSION, "0.4.0")
            self.assertEqual(sha256(repo_onnx), pkg.HEY_CADENCE_SHA256)
        finally:
            sys.path.pop(0)

    def test_default_v0_4_0_archives_manifest_readme_models_toml_and_onnx(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            work, out, model, win, linux, onnx = self._make_work_tree(root, with_onnx=True)
            res = self._run_packager(
                str(work),
                str(win),
                str(linux),
                "--out",
                str(out),
                "--onnx",
                str(onnx),
                "--allow-unpinned",
            )
            self.assertEqual(res.returncode, 0, f"stdout={res.stdout}\nstderr={res.stderr}")

            win_zip = out / "Cadence-0.4.0-Q3-Windows-x64.zip"
            linux_tar = out / "Cadence-0.4.0-Q3-Linux-x64.tar.gz"
            manifest = out / "Cadence-0.4.0-Q3.sha256"
            self.assertTrue(win_zip.is_file())
            self.assertTrue(linux_tar.is_file())
            self.assertTrue(manifest.is_file())

            # Manifest lines must match exact file digests and names.
            expected = {
                model.name: sha256(model),
                win_zip.name: sha256(win_zip),
                linux_tar.name: sha256(linux_tar),
            }
            lines = [ln for ln in manifest.read_text().splitlines() if ln.strip()]
            parsed = dict(reversed(ln.split("  ", 1)) for ln in lines)
            self.assertEqual(parsed, expected)

            q3_bytes = Q3_TOML.read_bytes()

            # Inspect Windows archive.
            with zipfile.ZipFile(win_zip) as zf:
                names = set(zf.namelist())
                prefix = "Cadence-0.4.0-Q3-Windows-x64/"
                self.assertIn(prefix + "bin/hey_cadence.onnx", names)
                self.assertEqual(zf.read(prefix + "bin/hey_cadence.onnx"), onnx.read_bytes())
                self.assertEqual(zf.read(prefix + "bin/models.toml"), q3_bytes)
                readme = zf.read(prefix + "README.txt").decode()
                self.assertIn("v0.4.0", readme)
                self.assertNotIn("v0.3.", readme)
                sums = zf.read(prefix + "SHA256SUMS").decode()
                self.assertIn(f"{sha256(onnx)}  bin/hey_cadence.onnx", sums)

            # Inspect Linux archive.
            with tarfile.open(linux_tar, "r:gz") as tf:
                names = set(tf.getnames())
                prefix = "Cadence-0.4.0-Q3-Linux-x64/"
                self.assertIn(prefix + "bin/hey_cadence.onnx", names)
                self.assertEqual(tf.extractfile(prefix + "bin/hey_cadence.onnx").read(), onnx.read_bytes())
                self.assertEqual(tf.extractfile(prefix + "bin/models.toml").read(), q3_bytes)
                readme = tf.extractfile(prefix + "README.txt").read().decode()
                self.assertIn("v0.4.0", readme)
                self.assertNotIn("v0.3.", readme)
                sums = tf.extractfile(prefix + "SHA256SUMS").read().decode()
                self.assertIn(f"{sha256(onnx)}  bin/hey_cadence.onnx", sums)

    def test_optional_onnx_omitted_when_missing_under_allow_unpinned(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            work, out, _model, win, linux, _ = self._make_work_tree(root, with_onnx=False)
            missing_onnx = root / "does-not-exist.onnx"
            res = self._run_packager(
                str(work),
                str(win),
                str(linux),
                "--version",
                "0.4.1",
                "--out",
                str(out),
                "--onnx",
                str(missing_onnx),
                "--allow-unpinned",
            )
            self.assertEqual(res.returncode, 0, f"stdout={res.stdout}\nstderr={res.stderr}")
            win_zip = out / "Cadence-0.4.1-Q3-Windows-x64.zip"
            linux_tar = out / "Cadence-0.4.1-Q3-Linux-x64.tar.gz"
            with zipfile.ZipFile(win_zip) as zf:
                self.assertNotIn("Cadence-0.4.1-Q3-Windows-x64/bin/hey_cadence.onnx", zf.namelist())
            with tarfile.open(linux_tar, "r:gz") as tf:
                self.assertNotIn("Cadence-0.4.1-Q3-Linux-x64/bin/hey_cadence.onnx", tf.getnames())

    def test_pinned_mode_enforces_binary_and_onnx_digests(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            work, out, _model, win, linux, onnx = self._make_work_tree(root, with_onnx=True)
            # Without --allow-unpinned and without SHAs: must fail.
            res = self._run_packager(
                str(work),
                str(win),
                str(linux),
                "--version",
                "0.4.0",
                "--out",
                str(out),
            )
            self.assertNotEqual(res.returncode, 0)

            # Wrong --win-sha with --allow-unpinned must still fail digest check.
            bad = self._run_packager(
                str(work),
                str(win),
                str(linux),
                "--version",
                "0.4.0",
                "--out",
                str(out),
                "--win-sha",
                "0" * 64,
                "--linux-sha",
                sha256(linux),
                "--allow-unpinned",
            )
            self.assertNotEqual(bad.returncode, 0)

            # Pinned package() rejects corrupted onnx when allow_unpinned=False.
            sys.path.insert(0, str(HERE))
            try:
                import package as pkg
                with self.assertRaises(ValueError):
                    pkg.package(
                        work,
                        win,
                        True,
                        version="0.4.0",
                        expected_sha=sha256(win),
                        allow_unpinned=False,
                        out=out,
                        onnx=onnx,
                        onnx_sha="f" * 64,
                    )
                with self.assertRaises(FileNotFoundError):
                    pkg.package(
                        work,
                        win,
                        True,
                        version="0.4.0",
                        expected_sha=sha256(win),
                        allow_unpinned=False,
                        out=out,
                        onnx=root / "missing.onnx",
                    )
            finally:
                sys.path.pop(0)

            # Matching explicit SHAs succeed with --allow-unpinned (for synthetic model).
            ok = self._run_packager(
                str(work),
                str(win),
                str(linux),
                "--version",
                "0.4.0",
                "--out",
                str(out),
                "--win-sha",
                sha256(win),
                "--linux-sha",
                sha256(linux),
                "--onnx",
                str(onnx),
                "--allow-unpinned",
            )
            self.assertEqual(ok.returncode, 0, f"stdout={ok.stdout}\nstderr={ok.stderr}")
            self.assertTrue((out / "Cadence-0.4.0-Q3.sha256").is_file())


if __name__ == "__main__":
    unittest.main()
