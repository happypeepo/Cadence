"""Unit tests for tools/testing/run_smoke.py (no real Cadence binary needed)."""
from __future__ import annotations

import json
import os
import stat
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import run_smoke  # noqa: E402


FAKE_CLI = """#!/usr/bin/env python3
import json, os, sys
args = sys.argv[1:]
if "--version" in args:
    print("cadence-desktop 0.3.1")
elif "--help" in args:
    print("Usage: cadence-desktop --toggle --cancel --last --dictate --transcribe --notes --check-update --diarize")
elif "--notes" in args:
    print(json.dumps({"error": "allow_notes_read disabled"}))
    sys.exit(1)
elif "--transcribe" in args and any(a.endswith(".mp4") for a in args):
    print("ffmpeg failed (1): truncated moov atom", file=sys.stderr)
    sys.exit(1)
elif "--transcribe" in args and "--diarize" in args:
    print("diarization model not installed", file=sys.stderr)
    sys.exit(1)
elif "--check-update" in args:
    assert "XDG_CONFIG_HOME" in os.environ
    print(json.dumps({"current": "0.3.1", "latest": "0.3.1", "up_to_date": True}))
else:
    sys.exit(2)
"""


class RunSmokeTests(unittest.TestCase):
    def _write_fake_bin(self, directory: Path) -> Path:
        script = directory / "fake-cadence"
        script.write_text(FAKE_CLI, encoding="utf-8")
        script.chmod(script.stat().st_mode | stat.S_IXUSR)
        return script

    def test_collect_env_contains_no_username_or_home(self) -> None:
        env = run_smoke.collect_env()
        self.assertIn("os", env)
        self.assertIn("arch", env)
        self.assertIn("ffmpeg", env)
        home = str(Path.home())
        for value in env.values():
            self.assertNotIn(home, value)

    def test_all_groups_pass_with_fake_cli_and_write_reports(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            fake = self._write_fake_bin(tmp_path)
            md_out = tmp_path / "report.md"
            json_out = tmp_path / "report.json"

            code = run_smoke.main([
                "--bin", str(fake),
                "--groups", "all",
                "--md-out", str(md_out),
                "--json-out", str(json_out),
            ])
            self.assertEqual(code, 0)
            md = md_out.read_text(encoding="utf-8")
            self.assertIn("**PASS**", md)
            self.assertIn("T1.1a", md)
            self.assertIn("T6.4", md)
            self.assertIn("T8.1", md)
            data = json.loads(json_out.read_text(encoding="utf-8"))
            self.assertEqual(len(data["results"]), 6)

    def test_skip_network_marks_update_check_skipped(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            fake = self._write_fake_bin(Path(tmp))
            _, results = run_smoke.run_checks(fake, {8}, skip_network=True)
            self.assertEqual(len(results), 1)
            self.assertEqual(results[0].status, "SKIP")

    def test_parse_groups_validation(self) -> None:
        self.assertEqual(run_smoke.parse_groups("1, 6,8"), {1, 6, 8})
        self.assertEqual(run_smoke.parse_groups("all"), {1, 5, 6, 8})
        with self.assertRaises(ValueError):
            run_smoke.parse_groups("9")

    def test_isolated_env_overrides_config_dirs(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            profile = Path(tmp) / "p"
            env = run_smoke.isolated_env(profile)
            self.assertTrue(env["XDG_CONFIG_HOME"].startswith(str(profile)))
            self.assertTrue(env["APPDATA"].startswith(str(profile)))
            self.assertNotEqual(env["XDG_CONFIG_HOME"], os.environ.get("XDG_CONFIG_HOME"))


if __name__ == "__main__":
    unittest.main()
