"""Wire format: 4-byte big-endian header length, UTF-8 JSON header, then header["payload_bytes"] raw bytes."""

from __future__ import annotations

import json
import socket
import struct

from cadence.asr.base import Capabilities, EngineInfo, Hints, Transcript, Word


def _recvn(sock: socket.socket, n: int) -> bytearray:
    buf = bytearray(n)
    view, got = memoryview(buf), 0
    while got < n:
        k = sock.recv_into(view[got:])
        if k == 0:
            raise ConnectionError("connection closed")
        got += k
    return buf


def send_msg(sock: socket.socket, header: dict, payload: bytes = b"") -> None:
    header = {**header, "payload_bytes": len(payload)}
    raw = json.dumps(header).encode()
    sock.sendall(struct.pack(">I", len(raw)) + raw)
    if payload:
        sock.sendall(payload)


def recv_msg(sock: socket.socket) -> tuple[dict, bytearray]:
    """Raises ConnectionError if the peer closes (even mid-message)."""
    (n,) = struct.unpack(">I", _recvn(sock, 4))
    header = json.loads(_recvn(sock, n).decode())
    return header, _recvn(sock, header.get("payload_bytes", 0))


def hints_to_dict(h: Hints | None) -> dict | None:
    return None if h is None else {"hotwords": list(h.hotwords), "transcript_mode": h.transcript_mode, "prompt": h.prompt}


def hints_from_dict(d: dict | None) -> Hints | None:
    if d is None:
        return None
    # The desktop app sends {"vocabulary": [...]}; Python clients send the full Hints fields.
    words = d.get("hotwords", d.get("vocabulary", ()))
    return Hints(tuple(words), d.get("transcript_mode", "clean"), d.get("prompt"))


def transcript_to_dict(t: Transcript) -> dict:
    return {
        "text": t.text, "language": t.language, "engine_id": t.engine_id, "latency_s": t.latency_s,
        "words": None if t.words is None else [[w.text, w.start, w.end] for w in t.words],
        "hints_used": list(t.hints_used),
    }


def transcript_from_dict(d: dict) -> Transcript:
    words = None if d["words"] is None else [Word(*w) for w in d["words"]]
    return Transcript(d["text"], d["language"], d["engine_id"], d["latency_s"], words, tuple(d["hints_used"]))


def info_to_dict(i: EngineInfo) -> dict:
    c = i.capabilities
    return {
        "id": i.id, "family": i.family, "model": i.model, "license": i.license, "disk_bytes": i.disk_bytes,
        "capabilities": {"languages": sorted(c.languages), "auto_language": c.auto_language, "hotwords": c.hotwords,
                         "streaming": c.streaming, "word_timestamps": c.word_timestamps},
    }


def info_from_dict(d: dict) -> EngineInfo:
    c = d["capabilities"]
    caps = Capabilities(frozenset(c["languages"]), c["auto_language"], c["hotwords"], c["streaming"], c["word_timestamps"])
    return EngineInfo(d["id"], d["family"], d["model"], caps, d["license"], d["disk_bytes"])
