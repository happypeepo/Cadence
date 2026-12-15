"""From repo root: .venv/bin/python -m web.scripts.probe (Apple Silicon, provisioned Q3 host)."""

import json
import threading
import time
from pathlib import Path

import numpy as np
import psutil
import soundfile as sf
from bench.evidence import environment, verified_host
from cadence.asr.base import Hints

root = Path(__file__).resolve().parents[1]
clip, rate = sf.read(root / "public/note.wav", dtype="float32")
assert rate == 16000
data = environment()
data.update(samples=[], clips=[], memory_bytes=psutil.virtual_memory().total)
done = threading.Event()
with verified_host("nano-q3") as (client, identity):
    data["engine"] = identity
    (host,) = [
        p for p in psutil.Process().children() if p.name() == "cadence-engine-host"
    ]
    phase = "idle"
    start = time.perf_counter()

    def sample():
        host.cpu_percent()
        while not done.wait(0.1):
            data["samples"].append(
                [
                    round(time.perf_counter() - start, 3),
                    phase,
                    host.cpu_percent(),
                    round(host.memory_info().rss / 1e6, 2),
                ]
            )

    watcher = threading.Thread(target=sample)
    watcher.start()
    try:
        time.sleep(3)
        phase = "active"
        for i in range(41):
            count = 1 + i % 4
            audio = np.tile(clip, count)
            before = time.perf_counter()
            tr = client.transcribe(audio, "en", Hints(transcript_mode="verbatim"))
            wall = time.perf_counter() - before
            assert tr.text.strip()
            data["clips"].append(
                {
                    "audio_s": len(audio) / rate,
                    "host_ms": 1000 * tr.latency_s,
                    "wall_ms": 1000 * wall,
                }
            )
        phase = "after"
        time.sleep(3)
    finally:
        done.set()
        watcher.join()
(root / "public/native.json").write_text(json.dumps(data, indent=2) + "\n")
