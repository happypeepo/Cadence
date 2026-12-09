"""Trivial dictation target for testing the end-to-end harness: a Python stand-in, not the Cadence app.

Driven over stdin ("press" / "release" lines). Records from the named input device while pressed, then on
release transcribes with nano-q4 through EngineManager and inserts the text at the cursor of the focused
field with `axtool insert` (the AX path step 3 plans for the real app). Prints "ready" once warm.
"""

import argparse
import subprocess
import sys

import numpy as np
import sounddevice as sd

from bench.common import ROOT, SR, TRANSCRIPT_MODE
from cadence.asr.base import Hints
from cadence.host.manager import EngineManager


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--device", default="BlackHole 2ch")
    ap.add_argument("--axtool", required=True)
    ap.add_argument("--lang", default="en")
    a = ap.parse_args()
    import librosa

    dev = sd.query_devices(a.device, "input")
    rate = int(dev["default_samplerate"])
    hints = Hints(transcript_mode=TRANSCRIPT_MODE)
    with EngineManager(manifest=str(ROOT / "models.toml"), ready_timeout=120) as m:
        m.start("nano-q4")
        m.transcribe(np.zeros(SR, np.float32), a.lang, hints)
        chunks, stream = [], None
        print("ready", flush=True)
        for line in sys.stdin:
            cmd = line.split()
            if cmd[0] == "press":
                chunks = []
                stream = sd.InputStream(device=a.device, samplerate=rate, channels=1, dtype="float32",
                                        callback=lambda d, *_: chunks.append(d[:, 0].copy()))
                stream.start()
            elif cmd[0] == "release" and stream:
                stream.stop()
                stream.close()
                audio = librosa.resample(np.concatenate(chunks), orig_sr=rate, target_sr=SR) if chunks else np.zeros(0, np.float32)
                text = m.transcribe(audio, cmd[1] if len(cmd) > 1 else a.lang, hints).text.strip()
                if text:
                    subprocess.run([a.axtool, "insert", text], check=False)
                print("done", flush=True)


if __name__ == "__main__":
    main()
