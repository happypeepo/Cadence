"""Unit tests for tools/testing/run_smoke.py (no real Cadence binary needed)."""
from __future__ import annotations

import json
import os
import stat
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import run_smoke  # noqa: E402


FAKE_CLI_V04 = """#!/usr/bin/env python3
import json, os, sys
args = sys.argv[1:]
if "--version" in args:
    print("cadence-desktop 0.4.0")
elif "--help" in args:
    print("Usage: cadence-desktop --toggle --cancel --last --status --history --dictate --transcribe --notes --check-update --diarize permissions look")
elif "--status" in args:
    print("Cadence desktop app is not running (failed to connect)", file=sys.stderr)
    sys.exit(2)
elif args == ["permissions"]:
    print("microphone: granted\\naccessibility: granted\\nscreen_recording: denied")
elif args == ["look"]:
    print("focused_app: none\\nis_secure_field: false\\neditable_target: false")
elif "--history" in args:
    print("Cadence desktop app is not running (failed to connect)", file=sys.stderr)
    sys.exit(2)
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
    assert "XDG_STATE_HOME" in os.environ
    print(json.dumps({"status": "up_to_date", "current": "0.4.0", "latest": "0.4.0"}))
else:
    print(f"error: unknown option `{args[0] if args else ''}`", file=sys.stderr)
    sys.exit(1)
"""

FAKE_CLI_LEGACY = """#!/usr/bin/env python3
import json, sys
args = sys.argv[1:]
if "--version" in args:
    print("cadence-desktop 0.3.1")
elif "--help" in args:
    print("Usage: cadence-desktop --toggle --cancel --status --history --transcribe --notes --check-update --diarize")
elif "--status" in args or "--history" in args:
    print("Cadence desktop app is not running (failed to connect)", file=sys.stderr)
    sys.exit(2)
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
    print(json.dumps({"status": "up_to_date", "current": "0.3.1", "latest": "0.3.1"}))
else:
    print(f"error: unknown option `{args[0] if args else ''}` (run with --help for usage)", file=sys.stderr)
    sys.exit(1)
"""

FAKE_CLI_BROKEN_DIAG = FAKE_CLI_V04.replace(
    'print("focused_app: none\\nis_secure_field: false\\neditable_target: false")',
    'print("panic: focus probe failed", file=sys.stderr); sys.exit(1)',
)


class RunSmokeTests(unittest.TestCase):
    def _write_fake_bin(self, directory: Path, content: str = FAKE_CLI_V04, name: str = "fake-cadence") -> Path:
        if os.name == "nt":
            py_script = directory / f"{name}.py"
            py_script.write_text(content, encoding="utf-8")
            cmd_wrapper = directory / f"{name}.cmd"
            cmd_wrapper.write_text(
                f'@echo off\r\n"{sys.executable}" "%~dp0{name}.py" %*\r\n',
                encoding="utf-8",
            )
            return cmd_wrapper
        script = directory / name
        script.write_text(content, encoding="utf-8")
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

    def test_all_groups_pass_with_v04_fake_cli_and_write_reports(self) -> None:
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
            for check_id in ("T1.1a", "T1.1b", "T1.6", "T1.9", "T4.1", "T5.7", "T6.4", "T6.7", "T7.6", "T8.1", "T8.2"):
                self.assertIn(check_id, md)
            data = json.loads(json_out.read_text(encoding="utf-8"))
            self.assertEqual(len(data["results"]), 11)
            self.assertTrue(all(r["status"] == "PASS" for r in data["results"]))

    def test_legacy_cli_skips_unadvertised_v04_diagnostics_cleanly(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            fake = self._write_fake_bin(Path(tmp), FAKE_CLI_LEGACY)
            _, results = run_smoke.run_checks(fake, run_smoke.parse_groups("all"), skip_network=True)
            by_id = {r.check_id: r for r in results}
            self.assertEqual(by_id["T1.9"].status, "SKIP")
            self.assertEqual(by_id["T7.6"].status, "SKIP")
            self.assertEqual(by_id["T8.1"].status, "SKIP")
            self.assertEqual(by_id["T4.1"].status, "PASS")
            self.assertEqual(by_id["T8.2"].status, "PASS")
            self.assertFalse(any(r.status == "FAIL" for r in results))

    def test_advertised_diagnostic_failure_returns_nonzero(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            fake = self._write_fake_bin(Path(tmp), FAKE_CLI_BROKEN_DIAG)
            code = run_smoke.main(["--bin", str(fake), "--groups", "7"])
            self.assertEqual(code, 1)

    def test_skip_network_marks_update_check_skipped_but_keeps_default_check(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            fake = self._write_fake_bin(Path(tmp))
            _, results = run_smoke.run_checks(fake, {8}, skip_network=True)
            by_id = {r.check_id: r for r in results}
            self.assertEqual(by_id["T8.1"].status, "SKIP")
            self.assertEqual(by_id["T8.2"].status, "PASS")

    def test_parse_groups_validation(self) -> None:
        self.assertEqual(run_smoke.parse_groups("1, 6,8"), {1, 6, 8})
        self.assertEqual(run_smoke.parse_groups("all"), {1, 4, 5, 6, 7, 8})
        with self.assertRaises(ValueError):
            run_smoke.parse_groups("9")

    def test_write_fake_bin_generates_cmd_wrapper_on_windows(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            with mock.patch.object(os, "name", "nt"):
                wrapper = self._write_fake_bin(tmp_path, name="fake-win")
            self.assertEqual(wrapper.name, "fake-win.cmd")
            self.assertTrue((tmp_path / "fake-win.py").is_file())
            cmd_body = wrapper.read_text(encoding="utf-8")
            self.assertIn("@echo off", cmd_body)
            self.assertIn(sys.executable, cmd_body)
            self.assertIn("%~dp0fake-win.py", cmd_body)

    def test_isolated_env_overrides_config_and_state_dirs(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            profile = Path(tmp) / "p"
            env = run_smoke.isolated_env(profile)
            self.assertTrue(env["XDG_CONFIG_HOME"].startswith(str(profile)))
            self.assertTrue(env["XDG_STATE_HOME"].startswith(str(profile)))
            self.assertTrue(env["APPDATA"].startswith(str(profile)))
            self.assertNotEqual(env["XDG_CONFIG_HOME"], os.environ.get("XDG_CONFIG_HOME"))


if __name__ == "__main__":
    unittest.main()
