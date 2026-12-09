"""Milestone 6 of the Rust Nano runtime: the Rust and Python hosts on FLEURS, through EngineManager.

uv run python -m bench.rust_parity [--n 50]   (cargo build --release -p cadence-nano first)

Keeps both hosts loaded and alternates clips between them (one request at a time), and
writes results/rust_parity/{rows.jsonl,summary.json}: identical-transcript rate, error rate per engine,
engine-side latency (excludes the socket), and each host process's RSS after warm-up and after the run.
"""

import argparse
import json

import numpy as np
import psutil

from bench.common import LANGS, RESULTS, ROOT, TRANSCRIPT_MODE, errors, load_fleurs, write_jsonl
from cadence.asr.base import Hints
from cadence.host.manager import EngineManager

ENGINES = ["nano-q4-rust", "nano-q4"]


def run(clips):
    """Both hosts loaded, clips alternated between them so both see the same thermal state (a fanless
    M4 Air throttles over a run); one request at a time, so they never share the GPU."""
    out, rss = {e: {} for e in ENGINES}, {}
    hints = Hints(transcript_mode=TRANSCRIPT_MODE)
    managers = {e: EngineManager(manifest=str(ROOT / "models.toml"), ready_timeout=120) for e in ENGINES}
    try:
        for e, m in managers.items():
            m.start(e)
            m.transcribe(clips[0][2], clips[0][0], hints)  # warm-up: first call compiles kernels
            rss[e] = [psutil.Process(m._current.proc.pid).memory_info().rss]
        for k, (lang, i, audio, _) in enumerate(clips):
            order = ENGINES if k % 2 == 0 else ENGINES[::-1]
            for e in order:
                t = managers[e].transcribe(audio, lang, hints)
                out[e][(lang, i)] = (t.text, t.latency_s)
        for e, m in managers.items():
            rss[e].append(psutil.Process(m._current.proc.pid).memory_info().rss)
    finally:
        for m in managers.values():
            m.close()
    return out, rss


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--n", type=int, default=50)
    a = ap.parse_args()
    clips = [(lang, i, c["audio"], c["ref"]) for lang in LANGS for i, c in enumerate(load_fleurs(lang, a.n))]
    out, rss = run(clips)

    rows, summary = [], {"n_clips": len(clips), "engines": {}}
    (rust, rust_rss), (py, py_rss) = (out["nano-q4-rust"], rss["nano-q4-rust"]), (out["nano-q4"], rss["nano-q4"])
    for lang, i, _, ref in clips:
        r, p = rust[(lang, i)], py[(lang, i)]
        rows.append({"lang": lang, "i": i, "ref": ref, "rust": r[0], "python": p[0], "identical": r[0] == p[0],
                     "rust_s": r[1], "python_s": p[1]})
    for e, res, rss in [("nano-q4-rust", rust, rust_rss), ("nano-q4", py, py_rss)]:
        lat = np.array([s for _, s in res.values()])
        per_lang = {}
        for lang in LANGS:
            errs = [errors(ref, res[(lang, i)][0], lang) for l2, i, _, ref in clips if l2 == lang]
            per_lang[lang] = round(100 * sum(x for x, _ in errs) / sum(n for _, n in errs), 2)
        summary["engines"][e] = {"error_rate_mean": round(float(np.mean(list(per_lang.values()))), 2),
                                 "error_rate": per_lang, "p50_s": round(float(np.percentile(lat, 50)), 4),
                                 "p95_s": round(float(np.percentile(lat, 95)), 4), "host_rss_mb_after_warmup": round(rss[0] / 2**20),
                                 "host_rss_mb_after_run": round(rss[1] / 2**20)}
    same = [r["identical"] for r in rows]
    summary["identical"] = round(sum(same) / len(same), 4)
    summary["identical_by_lang"] = {l: round(np.mean([r["identical"] for r in rows if r["lang"] == l]), 3) for l in LANGS}
    out = RESULTS / "rust_parity"
    out.mkdir(parents=True, exist_ok=True)
    write_jsonl(out / "rows.jsonl", rows)
    (out / "summary.json").write_text(json.dumps(summary, indent=2))
    print(json.dumps(summary, indent=2))


if __name__ == "__main__":
    main()
