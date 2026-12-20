#!/usr/bin/env python3
"""Reproducible holdout evaluation for vocabulary bias hints.

Measures against an engine host binary (nano, gguf, or apple) speaking Cadence's
Unix-socket wire protocol:
  - domain-term recall (with vs without hints)
  - FLEURS En WER delta (hinted WER - unhinted WER)
  - hallucination rate on non-target clips (hinted term present when absent from ref)
  - median latency overhead (hinted latency - unhinted latency)

Usage:
  python3 bench/bias_holdout.py --help
  python3 bench/bias_holdout.py --host target/release/cadence-engine-host \
      --model /path/to/nano --fleurs-n 50 --terms Siobhan,Kubernetes,cadence.dev
"""

from __future__ import annotations

import argparse
import json
import os
import re
import socket
import statistics
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Iterable

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from bench.common import SR, error_rate, load_fleurs  # noqa: E402


def _send_frame(sock: socket.socket, header: dict, payload: bytes = b"") -> None:
    hdr = dict(header)
    hdr["payload_bytes"] = len(payload)
    raw = json.dumps(hdr).encode("utf-8")
    sock.sendall(struct.pack(">I", len(raw)) + raw)
    if payload:
        sock.sendall(payload)


def _recv_exact(sock: socket.socket, n: int) -> bytes:
    buf = bytearray()
    while len(buf) < n:
        chunk = sock.recv(n - len(buf))
        if not chunk:
            raise ConnectionError("engine host closed socket")
        buf.extend(chunk)
    return bytes(buf)


def _recv_frame(sock: socket.socket) -> tuple[dict, bytes]:
    (hdr_len,) = struct.unpack(">I", _recv_exact(sock, 4))
    header = json.loads(_recv_exact(sock, hdr_len).decode("utf-8"))
    payload_len = int(header.get("payload_bytes") or 0)
    payload = _recv_exact(sock, payload_len) if payload_len else b""
    return header, payload


def _term_pattern(term: str) -> re.Pattern[str]:
    escaped = re.escape(term.strip())
    if not escaped:
        return re.compile(r"(?!x)x")
    left = r"(?<!\w)" if term[0].isalnum() else ""
    right = r"(?!\w)" if term[-1].isalnum() else ""
    return re.compile(f"{left}{escaped}{right}", re.IGNORECASE)


def _has_term(text: str, pattern: re.Pattern[str]) -> bool:
    return bool(pattern.search(text or ""))


def _load_terms(raw_terms: str | None, terms_file: Path | None) -> list[str]:
    items: list[str] = []
    if raw_terms:
        items.extend(t.strip() for t in raw_terms.split(","))
    if terms_file:
        for line in terms_file.read_text(encoding="utf-8").splitlines():
            line = line.strip()
            if line and not line.startswith("#"):
                items.append(line)
    seen: set[str] = set()
    out: list[str] = []
    for t in items:
        if t and t not in seen:
            seen.add(t)
            out.append(t)
    return out


def _load_audio_jsonl(path: Path, limit: int | None) -> list[dict]:
    import soundfile as sf

    rows: list[dict] = []
    with path.open(encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            item = json.loads(line)
            audio, sr = sf.read(item["audio_path"], dtype="float32")
            if audio.ndim > 1:
                audio = audio.mean(axis=1)
            if sr != SR:
                import librosa

                audio = librosa.resample(audio, orig_sr=sr, target_sr=SR)
            rows.append({
                "id": item.get("id", len(rows)),
                "audio": audio,
                "ref": item["ref"],
                "terms": item.get("terms", []),
            })
            if limit and len(rows) >= limit:
                break
    return rows


def _launch_host(host_bin: Path, model: Path | None, engine_id: str, sock_path: Path) -> subprocess.Popen:
    cmd = [str(host_bin), "--socket", str(sock_path), "--engine-id", engine_id]
    if model is not None:
        cmd.extend(["--model", str(model)])
    proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    assert proc.stdout is not None
    deadline = time.monotonic() + 120.0
    while time.monotonic() < deadline:
        line = proc.stdout.readline()
        if not line:
            stderr = proc.stderr.read() if proc.stderr else ""
            raise RuntimeError(f"host exited before READY:\n{stderr}")
        if line.strip() == "READY":
            return proc
    proc.terminate()
    raise TimeoutError("timed out waiting for engine host READY")


def _transcribe_pcm(sock: socket.socket, audio_bytes: bytes, lang: str, vocab: list[str]) -> dict:
    hints: dict = {"transcript_mode": "clean"}
    if vocab:
        hints["vocabulary"] = vocab
    t0 = time.perf_counter()
    _send_frame(sock, {"op": "transcribe", "language": lang, "hints": hints}, audio_bytes)
    reply, _ = _recv_frame(sock)
    wall = time.perf_counter() - t0
    if not reply.get("ok"):
        raise RuntimeError(f"transcribe error: {reply.get('error')}")
    tr = reply["transcript"]
    tr.setdefault("latency_s", wall)
    return tr


def score_results(rows: Iterable[dict], terms: list[str], lang: str = "en") -> dict:
    rows = list(rows)
    patterns = [(t, _term_pattern(t)) for t in terms]

    unhinted_wer = error_rate([{"ref": r["ref"], "hyp": r["base_hyp"]} for r in rows], lang)
    hinted_wer = error_rate([{"ref": r["ref"], "hyp": r["hint_hyp"]} for r in rows], lang)

    target_total = 0
    base_hits = 0
    hint_hits = 0
    non_target_clips = 0
    hallucinated_clips = 0
    deltas: list[float] = []
    hints_used_count = 0

    for r in rows:
        deltas.append(float(r["hint_latency_s"]) - float(r["base_latency_s"]))
        if "vocabulary" in (r.get("hints_used") or []):
            hints_used_count += 1
        ref_has_any = False
        spurious = False
        for term, pat in patterns:
            in_ref = _has_term(r["ref"], pat)
            if in_ref:
                ref_has_any = True
                target_total += 1
                if _has_term(r["base_hyp"], pat):
                    base_hits += 1
                if _has_term(r["hint_hyp"], pat):
                    hint_hits += 1
            elif _has_term(r["hint_hyp"], pat) and not _has_term(r["base_hyp"], pat):
                spurious = True
        if not ref_has_any:
            non_target_clips += 1
            if spurious:
                hallucinated_clips += 1

    return {
        "n_clips": len(rows),
        "n_terms": len(terms),
        "hints_used_fraction": hints_used_count / len(rows) if rows else 0.0,
        "wer_base": unhinted_wer,
        "wer_hinted": hinted_wer,
        "wer_delta": hinted_wer - unhinted_wer,
        "term_targets": target_total,
        "term_recall_base": (base_hits / target_total) if target_total else None,
        "term_recall_hinted": (hint_hits / target_total) if target_total else None,
        "non_target_clips": non_target_clips,
        "hallucination_rate": (hallucinated_clips / non_target_clips) if non_target_clips else None,
        "median_latency_delta_s": statistics.median(deltas) if deltas else None,
    }


def main() -> int:
    ap = argparse.ArgumentParser(description="Evaluate vocabulary bias hints on real audio holdout clips.")
    ap.add_argument("--host", type=Path, required=True, help="Path to engine host binary")
    ap.add_argument("--model", type=Path, default=None, help="Path to model dir or .gguf (omit for apple host)")
    ap.add_argument("--engine-id", default="bias-eval", help="Engine ID passed to host")
    ap.add_argument("--lang", default="en", help="Language code (default: en)")
    ap.add_argument("--domain-jsonl", type=Path, default=None, help="Optional JSONL with {id, audio_path, ref, terms}")
    ap.add_argument("--fleurs-n", type=int, default=25, help="Number of FLEURS test clips for WER/hallucination check")
    ap.add_argument("--terms", default="", help="Comma-separated vocabulary hint terms")
    ap.add_argument("--terms-file", type=Path, default=None, help="File with one vocabulary hint term per line")
    ap.add_argument("--out", type=Path, default=None, help="Write JSON summary to this path")
    args = ap.parse_args()

    terms = _load_terms(args.terms, args.terms_file)
    clips: list[dict] = []
    if args.domain_jsonl:
        clips.extend(_load_audio_jsonl(args.domain_jsonl, limit=None))
        for c in clips:
            for t in c.get("terms") or []:
                if t not in terms:
                    terms.append(t)
    if args.fleurs_n > 0:
        clips.extend(load_fleurs(args.lang, args.fleurs_n))

    if not clips:
        ap.error("no evaluation clips loaded (pass --domain-jsonl and/or --fleurs-n > 0)")

    with tempfile.TemporaryDirectory(prefix="cadence-bias-eval-") as tmp:
        sock_path = Path(tmp) / "host.sock"
        proc = _launch_host(args.host, args.model, args.engine_id, sock_path)
        try:
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
                sock.connect(str(sock_path))
                _send_frame(sock, {"op": "warm"})
                _recv_frame(sock)

                rows = []
                for clip in clips:
                    pcm = clip["audio"].astype("<f4", copy=False).tobytes()
                    base = _transcribe_pcm(sock, pcm, args.lang, [])
                    hinted = _transcribe_pcm(sock, pcm, args.lang, terms)
                    rows.append({
                        "id": clip["id"],
                        "ref": clip["ref"],
                        "base_hyp": base.get("text", ""),
                        "hint_hyp": hinted.get("text", ""),
                        "base_latency_s": base.get("latency_s", 0.0),
                        "hint_latency_s": hinted.get("latency_s", 0.0),
                        "hints_used": hinted.get("hints_used", []),
                    })
                _send_frame(sock, {"op": "shutdown"})
                _recv_frame(sock)
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()

    summary = score_results(rows, terms, lang=args.lang)
    summary["engine_id"] = args.engine_id
    summary["host"] = str(args.host)
    summary["terms"] = terms
    text = json.dumps(summary, indent=2, ensure_ascii=False)
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(text + "\n", encoding="utf-8")
    print(text)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
