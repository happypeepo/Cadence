"""Routes each utterance to a child engine by language."""

from __future__ import annotations

import numpy as np

from cadence.asr.base import Capabilities, EngineInfo, Hints, Transcript


class RouterEngine:
    def __init__(self, engine_id, routes, fallback, identify_language=None, license=""):
        self.routes, self.fallback, self.identify_language = dict(routes), fallback, identify_language
        children = [*self.routes.values(), fallback]
        self._children = list({id(c): c for c in children}.values())  # each distinct child once
        caps = [c.info.capabilities for c in self._children]
        capabilities = Capabilities(
            languages=frozenset().union(*(c.languages for c in caps)),
            auto_language=identify_language is not None or fallback.info.capabilities.auto_language,
            hotwords=all(c.hotwords for c in caps),
        )
        self.info = EngineInfo(engine_id, "router", "router", capabilities, license)

    def load(self) -> None:
        for c in self._children:
            c.load()

    def unload(self) -> None:
        for c in self._children:
            c.unload()

    def transcribe(self, audio: np.ndarray, *, language: str | None, hints: Hints | None = None) -> Transcript:
        if audio.size == 0:
            return Transcript("", language, self.info.id, 0.0)
        if language is None and self.identify_language is not None:
            language = self.identify_language(audio)
        # Unrouted (or still unknown) language goes to the fallback, which raises if it can't take it.
        return self.routes.get(language, self.fallback).transcribe(audio, language=language, hints=hints)
