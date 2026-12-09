"""mlx_audio-backed engines. Each _run() mirrors the benchmarked call in bench/run_mlx.py transcribe()."""

from __future__ import annotations

import time

import numpy as np

from cadence.asr.base import Capabilities, EngineInfo, Hints, Transcript, UnsupportedLanguage

LANGS_14 = frozenset("en fr de it es pt el nl pl zh ja ko vi ar".split())
PHONON25_LANGS = frozenset("en fr de it es pt el nl pl".split())


class _MLXEngine:
    family = ""
    auto_language = True
    hotwords = False

    def __init__(self, id: str, model: str, languages=None, license: str = ""):
        langs = frozenset(languages) if languages else self.default_languages(model)
        caps = Capabilities(langs, auto_language=self.auto_language, hotwords=self.hotwords)
        self.info = EngineInfo(id, self.family, model, caps, license)
        self._model = None

    @staticmethod
    def default_languages(model: str) -> frozenset[str]:
        return LANGS_14

    def load(self) -> None:
        if self._model is None:
            from mlx_audio.stt import load

            self._model = load(self.info.model)

    def unload(self) -> None:
        if self._model is None:
            return
        self._model = None
        try:  # hand the GPU buffer cache back so a hot swap really frees memory
            import mlx.core as mx

            mx.clear_cache()
        except ImportError:
            pass

    def transcribe(self, audio: np.ndarray, *, language: str | None, hints: Hints | None = None) -> Transcript:
        if language is None and not self.info.capabilities.auto_language:
            raise UnsupportedLanguage(f"{self.info.id} needs an explicit language")
        if language is not None and language not in self.info.capabilities.languages:
            raise UnsupportedLanguage(f"{self.info.id} does not support {language!r}")
        if audio.size == 0:
            return Transcript("", language, self.info.id, 0.0)
        if self._model is None:
            raise RuntimeError(f"{self.info.id} is not loaded")
        t = time.perf_counter()
        text, used = self._run(audio, language, hints or Hints())
        return Transcript(text.strip(), language, self.info.id, time.perf_counter() - t, hints_used=used)

    def _run(self, audio, language, hints):
        raise NotImplementedError


class CohereEngine(_MLXEngine):
    family = "cohere"

    def _run(self, audio, language, hints):
        out = self._model.generate(audio, language=language or "auto", transcript_mode=hints.transcript_mode)
        return out.text, ("transcript_mode",)


class PhononEngine(_MLXEngine):
    family = "phonon"

    @staticmethod
    def default_languages(model: str) -> frozenset[str]:
        return frozenset({"en"}) if ("English" in model or model.endswith("Phonon-2")) else PHONON25_LANGS

    def _run(self, audio, language, hints):
        import mlx.core as mx

        # No language argument: the model identifies the language itself.
        return self._model.generate(mx.array(audio)).text, ()


class QwenEngine(_MLXEngine):
    family = "qwen"
    hotwords = True

    def _run(self, audio, language, hints):
        kwargs = {"hotwords": list(hints.hotwords)} if hints.hotwords else {}
        out = self._model.generate(audio, language=language, **kwargs)
        return out.text, ("hotwords",) if hints.hotwords else ()
