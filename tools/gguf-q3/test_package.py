"""Unit tests for tools/gguf-q3/package.py parameterization and bundling."""
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile

HERE = Path(__file__).resolve().parent
SCRIPT = HERE / "package.py"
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

    def test_version_0_3_1_archives_manifest_readme_and_onnx(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            work, out, model, win, linux, onnx = self._make_work_tree(root, with_onnx=True)
            res = self._run_packager(
                str(work),
                str(win),
                str(linux),
                "--version",
                "0.3.1",
                "--out",
                str(out),
                "--onnx",
                str(onnx),
                "--allow-unpinned",
            )
            self.assertEqual(res.returncode, 0, f"stdout={res.stdout}\nstderr={res.stderr}")

            win_zip = out / "Cadence-0.3.1-Q3-Windows-x64.zip"
            linux_tar = out / "Cadence-0.3.1-Q3-Linux-x64.tar.gz"
            manifest = out / "Cadence-0.3.1-Q3.sha256"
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

            # Inspect Windows archive.
            with zipfile.ZipFile(win_zip) as zf:
                names = set(zf.namelist())
                prefix = "Cadence-0.3.1-Q3-Windows-x64/"
                self.assertIn(prefix + "bin/hey_cadence.onnx", names)
                self.assertEqual(zf.read(prefix + "bin/hey_cadence.onnx"), onnx.read_bytes())
                readme = zf.read(prefix + "README.txt").decode()
                self.assertIn("v0.3.1", readme)
                self.assertNotIn("v0.2.2", readme)
                sums = zf.read(prefix + "SHA256SUMS").decode()
                self.assertIn(f"{sha256(onnx)}  bin/hey_cadence.onnx", sums)

            # Inspect Linux archive.
            with tarfile.open(linux_tar, "r:gz") as tf:
                names = set(tf.getnames())
                prefix = "Cadence-0.3.1-Q3-Linux-x64/"
                self.assertIn(prefix + "bin/hey_cadence.onnx", names)
                onnx_bytes = tf.extractfile(prefix + "bin/hey_cadence.onnx").read()
                self.assertEqual(onnx_bytes, onnx.read_bytes())
                readme = tf.extractfile(prefix + "README.txt").read().decode()
                self.assertIn("v0.3.1", readme)
                self.assertNotIn("v0.2.2", readme)
                sums = tf.extractfile(prefix + "SHA256SUMS").read().decode()
                self.assertIn(f"{sha256(onnx)}  bin/hey_cadence.onnx", sums)

    def test_optional_onnx_omitted_when_missing(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            work, out, _model, win, linux, _ = self._make_work_tree(root, with_onnx=False)
            missing_onnx = root / "does-not-exist.onnx"
            res = self._run_packager(
                str(work),
                str(win),
                str(linux),
                "--version",
                "0.3.1",
                "--out",
                str(out),
                "--onnx",
                str(missing_onnx),
                "--allow-unpinned",
            )
            self.assertEqual(res.returncode, 0, f"stdout={res.stdout}\nstderr={res.stderr}")
            win_zip = out / "Cadence-0.3.1-Q3-Windows-x64.zip"
            linux_tar = out / "Cadence-0.3.1-Q3-Linux-x64.tar.gz"
            with zipfile.ZipFile(win_zip) as zf:
                self.assertNotIn("Cadence-0.3.1-Q3-Windows-x64/bin/hey_cadence.onnx", zf.namelist())
            with tarfile.open(linux_tar, "r:gz") as tf:
                self.assertNotIn("Cadence-0.3.1-Q3-Linux-x64/bin/hey_cadence.onnx", tf.getnames())

    def test_rejects_unpinned_without_flag_and_accepts_explicit_shas(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            work, out, model, win, linux, onnx = self._make_work_tree(root, with_onnx=True)
            # Without --allow-unpinned and without SHAs: must fail.
            res = self._run_packager(
                str(work),
                str(win),
                str(linux),
                "--version",
                "0.3.1",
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
                "0.3.1",
                "--out",
                str(out),
                "--win-sha",
                "0" * 64,
                "--linux-sha",
                sha256(linux),
                "--allow-unpinned",
            )
            self.assertNotEqual(bad.returncode, 0)

            # Matching explicit SHAs succeed even with --allow-unpinned (for synthetic model).
            ok = self._run_packager(
                str(work),
                str(win),
                str(linux),
                "--version",
                "0.3.1",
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
            self.assertTrue((out / "Cadence-0.3.1-Q3.sha256").is_file())


if __name__ == "__main__":
    unittest.main()
