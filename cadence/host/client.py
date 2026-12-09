from __future__ import annotations

import socket
import threading

import numpy as np

from cadence.asr.base import EngineInfo, Hints, Transcript
from cadence.host.protocol import (
    hints_to_dict, info_from_dict, recv_msg, send_msg, transcript_from_dict,
)


class EngineError(Exception):
    """The engine raised; the host is still alive."""

    def __init__(self, type_: str, message: str):
        super().__init__(f"{type_}: {message}")
        self.type, self.message = type_, message


class EngineDied(Exception):
    """The connection to the host dropped."""


class EngineClient:
    def __init__(self, socket_path: str):
        self._sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._sock.connect(socket_path)
        self._lock = threading.Lock()  # one request on the wire at a time

    def _call(self, header: dict, payload: bytes = b"") -> dict:
        with self._lock:
            try:
                send_msg(self._sock, header, payload)
                reply, _ = recv_msg(self._sock)
            except (ConnectionError, OSError) as e:
                raise EngineDied(str(e)) from e
        if not reply["ok"]:
            raise EngineError(reply["error"]["type"], reply["error"]["message"])
        return reply

    def transcribe(self, audio: np.ndarray, language: str | None, hints: Hints | None = None) -> Transcript:
        pcm = np.ascontiguousarray(audio, dtype="<f4").tobytes()
        r = self._call({"op": "transcribe", "language": language, "hints": hints_to_dict(hints)}, pcm)
        return transcript_from_dict(r["transcript"])

    def info(self) -> EngineInfo:
        return info_from_dict(self._call({"op": "info"})["info"])

    def shutdown(self) -> None:
        self._call({"op": "shutdown"})

    def close(self) -> None:
        self._sock.close()
