"""App-side supervisor: spawns engine hosts, health-checks them, hot-swaps between utterances."""

from __future__ import annotations

import os
import select
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from dataclasses import dataclass
from pathlib import Path

import numpy as np

from cadence.asr.base import Hints, Transcript
from cadence.asr.registry import is_local, load_manifest
from cadence.host.client import EngineClient, EngineDied


RUST_HOST = Path(__file__).resolve().parents[2] / "target" / "release" / "cadence-engine-host"
GGUF_HOST = RUST_HOST.with_name("cadence-gguf-host")
APPLE_HOST = Path(__file__).resolve().parents[2] / "apple" / ".build" / "release" / "cadence-apple-host"


class StartFailed(Exception):
    pass


class SwapFailed(StartFailed):
    pass


@dataclass
class HealthCheck:
    audio: np.ndarray
    expected: str          # case-insensitive substring of the transcript
    budget_s: float        # wall-clock limit for the call
    language: str | None = "en"


class _Host:
    def __init__(self, engine_id: str, proc: subprocess.Popen, tmpdir: str):
        self.engine_id, self.proc, self.tmpdir = engine_id, proc, tmpdir
        self.client: EngineClient | None = None
        self.inflight = 0


class EngineManager:
    def __init__(self, factory: str | None = None, manifest: str | None = None, health: HealthCheck | None = None,
                 ready_timeout: float = 60.0, stop_timeout: float = 10.0):
        self._extra = (["--factory", factory] if factory else []) + (["--manifest", manifest] if manifest else [])
        self._manifest = Path(manifest or "models.toml")
        self._health, self._ready_timeout, self._stop_timeout = health, ready_timeout, stop_timeout
        self._cond = threading.Condition()   # guards _current and every host's inflight
        self._swap_lock = threading.Lock()   # one start/swap/restart at a time
        self._current: _Host | None = None
        self._retiring: list[threading.Thread] = []

    @property
    def engine_id(self) -> str | None:
        return self._current.engine_id if self._current else None

    def start(self, engine_id: str) -> None:
        self._install(engine_id)

    def swap(self, engine_id: str) -> None:
        """Old host keeps serving until the new one is healthy; on failure nothing changes."""
        try:
            self._install(engine_id)
        except StartFailed as e:
            raise SwapFailed(str(e)) from e

    def restart(self) -> None:
        """Re-spawn the current engine (e.g. after EngineDied)."""
        if self._current is None:
            raise StartFailed("nothing to restart")
        self._install(self._current.engine_id)

    def transcribe(self, audio: np.ndarray, language: str | None, hints: Hints | None = None) -> Transcript:
        with self._cond:
            host = self._current
            if host is None:
                raise EngineDied("no engine running")
            host.inflight += 1
        try:
            return host.client.transcribe(audio, language, hints)
        finally:
            with self._cond:
                host.inflight -= 1
                self._cond.notify_all()

    def wait_retired(self) -> None:
        for t in list(self._retiring):
            t.join()

    def close(self) -> None:
        with self._swap_lock:
            with self._cond:
                host, self._current = self._current, None
            if host:
                self._retire(host)
            self.wait_retired()

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()

    # -- internals --

    def _install(self, engine_id: str) -> None:
        with self._swap_lock:
            new = self._launch(engine_id)
            with self._cond:
                old, self._current = self._current, new
            if old:
                t = threading.Thread(target=self._retire, args=(old,), daemon=True)
                self._retiring.append(t)
                t.start()

    def _launch(self, engine_id: str) -> _Host:
        tmpdir = tempfile.mkdtemp(dir="/tmp", prefix="cad-")  # AF_UNIX paths are limited to ~104 bytes
        sock = os.path.join(tmpdir, "s")
        try:
            cmd = self._command(engine_id, sock)
        except (StartFailed, ValueError, OSError) as e:
            shutil.rmtree(tmpdir, ignore_errors=True)
            raise e if isinstance(e, StartFailed) else StartFailed(f"{engine_id}: {e}") from e
        proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, bufsize=0)
        host = _Host(engine_id, proc, tmpdir)
        try:
            self._wait_ready(proc)
            host.client = EngineClient(sock)
            h = self._health
            if h:
                t0 = time.perf_counter()
                text = host.client.transcribe(h.audio, h.language).text
                dt = time.perf_counter() - t0
                if h.expected.lower() not in text.lower():
                    raise StartFailed(f"health check: expected {h.expected!r} in {text!r}")
                if dt > h.budget_s:
                    raise StartFailed(f"health check: {dt:.2f}s over budget {h.budget_s:.2f}s")
            return host
        except BaseException as e:
            self._stop(host, graceful=False)
            if isinstance(e, StartFailed) or not isinstance(e, Exception):
                raise
            raise StartFailed(f"{engine_id}: {type(e).__name__}: {e}") from e

    def _command(self, engine_id: str, sock: str) -> list[str]:
        """Python host by default; the Rust Nano hosts for manifest entries with runtime = "rust" (MLX,
        crates/cadence-nano) or "gguf" (transcribe.cpp, crates/cadence-gguf)."""
        entry = load_manifest(self._manifest).get(engine_id, {}) if self._manifest.exists() else {}
        runtime = entry.get("runtime")
        if runtime == "apple":  # SpeechAnalyzer brings its own model (macOS 26)
            binary = os.environ.get("CADENCE_APPLE_HOST", str(APPLE_HOST))
            if not os.path.exists(binary):
                raise StartFailed(f"{engine_id}: {binary} not built (swift build -c release --package-path apple --product cadence-apple-host)")
            return [binary, "--socket", sock, "--engine-id", engine_id, "--license", entry.get("license", "")]
        if runtime not in ("rust", "gguf"):  # unknown ids fail inside the Python host, as before
            return [sys.executable, "-m", "cadence.host.server", "--socket", sock, "--engine-id", engine_id, *self._extra]
        crate, env, default = (("cadence-nano", "CADENCE_NANO_HOST", RUST_HOST) if runtime == "rust"
                               else ("cadence-gguf", "CADENCE_GGUF_HOST", GGUF_HOST))
        binary = os.environ.get(env, str(default))
        if not os.path.exists(binary):
            raise StartFailed(f"{engine_id}: {binary} not built (cargo build --release -p {crate})")
        model = str(self._manifest.parent / entry["model"]) if is_local(entry["model"]) else entry["model"]
        return [binary, "--socket", sock, "--engine-id", engine_id, "--model", model, "--license", entry.get("license", "")]

    def _wait_ready(self, proc: subprocess.Popen) -> None:
        deadline, buf = time.monotonic() + self._ready_timeout, b""
        while b"READY\n" not in buf:
            left = deadline - time.monotonic()
            if left <= 0 or not select.select([proc.stdout], [], [], left)[0]:
                raise StartFailed(f"host not ready within {self._ready_timeout}s")
            chunk = os.read(proc.stdout.fileno(), 4096)
            if not chunk:
                raise StartFailed(f"host exited during startup (code {proc.wait()})")
            buf += chunk

    def _retire(self, host: _Host) -> None:
        with self._cond:
            self._cond.wait_for(lambda: host.inflight == 0)  # never interrupt in-flight requests
        self._stop(host, graceful=True)

    def _stop(self, host: _Host, graceful: bool) -> None:
        if host.client:
            if graceful:
                try:
                    host.client.shutdown()
                except Exception:
                    pass  # already dead or wedged; falls through to kill
            host.client.close()
        if not graceful:
            host.proc.kill()
        try:
            host.proc.wait(self._stop_timeout)
        except subprocess.TimeoutExpired:
            host.proc.kill()
            host.proc.wait()
        host.proc.stdout.close()
        shutil.rmtree(host.tmpdir, ignore_errors=True)
