import glob
import os
import socket
import threading
import time
from pathlib import Path

import numpy as np
import pytest

from cadence.asr.base import Hints
from cadence.host.client import EngineDied, EngineError
from cadence.host.manager import EngineManager, HealthCheck, StartFailed, SwapFailed
from cadence.host.protocol import hints_from_dict, hints_to_dict, recv_msg, send_msg

ROOT = str(Path(__file__).resolve().parent.parent)
FACTORY = "tests.fakes_host:build"
AUDIO = np.zeros(1600, dtype=np.float32)


@pytest.fixture(autouse=True)
def _env(monkeypatch):
    monkeypatch.setenv("PYTHONPATH", ROOT)
    monkeypatch.chdir(ROOT)


@pytest.fixture
def make():
    before = set(glob.glob("/tmp/cad-*"))
    mgrs = []

    def _make(health=None):
        m = EngineManager(factory=FACTORY, health=health, ready_timeout=20, stop_timeout=5)
        mgrs.append(m)
        return m

    yield _make
    procs = []
    for m in mgrs:
        if m._current:
            procs.append(m._current.proc)
        m.close()
    assert all(p.poll() is not None for p in procs)
    assert set(glob.glob("/tmp/cad-*")) == before  # no leftover sockets or dirs


def check(expected="samples", budget=5.0):
    return HealthCheck(AUDIO, expected, budget)


def test_framing_roundtrip_large_payload():
    a, b = socket.socketpair()
    payload = os.urandom(20_000_000)
    t = threading.Thread(target=send_msg, args=(a, {"op": "x", "n": 1}, payload))
    t.start()
    header, got = recv_msg(b)
    t.join()
    assert header["op"] == "x" and header["n"] == 1 and bytes(got) == payload
    send_msg(a, {"op": "empty"})
    assert recv_msg(b) == ({"op": "empty", "payload_bytes": 0}, b"")
    a.close()
    with pytest.raises(ConnectionError):
        recv_msg(b)


def test_transcribe_end_to_end(make):
    m = make()
    m.start("echo")
    t = m.transcribe(np.zeros(1234, dtype=np.float32), "en", Hints(hotwords=("a",)))
    assert t.text == "1234 samples" and t.engine_id == "echo" and t.hints_used == ("hotwords",)
    assert m._current.client.info().id == "echo"


def test_engine_error_is_returned_not_crash(make):
    m = make()
    m.start("fail-transcribe")
    for _ in range(2):  # host survives the error
        with pytest.raises(EngineError) as e:
            m.transcribe(AUDIO, "en")
        assert e.value.type == "UnsupportedLanguage"


def test_load_failure_fails_start_cleanly(make):
    m = make()
    with pytest.raises(StartFailed):
        m.start("fail-load")
    assert m.engine_id is None


def test_health_check_pass_and_fail(make):
    m = make(check("SAMPLES"))  # case-insensitive
    m.start("echo")
    bad = make(check("nope"))
    with pytest.raises(StartFailed, match="expected"):
        bad.start("echo")
    slow = make(check(budget=0.1))
    with pytest.raises(StartFailed, match="budget"):
        slow.start("slow:0.5")
    assert bad.engine_id is None and slow.engine_id is None


def test_swap_with_request_in_flight(make):
    m = make(check())
    m.start("slow:1.0")  # health check takes 1s, within budget
    old = m._current.proc
    result = {}
    t = threading.Thread(target=lambda: result.update(t=m.transcribe(AUDIO, "en")))
    t.start()
    while m._current.inflight == 0:
        time.sleep(0.01)
    m.swap("echo")
    assert old.poll() is None  # still serving the in-flight request
    assert m.transcribe(AUDIO, "en").engine_id == "echo"
    t.join()
    assert result["t"].engine_id == "slow:1.0"  # finished on the old host
    m.wait_retired()
    assert old.poll() == 0


def test_failed_swap_rolls_back(make):
    m = make(check())
    m.start("echo")
    old = m._current
    for bad in ("fail-load", "fail-transcribe"):
        with pytest.raises(SwapFailed):
            m.swap(bad)
    assert m._current is old and old.proc.poll() is None
    assert m.transcribe(AUDIO, "en").engine_id == "echo"


def test_crash_then_restart(make):
    m = make()
    m.start("crash")
    m.transcribe(AUDIO, "en")
    with pytest.raises(EngineDied):
        m.transcribe(AUDIO, "en")  # host os._exit()s mid-request
    with pytest.raises(EngineDied):
        m.transcribe(AUDIO, "en")
    m.restart()
    assert m.transcribe(AUDIO, "en").engine_id == "crash"


def test_chatty_engine_stdout_does_not_block_host(make, capfd):
    m = make()
    m.start("chatty")
    for _ in range(3):  # 3 MB of stdout, far past a 64 KB pipe buffer
        assert m.transcribe(np.zeros(10, dtype=np.float32), "en").text == "10 samples"
    capfd.readouterr()  # drain the host's (inherited) stderr so pytest doesn't echo it


def test_rust_runtime_missing_binary_fails_start_cleanly(make, monkeypatch, tmp_path):
    (tmp_path / "models.toml").write_text('[r]\nfamily = "cohere"\nmodel = "org/m"\nruntime = "rust"\n')
    monkeypatch.setenv("CADENCE_NANO_HOST", str(tmp_path / "missing"))
    m = make()
    m._manifest = tmp_path / "models.toml"
    with pytest.raises(StartFailed, match="not built"):
        m.start("r")
    assert m.engine_id is None  # the fixture also checks no /tmp/cad-* dir was left behind


def test_hints_from_desktop_app_vocabulary():
    # The desktop app sends only {"vocabulary": [...]}; this used to raise KeyError 'hotwords'.
    assert hints_from_dict({"vocabulary": ["Cadence", "Kubernetes"]}) == Hints(("Cadence", "Kubernetes"))
    h = Hints(("a",), "verbatim", "prior")
    assert hints_from_dict(hints_to_dict(h)) == h
