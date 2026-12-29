import os
import stat
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent
SESSION = ROOT / "wayland-session.sh"
E2E = ROOT / "wayland-e2e.sh"


class WaylandHarnessContractTests(unittest.TestCase):
    def test_scripts_exist_are_executable_and_parse_with_bash(self):
        for script in (SESSION, E2E):
            self.assertTrue(script.is_file(), f"missing {script.name}")
            mode = os.stat(script).st_mode
            self.assertTrue(mode & stat.S_IXUSR, f"{script.name} must be executable")
            res = subprocess.run(["bash", "-n", str(script)], capture_output=True, text=True)
            self.assertEqual(res.returncode, 0, f"bash -n failed for {script.name}: {res.stderr}")

    def test_session_script_requires_command_argument(self):
        res = subprocess.run([str(SESSION)], capture_output=True, text=True)
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("usage:", res.stderr.lower())

    def test_session_script_enforces_isolation_accessibility_and_cleanup(self):
        body = SESSION.read_text(encoding="utf-8")
        for token in (
            "gnome-shell --headless --wayland --no-x11",
            "dbus-run-session",
            "XDG_RUNTIME_DIR",
            "toolkit-accessibility=true",
            "CADENCE_EXPERIMENTAL_INSERT=1",
            "CADENCE_LINUX_INPUT=mutter",
            "LIBGL_ALWAYS_SOFTWARE",
            "NO_AT_BRIDGE=0",
            "fusermount3",
            "trap ",
        ):
            self.assertIn(token, body, f"missing {token!r} in wayland-session.sh")
        self.assertNotIn('CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-}"', body)

    def test_e2e_script_invokes_insert_linux_and_checks_received_text(self):
        body = E2E.read_text(encoding="utf-8")
        for token in (
            "wayland-session.sh",
            "insert_linux",
            "CADENCE_EXPERIMENTAL_INSERT",
            "Hello from Cadence Wayland",
        ):
            self.assertIn(token, body, f"missing {token!r} in wayland-e2e.sh")


if __name__ == "__main__":
    unittest.main()
