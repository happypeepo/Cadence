"""The ASR engine contract. Everything that transcribes goes through this; see docs/plan.md."""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Protocol, runtime_checkable

import numpy as np

SAMPLE_RATE = 16000  # engines always receive mono float32 at this rate


@dataclass(frozen=True)
class Capabilities:
    languages: frozenset[str]          # ISO 639-1 codes
    auto_language: bool = False        # accepts language=None
    hotwords: bool = False
    streaming: bool = False
    word_timestamps: bool = False


@dataclass(frozen=True)
class EngineInfo:
    id: str                            # manifest key, e.g. "cohere-nano-q4"
    family: str                        # "cohere" | "phonon" | "qwen" | "router" | ...
    model: str                         # Hub id or local path
    capabilities: Capabilities
    license: str = ""
    disk_bytes: int | None = None


@dataclass(frozen=True)
class Hints:
    hotwords: tuple[str, ...] = ()     # ignored unless capabilities.hotwords
    transcript_mode: str = "clean"     # "clean" for dictation, "verbatim" for benchmarks
    prompt: str | None = None          # prior context, if the engine supports it


@dataclass(frozen=True)
class Word:
    text: str
    start: float
    end: float


@dataclass
class Transcript:
    text: str
    language: str | None
    engine_id: str
    latency_s: float
    words: list[Word] | None = None
    hints_used: tuple[str, ...] = field(default_factory=tuple)  # which Hints fields the engine honoured


class UnsupportedLanguage(ValueError):
    pass


@runtime_checkable
class ASREngine(Protocol):
    info: EngineInfo

    def load(self) -> None: ...

    def transcribe(self, audio: np.ndarray, *, language: str | None, hints: Hints | None = None) -> Transcript:
        """audio: 1-D float32 at SAMPLE_RATE. Empty audio returns Transcript(text="").
        Raises UnsupportedLanguage if language is not in capabilities (or is None without auto_language)."""
        ...

    def unload(self) -> None: ...
