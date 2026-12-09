"""Fake engines for host tests. Behaviour is chosen by engine id:
echo | slow:<seconds> | fail-load | fail-transcribe | crash (os._exit on the 2nd transcribe call)
| chatty (writes 1 MB to stdout per call)."""

import os
import time

from cadence.asr.base import Capabilities, EngineInfo, Transcript, UnsupportedLanguage


class FakeEngine:
    def __init__(self, engine_id: str):
        self.kind, _, arg = engine_id.partition(":")
        self.sleep = float(arg) if arg else 0.0
        self.calls = 0
        self.info = EngineInfo(engine_id, "fake", "fake", Capabilities(frozenset({"en"}), auto_language=True))

    def load(self):
        if self.kind == "fail-load":
            raise RuntimeError("load exploded")

    def transcribe(self, audio, *, language, hints=None):
        self.calls += 1
        if self.kind == "fail-transcribe":
            raise UnsupportedLanguage("nope")
        if self.kind == "crash" and self.calls == 2:
            os._exit(3)
        time.sleep(self.sleep)
        if self.kind == "chatty":
            print("x" * 500_000, flush=True)
            os.write(1, b"y" * 500_000)
        return Transcript(f"{len(audio)} samples", language, self.info.id, self.sleep,
                          hints_used=("hotwords",) if hints and hints.hotwords else ())

    def unload(self):
        pass


def build(engine_id, manifest_path="models.toml"):
    return FakeEngine(engine_id)
