"""Transcribing at pauses while the user talks: accuracy and release-to-text cost, against one pass at release.

uv run python -m bench.segmented [--n 20] [--langs en,de,ja,ar,vi]   (Rust host: cargo build --release first)

Splits each FLEURS clip at pauses (cadence.phone.segment), transcribes each segment as a streaming receiver
would, and compares the joined text with one pass over the whole clip. "Final" latency is what is left at
release: the last segment, against the whole clip. Whole and last segment alternate on the same host, so
thermal state affects both alike.
"""

import argparse
import json

import numpy as np

from bench.common import RESULTS, ROOT, TRANSCRIPT_MODE, errors, load_fleurs
from cadence.asr.base import Hints
from cadence.host.manager import EngineManager
from cadence.phone.segment import SR, split_points


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--n", type=int, default=20)
    ap.add_argument("--langs", default="en,de,ja,ar,vi")
    ap.add_argument("--engine", default="nano-q4")
    a = ap.parse_args()
    hints = Hints(transcript_mode=TRANSCRIPT_MODE)
    rows = []
    with EngineManager(manifest=str(ROOT / "models.toml"), ready_timeout=120) as m:
        m.start(a.engine)
        for lang in a.langs.split(","):
            for c in load_fleurs(lang, a.n):
                audio = c["audio"]
                cuts = split_points(audio)
                bounds = [0, *cuts, len(audio)]
                segs = [audio[s:e] for s, e in zip(bounds, bounds[1:])]
                whole = m.transcribe(audio, lang, hints)
                parts = [m.transcribe(s, lang, hints) for s in segs]
                joiner = "" if lang in ("ja", "zh") else " "
                text = joiner.join(p.text for p in parts if p.text)
                ew, n = errors(c["ref"], whole.text, lang)
                es, _ = errors(c["ref"], text, lang)
                rows.append({"lang": lang, "id": c["id"], "audio_s": len(audio) / SR, "segments": len(segs),
                             "last_s": len(segs[-1]) / SR, "words": n, "err_whole": ew, "err_seg": es,
                             "whole_ms": whole.latency_s * 1000, "last_ms": parts[-1].latency_s * 1000})
                print(json.dumps(rows[-1]), flush=True)
    out = RESULTS / "segmented"
    out.mkdir(parents=True, exist_ok=True)
    (out / "rows.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
    print("\nlang  clips  segs/clip  err whole  err seg   final ms whole -> last (p50, p95)")
    for lang in a.langs.split(","):
        r = [x for x in rows if x["lang"] == lang]
        w = sum(x["words"] for x in r)
        wm, lm = np.array([x["whole_ms"] for x in r]), np.array([x["last_ms"] for x in r])
        print(f"{lang:4}  {len(r):5}  {np.mean([x['segments'] for x in r]):9.1f}  "
              f"{100 * sum(x['err_whole'] for x in r) / w:9.2f}  {100 * sum(x['err_seg'] for x in r) / w:7.2f}   "
              f"{np.median(wm):.0f}/{np.percentile(wm, 95):.0f} -> {np.median(lm):.0f}/{np.percentile(lm, 95):.0f}")


if __name__ == "__main__":
    main()
