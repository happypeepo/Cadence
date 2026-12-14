"""Transcribe FLEURS with an MLX model and record accuracy and runtime.

uv run python -m bench.run_mlx --family cohere --model <hub id or dir> --variant <name> --n 50
"""

import argparse
import json
import time
from pathlib import Path

import numpy as np

from bench.common import LANGS, RESULTS, SR, TRANSCRIPT_MODE, error_rate, load_fleurs, write_jsonl


def dir_size(path):
    # resolve(): the HF cache stores snapshot files as symlinks into blobs/.
    return sum(p.resolve().stat().st_size for p in Path(path).rglob("*") if p.is_file())


def hub_snapshot(model):
    """(snapshot dir, size on disk) of a cached Hub repo, or (None, None)."""
    from huggingface_hub import scan_cache_dir
    for repo in scan_cache_dir().repos:
        if repo.repo_id == model and repo.repo_type == "model":
            rev = max(repo.revisions, key=lambda r: r.last_modified)
            return rev.snapshot_path, rev.size_on_disk
    return None, None


def disk_sizes(model):
    """(bytes the runtime loads, bytes downloaded from the Hub)."""
    if Path(model).exists():
        return dir_size(model), None
    snap, download = hub_snapshot(model)
    if snap is None:
        return None, None
    return download, download


def transcribe(model, family, audio, lang):
    assert family == "cohere", family  # Phonon and Qwen3-ASR were removed after step 1 (see git history)
    out = model.generate(audio, language=lang, transcript_mode=TRANSCRIPT_MODE)
    return out.text.strip(), getattr(out, "generation_tokens", None)


def main():
    import mlx.core as mx
    ap = argparse.ArgumentParser()
    ap.add_argument("--family", required=True, choices=["cohere"])
    ap.add_argument("--model", required=True)
    ap.add_argument("--variant", required=True)
    ap.add_argument("--n", type=int, default=50)
    ap.add_argument("--langs", nargs="*")
    args = ap.parse_args()
    langs = args.langs or LANGS

    from mlx_audio.stt import load

    # Load every clip before the baseline so data loading stays out of the memory numbers.
    clips_by_lang = {lang: load_fleurs(lang, args.n) for lang in langs}
    mx.reset_peak_memory()
    t0 = time.perf_counter()
    model = load(args.model)
    load_s = time.perf_counter() - t0
    load_peak = mx.get_peak_memory()

    out_dir = RESULTS / args.variant
    lat, durs, per_lang = [], [], {}
    warmed = False
    for lang in langs:
        clips = clips_by_lang[lang]
        if not warmed:  # first call compiles kernels; keep it out of the latency numbers
            transcribe(model, args.family, clips[0]["audio"], lang)
            warmed = True
        rows = []
        for c in clips:
            t = time.perf_counter()
            hyp, toks = transcribe(model, args.family, c["audio"], lang)
            dt = time.perf_counter() - t
            dur = len(c["audio"]) / SR
            lat.append(dt)
            durs.append(dur)
            rows.append({"id": c["id"], "lang": lang, "dur": dur, "latency": dt, "tokens": toks, "ref": c["ref"], "hyp": hyp})
        write_jsonl(out_dir / f"{lang}.jsonl", rows)
        per_lang[lang] = error_rate(rows, lang)
        print(f"{args.variant} {lang}: err={per_lang[lang]:.4f} n={len(rows)}", flush=True)

    lat, durs = np.array(lat), np.array(durs)
    disk_bytes, download_bytes = disk_sizes(args.model)
    near10 = lat[(durs >= 7) & (durs <= 13)]
    meta = {
        "family": args.family, "model": args.model, "variant": args.variant, "n": args.n, "langs": langs,
        "load_s": load_s,
        "disk_bytes": disk_bytes, "download_bytes": download_bytes,
        "load_peak_metal_bytes": load_peak,
        "peak_metal_bytes": mx.get_peak_memory(),
        "p50_s": float(np.percentile(lat, 50)), "p95_s": float(np.percentile(lat, 95)),
        "p50_10s_s": float(np.percentile(near10, 50)) if len(near10) else None,
        "p95_10s_s": float(np.percentile(near10, 95)) if len(near10) else None,
        "n_10s": int(len(near10)),
        "rtfx": float(durs.sum() / lat.sum()),
        "error_rate": per_lang,
    }
    (out_dir / "meta.json").write_text(json.dumps(meta, indent=2))
    print(json.dumps({k: v for k, v in meta.items() if k != "error_rate"}, indent=2))


if __name__ == "__main__":
    main()
