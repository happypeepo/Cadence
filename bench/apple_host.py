"""Test client for apple/'s cadence-apple-host (Apple SpeechAnalyzer engine host), speaking the engine-host socket
protocol the desktop app uses (desktop/src/engine.rs on main): READY on stdout, then 4-byte big-endian header length,
JSON header, raw payload.

  swift build -c release --package-path apple --product cadence-apple-host
  uv run python -m bench.apple_host --n 20

Transcribes FLEURS en clips and `say` dictation prompts (rendered to 16 kHz WAV, no audio device involved), checks
the error paths, and measures the host's memory (`footprint`) at idle and while transcribing, plus the memory of
system processes that grow while it transcribes. Writes results/apple_host_report.md.
"""

import argparse
import json
import re
import socket
import statistics
import struct
import subprocess
import tempfile
import threading
import time
from pathlib import Path

import numpy as np
import soundfile as sf

from bench import common
from bench.common import RESULTS, ROOT, SR, error_rate
from bench.dictation import PROMPTS

BIN = ROOT / "apple" / ".build" / "release" / "cadence-apple-host"
# Apple's recognizer runs out of process: the model lives in localspeechrecognition (started on demand), on the
# Neural Engine through aned (always running).
SYSTEM = {"localspeechrecognition", "aned"}


class Host:
    def __init__(self):
        self.dir = Path(tempfile.mkdtemp(prefix="cah"))
        self.sock_path = self.dir / "apple.sock"
        t = time.perf_counter()
        self.p = subprocess.Popen([str(BIN), "--socket", str(self.sock_path), "--engine-id", "apple-speech"],
                                  stdout=subprocess.PIPE, text=True)
        assert self.p.stdout.readline().strip() == "READY"
        self.ready_s = time.perf_counter() - t
        self.s = socket.socket(socket.AF_UNIX)
        self.s.connect(str(self.sock_path))

    def request(self, header, payload=b""):
        header = {**header, "payload_bytes": len(payload)}
        raw = json.dumps(header).encode()
        self.s.sendall(struct.pack(">I", len(raw)) + raw + payload)
        n = struct.unpack(">I", self._read(4))[0]
        reply = json.loads(self._read(n))
        self._read(reply.get("payload_bytes", 0))
        return reply

    def _read(self, n):
        buf = b""
        while len(buf) < n:
            chunk = self.s.recv(n - len(buf))
            assert chunk, "host closed the connection"
            buf += chunk
        return buf

    def transcribe(self, audio, language="en"):
        return self.request({"op": "transcribe", "language": language, "hints": None},
                            np.asarray(audio, dtype="<f4").tobytes())


def footprint_mb(pid):
    out = subprocess.run(["footprint", str(pid)], capture_output=True, text=True).stdout
    m = re.search(r"Footprint:\s*([\d.]+)\s*([KMG]B)", out)
    if not m:
        return None
    return float(m.group(1)) * {"KB": 1 / 1024, "MB": 1, "GB": 1024}[m.group(2)]


def rss_by_process():
    out = subprocess.run(["ps", "-axo", "pid=,rss=,comm="], capture_output=True, text=True).stdout
    procs = {}
    for line in out.splitlines():
        pid, rss, comm = line.split(None, 2)
        procs[int(pid)] = (int(rss) / 1024, comm)
    return procs


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--n", type=int, default=20)
    a = ap.parse_args()
    if not common.CLIP_CACHE.exists():  # in a git worktree, data/ lives in the main checkout
        main_root = Path(subprocess.check_output(["git", "rev-parse", "--git-common-dir"], cwd=ROOT, text=True).strip())
        common.CLIP_CACHE = (ROOT / main_root).resolve().parent / "data" / "fleurs"
    clips = common.load_fleurs("en", a.n)
    tmp = Path(tempfile.mkdtemp(prefix="say_"))
    says = []
    for i, (spoken, written) in enumerate(p for p in PROMPTS if p[1].strip()):
        wav = tmp / f"{i}.wav"
        subprocess.run(["say", "-o", str(wav), f"--data-format=LEF32@{SR}", spoken], check=True)
        says.append({"ref": written, "audio": sf.read(wav, dtype="float32")[0]})

    base = {comm.rsplit("/", 1)[-1]: footprint_mb(pid) for pid, (_, comm) in rss_by_process().items()
            if comm.rsplit("/", 1)[-1] in SYSTEM}
    host = Host()
    time.sleep(2)
    idle_cold = footprint_mb(host.p.pid)
    info = host.request({"op": "info"})
    assert info["ok"] and info["info"]["id"] == "apple-speech", info

    # Error paths and edge cases.
    checks = {
        "empty audio": host.transcribe([])["transcript"]["text"] == "",
        "silence": host.transcribe(np.zeros(SR, dtype=np.float32))["transcript"]["text"] == "",
        "unsupported language (ar)": host.transcribe(clips[0]["audio"], "ar")["error"]["type"] == "UnsupportedLanguage",
        "unknown op": host.request({"op": "nope"})["error"]["type"] == "ValueError",
        "odd payload": host.request({"op": "transcribe", "language": "en"}, b"abc")["error"]["type"] == "ValueError",
    }
    fr = host.transcribe(clips[0]["audio"], "fr")  # fr-FR isn't installed on this Mac
    checks["not-installed locale (fr) -> ModelNotInstalled or text"] = (
        fr["ok"] or fr["error"]["type"] == "ModelNotInstalled")

    # Memory while transcribing: sample in the background.
    peak = {"host": 0.0}
    others = {}  # system speech processes: name -> peak footprint MB
    stop = threading.Event()

    def sample():
        while not stop.is_set():
            f = footprint_mb(host.p.pid)
            if f:
                peak["host"] = max(peak["host"], f)
            for pid, (_, comm) in rss_by_process().items():
                name = comm.rsplit("/", 1)[-1]
                if name in SYSTEM:
                    f = footprint_mb(pid)
                    if f:
                        others[name] = max(others.get(name, 0), f)
            time.sleep(0.25)

    th = threading.Thread(target=sample)
    th.start()
    rows = []
    for c in clips:
        r = host.transcribe(c["audio"])
        assert r["ok"], r
        rows.append({"set": "fleurs", "ref": c["ref"], "hyp": r["transcript"]["text"],
                     "latency_s": r["transcript"]["latency_s"], "audio_s": len(c["audio"]) / SR})
    for s in says:
        r = host.transcribe(s["audio"])
        assert r["ok"], r
        rows.append({"set": "say", "ref": s["ref"], "hyp": r["transcript"]["text"],
                     "latency_s": r["transcript"]["latency_s"], "audio_s": len(s["audio"]) / SR})
    stop.set()
    th.join()
    time.sleep(3)
    idle_warm = footprint_mb(host.p.pid)
    after = {comm.rsplit("/", 1)[-1]: footprint_mb(pid) for pid, (_, comm) in rss_by_process().items()
             if comm.rsplit("/", 1)[-1] in SYSTEM}
    shut = host.request({"op": "shutdown"})
    host.p.wait(5)

    fl = [r for r in rows if r["set"] == "fleurs"]
    sy = [r for r in rows if r["set"] == "say"]
    lat = [r["latency_s"] * 1000 for r in rows]
    size = BIN.stat().st_size / 1e6
    lines = [
        "# cadence-apple-host (Apple SpeechAnalyzer engine host): test",
        "",
        f"Measured {time.strftime('%Y-%m-%d %H:%M')} with `uv run python -m bench.apple_host --n {a.n}` "
        "(release build, en-US, whole-utterance transcription over the engine socket).",
        "",
        "| check | result |", "|---|---|",
        *[f"| {k} | {'pass' if v else 'FAIL'} |" for k, v in checks.items()],
        f"| shutdown op | {'pass' if shut.get('ok') and host.p.returncode == 0 else 'FAIL'} |",
        "",
        "| set | clips | WER |", "|---|---|---|",
        f"| FLEURS en | {len(fl)} | {100 * error_rate(fl, 'en'):.1f}% |",
        f"| `say` dictation prompts (written-form refs) | {len(sy)} | {100 * error_rate(sy, 'en'):.1f}% |",
        "",
        "| what | value |", "|---|---|",
        f"| host latency per utterance (ms) | median {statistics.median(lat):.0f}, p90 "
        f"{sorted(lat)[int(0.9 * len(lat))]:.0f}, max {max(lat):.0f} |",
        f"| start to READY | {host.ready_s * 1000:.0f} ms |",
        f"| binary size | {size:.1f} MB |",
        f"| host footprint, idle before first transcription | {idle_cold:.1f} MB |",
        f"| host footprint, peak while transcribing | {peak['host']:.1f} MB |",
        f"| host footprint, idle after | {idle_warm:.1f} MB |",
        *[f"| {k} footprint: before {(f'{base[k]:.0f} MB') if base.get(k) else 'not running'}, "
          f"peak while transcribing {others[k]:.0f} MB, "
          f"{(f'{after[k]:.0f} MB' if after.get(k) else 'exited')} 3 s after |" for k in sorted(others)],
        "",
    ]
    (RESULTS / "apple_host_report.md").write_text("\n".join(lines))
    print("\n".join(lines))


if __name__ == "__main__":
    main()
