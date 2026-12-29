#!/usr/bin/env python3
"""Safe, isolated CLI smoke harness for Cadence Windows & Linux contributor testing.

Runs non-destructive checks against a `cadence-desktop` binary using a temporary
isolated config/state/profile directory (never touches your real profile, history,
notes, or Wayland restore token). Pure Python 3 stdlib — runs identically on
Windows, Linux, and macOS without requiring interactive hardware.
"""
from __future__ import annotations

import argparse
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import wave
from dataclasses import asdict, dataclass
from pathlib import Path


@dataclass
class CheckResult:
    group: int
    check_id: str
    title: str
    status: str  # PASS | FAIL | SKIP | WARN
    detail: str
    exit_code: int | None = None


def collect_env() -> dict[str, str]:
    """Collect sanitized environment metadata (no usernames, hostnames, or home paths)."""
    env = {
        "os": platform.system(),
        "release": platform.release(),
        "arch": platform.machine(),
        "python": platform.python_version(),
        "display_server": os.environ.get("XDG_SESSION_TYPE", "n/a") if platform.system() == "Linux" else "desktop",
        "desktop": os.environ.get("XDG_CURRENT_DESKTOP", "n/a") if platform.system() == "Linux" else platform.system(),
        "wayland_display": "set" if os.environ.get("WAYLAND_DISPLAY") else "none",
        "x11_display": "set" if os.environ.get("DISPLAY") else "none",
        "ffmpeg": "present" if shutil.which("ffmpeg") else "missing",
    }
    if platform.system() == "Linux":
        env["wl_copy"] = "present" if shutil.which("wl-copy") else "missing"
        env["wl_paste"] = "present" if shutil.which("wl-paste") else "missing"
        env["wtype"] = "present" if shutil.which("wtype") else "missing"
        env["xdotool"] = "present" if shutil.which("xdotool") else "missing"
        env["xkb_layout"] = os.environ.get("XKB_DEFAULT_LAYOUT", "unset")
        if shutil.which("pactl"):
            try:
                proc = subprocess.run(
                    ["pactl", "list", "sources", "short"],
                    capture_output=True,
                    text=True,
                    timeout=5,
                )
                count = sum(1 for line in proc.stdout.splitlines() if ".monitor" in line)
                env["pactl_monitors"] = str(count)
            except (OSError, subprocess.SubprocessError):
                env["pactl_monitors"] = "error"
        else:
            env["pactl_monitors"] = "pactl-missing"
    return env


def isolated_env(profile_dir: Path) -> dict[str, str]:
    """Return a copy of os.environ pointing Cadence config/data/state to a temp dir."""
    child_env = dict(os.environ)
    child_env["XDG_CONFIG_HOME"] = str(profile_dir / "config")
    child_env["XDG_DATA_HOME"] = str(profile_dir / "data")
    child_env["XDG_CACHE_HOME"] = str(profile_dir / "cache")
    child_env["XDG_STATE_HOME"] = str(profile_dir / "state")
    child_env["APPDATA"] = str(profile_dir / "appdata")
    child_env["LOCALAPPDATA"] = str(profile_dir / "localappdata")
    return child_env


def run_cmd(binary: Path, args: list[str], env: dict[str, str], timeout: int = 20) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [str(binary), *args],
        env=env,
        capture_output=True,
        text=True,
        timeout=timeout,
    )


def first_line(text: str, limit: int = 160) -> str:
    for line in text.splitlines():
        stripped = line.strip()
        if stripped:
            return stripped[:limit]
    return ""


def make_test_wav(path: Path, seconds: float = 0.5, sample_rate: int = 16_000) -> None:
    """Write a tiny silent 16 kHz mono PCM16 WAV file."""
    frames = int(seconds * sample_rate)
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sample_rate)
        wf.writeframes(b"\x00\x00" * frames)


def make_truncated_mp4(path: Path) -> None:
    """Write a deliberately corrupt/truncated MP4 stub."""
    path.write_bytes(b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42isom\x00\x00\x00\x10mdatTRUNC")


def parse_groups(spec: str) -> set[int]:
    if spec.strip().lower() == "all":
        return {1, 4, 5, 6, 7, 8}
    groups = set()
    for part in spec.split(","):
        val = int(part.strip())
        if val not in range(1, 9):
            raise ValueError(f"Group out of range (1-8): {val}")
        groups.add(val)
    return groups


def _help_advertises(help_text: str, subcommand: str) -> bool:
    return bool(re.search(rf"(?:^|\s){re.escape(subcommand)}(?:\s|$)", help_text))


def _is_unknown_subcommand(output: str) -> bool:
    low = output.lower()
    return "unknown option" in low or "unknown command" in low or "unrecognized" in low


def _probe_help(binary: Path, env: dict[str, str]) -> tuple[int | None, str]:
    try:
        p = run_cmd(binary, ["--help"], env)
        return p.returncode, p.stdout + p.stderr
    except (OSError, subprocess.SubprocessError) as exc:
        return None, str(exc)[:160]


def _read_settings_if_present(profile_dir: Path) -> dict | None:
    for candidate in (
        profile_dir / "config" / "dev.cadence.desktop" / "settings.json",
        profile_dir / "appdata" / "dev.cadence.desktop" / "settings.json",
    ):
        if candidate.is_file():
            try:
                data = json.loads(candidate.read_text(encoding="utf-8"))
                if isinstance(data, dict):
                    return data
            except (OSError, json.JSONDecodeError):
                return None
    return None


def run_checks(binary: Path, groups: set[int], skip_network: bool = False) -> tuple[dict[str, str], list[CheckResult]]:
    if not binary.exists():
        raise FileNotFoundError(f"Binary not found: {binary}")

    env_info = collect_env()
    results: list[CheckResult] = []

    with tempfile.TemporaryDirectory(prefix="cadence-smoke-") as tmp:
        tmp_path = Path(tmp)
        profile_dir = tmp_path / "profile"
        proc_env = isolated_env(profile_dir)

        help_code, help_text = _probe_help(binary, proc_env)

        if 1 in groups:
            # T1.1a: --version
            try:
                p = run_cmd(binary, ["--version"], proc_env)
                ok = p.returncode == 0 and bool((p.stdout + p.stderr).strip())
                results.append(CheckResult(1, "T1.1a", "`--version` exits 0", "PASS" if ok else "FAIL", first_line(p.stdout or p.stderr), p.returncode))
            except (OSError, subprocess.SubprocessError) as exc:
                results.append(CheckResult(1, "T1.1a", "`--version` exits 0", "FAIL", str(exc)[:160]))

            # T1.1b: --help
            if help_code is None:
                results.append(CheckResult(1, "T1.1b", "`--help` lists core CLI flags", "FAIL", help_text))
            else:
                has_flags = all(flag in help_text for flag in ("--toggle", "--transcribe", "--notes", "--check-update"))
                status = "PASS" if help_code == 0 and has_flags else "WARN" if help_code == 0 else "FAIL"
                results.append(CheckResult(1, "T1.1b", "`--help` lists core CLI flags", status, "flags present" if has_flags else first_line(help_text), help_code))

            # T1.6: --status --json fails cleanly when app is not running (no GUI spawn/hang)
            try:
                p = run_cmd(binary, ["--status", "--json"], proc_env)
                combined = (p.stdout + p.stderr).strip()
                clean_offline = p.returncode == 2 or (
                    p.returncode != 0 and any(k in combined.lower() for k in ("not running", "failed to connect", "pipe", "socket"))
                )
                results.append(
                    CheckResult(
                        1,
                        "T1.6",
                        "`--status --json` reports not-running cleanly",
                        "PASS" if clean_offline else "FAIL",
                        first_line(combined) or f"exit {p.returncode}",
                        p.returncode,
                    )
                )
            except (OSError, subprocess.SubprocessError) as exc:
                results.append(CheckResult(1, "T1.6", "`--status --json` reports not-running cleanly", "FAIL", str(exc)[:160]))

            # T1.9: `permissions` diagnostic subcommand (non-interactive, no --ask)
            advertised_perms = _help_advertises(help_text, "permissions")
            try:
                p = run_cmd(binary, ["permissions"], proc_env)
                combined = (p.stdout + p.stderr).strip()
                if p.returncode == 0 and bool(combined):
                    results.append(CheckResult(1, "T1.9", "`permissions` diagnostic runs non-interactively", "PASS", first_line(combined), p.returncode))
                elif not advertised_perms and _is_unknown_subcommand(combined):
                    results.append(CheckResult(1, "T1.9", "`permissions` diagnostic runs non-interactively", "SKIP", "subcommand not present in this build", p.returncode))
                else:
                    results.append(CheckResult(1, "T1.9", "`permissions` diagnostic runs non-interactively", "FAIL", first_line(combined) or f"exit {p.returncode}", p.returncode))
            except (OSError, subprocess.SubprocessError) as exc:
                results.append(CheckResult(1, "T1.9", "`permissions` diagnostic runs non-interactively", "FAIL", str(exc)[:160]))

        if 4 in groups:
            # T4.1: Draw disabled by default & --history --json leaks no Draw attachment paths on fresh profile
            try:
                p = run_cmd(binary, ["--history", "--json"], proc_env)
                combined = (p.stdout + p.stderr).strip()
                settings = _read_settings_if_present(profile_dir)
                draw_off = settings is None or not bool(settings.get("draw_enabled", False))
                gated_or_empty = p.returncode != 0 or combined in ("", "[]", '{"entries":[]}') or "attachments" not in combined
                ok = draw_off and gated_or_empty
                detail = first_line(combined) or "draw_enabled off by default"
                results.append(
                    CheckResult(
                        4,
                        "T4.1",
                        "Draw default-off & `--history --json` safe on fresh profile",
                        "PASS" if ok else "FAIL",
                        detail,
                        p.returncode,
                    )
                )
            except (OSError, subprocess.SubprocessError) as exc:
                results.append(CheckResult(4, "T4.1", "Draw default-off & `--history --json` safe on fresh profile", "FAIL", str(exc)[:160]))

        if 5 in groups:
            # T5.7: --notes --json must fail closed / stay gated on a fresh private profile
            try:
                p = run_cmd(binary, ["--notes", "--json"], proc_env)
                combined = (p.stdout + p.stderr).strip()
                gated = p.returncode != 0 or combined in ("", "[]") or "allow_notes_read" in combined.lower() or "disabled" in combined.lower() or "error" in combined.lower()
                results.append(
                    CheckResult(
                        5,
                        "T5.7",
                        "`--notes --json` gated on fresh profile",
                        "PASS" if gated else "FAIL",
                        first_line(combined) or "(empty)",
                        p.returncode,
                    )
                )
            except (OSError, subprocess.SubprocessError) as exc:
                results.append(CheckResult(5, "T5.7", "`--notes --json` gated on fresh profile", "FAIL", str(exc)[:160]))

        if 6 in groups:
            wav_path = tmp_path / "silence_16k.wav"
            mp4_path = tmp_path / "truncated.mp4"
            make_test_wav(wav_path)
            make_truncated_mp4(mp4_path)

            # T6.4: truncated MP4 must fail cleanly (never silent exit 0)
            try:
                p = run_cmd(binary, ["--transcribe", str(mp4_path), "--engine", "nano-q4-gguf"], proc_env, timeout=30)
                combined = (p.stdout + p.stderr).strip()
                if p.returncode != 0:
                    detail = first_line(combined) or "non-zero exit"
                    status = "PASS"
                else:
                    detail = "unexpected exit 0 on truncated MP4"
                    status = "FAIL"
                results.append(CheckResult(6, "T6.4", "Truncated `.mp4` fails cleanly", status, detail, p.returncode))
            except (OSError, subprocess.SubprocessError) as exc:
                results.append(CheckResult(6, "T6.4", "Truncated `.mp4` fails cleanly", "FAIL", str(exc)[:160]))

            # T6.7: --diarize CLI flag accepted cleanly (or fails cleanly when model absent)
            try:
                p = run_cmd(binary, ["--transcribe", str(wav_path), "--engine", "nano-q4-gguf", "--diarize"], proc_env, timeout=30)
                combined = (p.stdout + p.stderr).strip()
                unknown_flag = "unknown" in combined.lower() and "diarize" in combined.lower()
                status = "FAIL" if unknown_flag else "PASS"
                results.append(CheckResult(6, "T6.7", "`--diarize` flag recognized", status, first_line(combined) or "(ok)", p.returncode))
            except (OSError, subprocess.SubprocessError) as exc:
                results.append(CheckResult(6, "T6.7", "`--diarize` flag recognized", "FAIL", str(exc)[:160]))

        if 7 in groups:
            # T7.6: `look` focus/privacy diagnostic subcommand runs non-interactively without crashing
            advertised_look = _help_advertises(help_text, "look")
            try:
                p = run_cmd(binary, ["look"], proc_env)
                combined = (p.stdout + p.stderr).strip()
                if p.returncode == 0 and bool(combined):
                    results.append(CheckResult(7, "T7.6", "`look` focus & password-field diagnostic", "PASS", first_line(combined), p.returncode))
                elif not advertised_look and _is_unknown_subcommand(combined):
                    results.append(CheckResult(7, "T7.6", "`look` focus & password-field diagnostic", "SKIP", "subcommand not present in this build", p.returncode))
                else:
                    results.append(CheckResult(7, "T7.6", "`look` focus & password-field diagnostic", "FAIL", first_line(combined) or f"exit {p.returncode}", p.returncode))
            except (OSError, subprocess.SubprocessError) as exc:
                results.append(CheckResult(7, "T7.6", "`look` focus & password-field diagnostic", "FAIL", str(exc)[:160]))

        if 8 in groups:
            if skip_network:
                results.append(CheckResult(8, "T8.1", "`--check-update --json`", "SKIP", "--skip-network passed"))
            else:
                try:
                    p = run_cmd(binary, ["--check-update", "--json"], proc_env, timeout=30)
                    raw = p.stdout.strip()
                    try:
                        payload = json.loads(raw) if raw else None
                    except json.JSONDecodeError:
                        payload = None
                    ok = p.returncode == 0 and isinstance(payload, dict)
                    detail = f"valid JSON keys={sorted(payload.keys())}" if isinstance(payload, dict) else first_line(p.stderr or p.stdout)
                    results.append(CheckResult(8, "T8.1", "`--check-update --json` returns valid JSON", "PASS" if ok else "WARN", detail, p.returncode))
                except (OSError, subprocess.SubprocessError) as exc:
                    results.append(CheckResult(8, "T8.1", "`--check-update --json` returns valid JSON", "FAIL", str(exc)[:160]))

            # T8.2: Fresh isolated profile keeps automatic update checks off by default
            settings = _read_settings_if_present(profile_dir)
            auto_update_off = settings is None or not bool(settings.get("auto_check_updates", False))
            results.append(
                CheckResult(
                    8,
                    "T8.2",
                    "Automatic update checks off by default",
                    "PASS" if auto_update_off else "FAIL",
                    "auto_check_updates absent/false in isolated profile" if auto_update_off else "auto_check_updates enabled unexpectedly",
                    0,
                )
            )

    return env_info, results


def format_markdown(env_info: dict[str, str], results: list[CheckResult]) -> str:
    lines = [
        "### Environment",
        *(f"- **{k}:** `{v}`" for k, v in env_info.items()),
        "",
        "### Automated Smoke Results",
        "| Group | Check | Description | Status | Exit | Detail |",
        "| :---: | :---: | --- | :---: | :---: | --- |",
    ]
    for r in results:
        code = "-" if r.exit_code is None else str(r.exit_code)
        detail = r.detail.replace("|", "\\|").replace("\n", " ")
        lines.append(f"| {r.group} | `{r.check_id}` | {r.title} | **{r.status}** | `{code}` | {detail} |")
    passed = sum(1 for r in results if r.status == "PASS")
    failed = sum(1 for r in results if r.status == "FAIL")
    skipped = sum(1 for r in results if r.status == "SKIP")
    lines.append("")
    lines.append(f"Summary: **{passed} passed**, **{failed} failed**, **{skipped} skipped**, **{len(results)} total**.")
    return "\n".join(lines) + "\n"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Run safe isolated CLI smoke checks on cadence-desktop.")
    parser.add_argument("--bin", required=True, type=Path, help="Path to cadence-desktop executable.")
    parser.add_argument("--groups", default="all", help="Comma-separated groups (e.g. 1,4,5,6,7,8) or 'all'.")
    parser.add_argument("--skip-network", action="store_true", help="Skip network checks (--check-update).")
    parser.add_argument("--md-out", type=Path, help="Optional path to write Markdown report.")
    parser.add_argument("--json-out", type=Path, help="Optional path to write JSON report.")
    args = parser.parse_args(argv)

    groups = parse_groups(args.groups)
    env_info, results = run_checks(args.bin, groups, skip_network=args.skip_network)
    md = format_markdown(env_info, results)
    print(md)

    if args.md_out:
        args.md_out.write_text(md, encoding="utf-8")
    if args.json_out:
        payload = {"environment": env_info, "results": [asdict(r) for r in results]}
        args.json_out.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")

    return 1 if any(r.status == "FAIL" for r in results) else 0


if __name__ == "__main__":
    raise SystemExit(main())
