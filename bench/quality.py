"""Matched local host replay on cached FLEURS, optional macOS synthetic writing and digital silence.

uv run python -m bench.quality --engines nano-q3 nano-q4-gguf apple-speech --writing
No microphone, paste, network dataset fetch or real user history. Results exclude desktop processing.
"""

import argparse
import json
import re
import subprocess
import tempfile
import time
from contextlib import ExitStack
from pathlib import Path

import numpy as np

from bench import common
from bench.common import RESULTS, SR, errors
from bench.dictation import PROMPTS
from bench.evidence import environment, pcm_digest, verified_host

# Exact tokens, including punctuation/whitespace required by the written form.
CRITICAL = {
    1: ("9:30",), 2: ("jane.doe@example.com",), 3: ("March 3rd", "4:30 PM"),
    4: ("parse_config", "load_settings"), 8: ("$25", "Mateo"), 10: ("main.rs",),
    11: ("getUserById",), 12: ("1204",), 13: ("Siobhan", "Nguyen"), 15: ("404",),
    17: ("12.5%",), 18: ("numpy", "2.1"), 21: ("max_retries",), 23: ("cargo test",),
    25: ("192.168.1.10",), 26: ("support@cadence.dev",), 27: ("UA837",),
    28: ("git rebase -i",), 31: ("#ff5733",), 35: ("docs.cadence.dev/setup",), 38: ("$119.99",),
}


def exact_tokens(text, expected):
    """Score unnormalized literals. Reject a match embedded in a larger identifier or address."""
    return sum(bool(re.search(r"(?<![\w@./-])" + re.escape(token) + r"(?![\w@/-]|\.\w)", text))
               for token in expected)


def cached_clips(cache, n):
    if not n:
        return []
    with np.load(cache / "en.npz") as data:
        audio, offsets, refs, ids = (data[k] for k in ("audio", "offsets", "refs", "ids"))
        if len(ids) < n:
            raise ValueError(f"asked for {n} clips but only {len(ids)} cached")
        return [(int(ids[i]), audio[offsets[i]:offsets[i+1]], str(refs[i]), ()) for i in range(n)]


def writing_clips():
    import soundfile as sf

    with tempfile.TemporaryDirectory() as tmp:
        for i, (spoken, ref) in enumerate(PROMPTS):
            if not ref.strip():
                continue
            wav = Path(tmp) / f"{i}.wav"
            subprocess.run(["say", "-o", str(wav), f"--data-format=LEF32@{SR}", spoken], check=True)
            audio, rate = sf.read(wav, dtype="float32")
            if rate != SR or audio.ndim != 1:
                raise ValueError("expected mono 16 kHz speech")
            yield i, audio, ref, CRITICAL.get(i, ())


def silence_clips():
    for ms in range(50, 1501, 10):
        yield ms, np.zeros(ms * SR // 1000, np.float32), "", ()


def measure(clients, clips, kind):
    """Counterbalance order within each dataset. Every engine receives identical samples."""
    engines = list(clients)
    for i, (clip_id, audio, ref, tokens) in enumerate(clips):
        digest = pcm_digest(audio)
        offset = i % len(engines)
        for order, engine in enumerate(engines[offset:] + engines[:offset]):
            t = time.perf_counter()
            tr = clients[engine].transcribe(audio, None, None)
            elapsed = time.perf_counter() - t
            if tr.engine_id != engine:
                raise ValueError("wrong engine replied")
            edits, words = errors(ref, tr.text, "en")
            yield {"set": kind, "clip": clip_id, "pcm_sha256": digest, "engine": engine, "order": order,
                   "samples": len(audio), "host_ms": round(1000 * tr.latency_s, 3),
                   "roundtrip_ms": round(1000 * elapsed, 3), "errors": edits, "words": words,
                   "exact": tr.text == ref, "critical_hits": exact_tokens(tr.text, tokens),
                   "critical_total": len(tokens), "nonempty": bool(tr.text.strip())}


def summary(rows):
    words = sum(r["words"] for r in rows)
    edits = sum(r["errors"] for r in rows)
    p50, p95 = np.percentile([r["host_ms"] for r in rows], [50, 95])
    return {"n": len(rows), "errors": edits, "words": words,
            "wer_pct": round(100 * edits / words, 2) if words else None,
            "host_p50_ms": round(float(p50), 2), "host_p95_ms": round(float(p95), 2),
            **{k: sum(r[k] for r in rows) for k in ("exact", "critical_hits", "critical_total", "nonempty")}}


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--engines", nargs="+", choices=["nano-q3", "nano-q4-gguf", "apple-speech"], default=["nano-q3"])
    ap.add_argument("--q3", type=Path, help="directory of pinned Q3 model files")
    ap.add_argument("--gguf", type=Path, help="directory of pinned Q4 GGUF model")
    ap.add_argument("--hosts", type=Path, help="override built host directory, e.g. Cadence.app/Contents/MacOS")
    ap.add_argument("--cache", type=Path, default=common.CLIP_CACHE)
    ap.add_argument("--n", type=int, default=50, help="cached FLEURS English clips, 0 to skip")
    ap.add_argument("--quiet", action="store_true", help="repeat the same English clips at -30 dB gain")
    ap.add_argument("--writing", action="store_true", help="render 35 speech fixtures locally with macOS say")
    ap.add_argument("--out", type=Path, default=RESULTS / "verified/quality.json")
    a = ap.parse_args()
    if a.n < 0 or len(set(a.engines)) != len(a.engines):
        ap.error("use distinct engines and a non-negative clip count")

    sets = {"silence": list(silence_clips())}
    if a.n:
        sets["fleurs_en"] = cached_clips(a.cache, a.n)
        if a.quiet:
            gain = np.float32(10 ** (-30 / 20))
            sets["fleurs_en_minus30db"] = [(i, audio * gain, ref, tokens)
                                           for i, audio, ref, tokens in sets["fleurs_en"]]
    if a.writing:
        sets["writing"] = list(writing_clips())
    directories = {"nano-q3": a.q3, "nano-q4-gguf": a.gguf}
    result = dict(environment(), hints=None, language=None, warmup="1.5s zeros", engines={}, summary={}, rows=[])
    with ExitStack() as stack:
        clients = {}
        for engine in a.engines:
            client, identity = stack.enter_context(verified_host(engine, directories.get(engine), a.hosts))
            client.transcribe(np.zeros(SR * 3 // 2, np.float32), None, None)
            clients[engine] = client
            result["engines"][engine] = identity
        for kind, clips in sets.items():
            rows = list(measure(clients, clips, kind))
            result["rows"].extend(rows)
            result["summary"][kind] = {e: summary([r for r in rows if r["engine"] == e]) for e in clients}
            print(kind, json.dumps(result["summary"][kind]), flush=True)
    a.out.parent.mkdir(parents=True, exist_ok=True)
    a.out.write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
