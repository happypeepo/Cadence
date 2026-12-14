"""Evaluate Cadence (nano-q3 Rust MLX host) against open-source public ASR benchmarks.

Usage:
    uv run python -m bench.public_bench [--n 100] [--model PATH] [--out results/verified/public_bench.json]
"""

from __future__ import annotations

import argparse
import io
import json
import time
from pathlib import Path

import numpy as np

from bench.common import RESULTS, SR, errors, normalize
from bench.evidence import environment, model_dir, pcm_digest, verified_host
from cadence.asr.base import Hints

ENGINE = "nano-q3"
DEFAULT_OUT = RESULTS / "verified" / "public_bench.json"

DATASETS = [
    ("fleurs_en", "google/fleurs", "en_us", "test", "raw_transcription", 1),
    ("librispeech_clean", "hf-audio/esb-datasets-test-only-sorted", "librispeech", "test.clean", "text", 3),
    ("librispeech_other", "hf-audio/esb-datasets-test-only-sorted", "librispeech", "test.other", "text", 3),
    ("common_voice_en", "hf-audio/esb-datasets-test-only-sorted", "common_voice", "test", "text", 3),
    ("ami", "hf-audio/esb-datasets-test-only-sorted", "ami", "test", "text", 3),
    ("earnings22", "hf-audio/esb-datasets-test-only-sorted", "earnings22", "test", "text", 3),
]


def decode_audio(audio_obj: dict) -> tuple[np.ndarray, float]:
    """Decode audio bytes or path and resample to 16 kHz mono float32."""
    import soundfile as sf

    raw_bytes = audio_obj.get("bytes")
    if raw_bytes is not None:
        audio, sr = sf.read(io.BytesIO(raw_bytes), dtype="float32")
    elif audio_obj.get("path"):
        audio, sr = sf.read(audio_obj["path"], dtype="float32")
    else:
        raise ValueError("audio entry has neither bytes nor path")
    if audio.ndim > 1:
        audio = audio.mean(axis=1)
    if sr != SR:
        import librosa
        audio = librosa.resample(audio, orig_sr=sr, target_sr=SR)
    audio = np.ascontiguousarray(audio, dtype=np.float32)
    return audio, float(len(audio) / SR)


def bootstrap_ci(err_counts: list[int], ref_counts: list[int], n_boot: int = 1000, seed: int = 42) -> list[float]:
    """Compute 95% bootstrap confidence interval for corpus WER (%)."""
    rng = np.random.default_rng(seed)
    e = np.asarray(err_counts, dtype=np.float64)
    r = np.asarray(ref_counts, dtype=np.float64)
    n = len(e)
    idx = rng.integers(0, n, size=(n_boot, n))
    tot_r = r[idx].sum(axis=1)
    tot_e = e[idx].sum(axis=1)
    wers = np.where(tot_r > 0, 100.0 * tot_e / tot_r, np.nan)
    lo, hi = np.nanpercentile(wers, [2.5, 97.5])
    return [round(float(lo), 2), round(float(hi), 2)]


def run_benchmarks(n_clips: int, directory: Path, out_path: Path, hosts: Path | None = None) -> None:
    """Record a complete, reproducible host-only run. Never promote a partial run."""
    from datasets import Audio, load_dataset

    if n_clips < 1:
        raise ValueError("--n must be positive")
    results = dict(environment(), schema=1, language="en", transcript_mode="verbatim",
                   warmup="1.5s zeros", bootstrap_seed=42, target_n=n_clips, datasets={})
    with verified_host(ENGINE, directory, hosts) as (client, identity):
        results["engine"] = identity
        hints = Hints(transcript_mode="verbatim")
        client.transcribe(np.zeros(int(1.5 * SR), dtype=np.float32), "en", hints)
        for key, repo, cfg, split, text_col, stride in DATASETS:
            t_ds = time.perf_counter()
            print(f"\n--- Streaming {key}: {repo} [{cfg}] ({split}), stride={stride} ---", flush=True)
            ds = load_dataset(repo, cfg, split=split, streaming=True)
            ds = ds.cast_column("audio", Audio(decode=False))
            valid_seen = 0
            clips = []
            err_counts: list[int] = []
            ref_counts: list[int] = []
            latencies_s: list[float] = []
            audio_durations_s: list[float] = []

            for row in ds:
                ref = (row.get(text_col) or "").strip()
                if not ref or not normalize(ref, "en"):
                    continue
                try:
                    audio, dur_s = decode_audio(row["audio"])
                except Exception:
                    continue
                if dur_s < 1.5 or dur_s > 25.0:
                    continue
                valid_seen += 1
                if stride > 1 and ((valid_seen - 1) % stride != 0):
                    continue

                t0 = time.perf_counter()
                tr = client.transcribe(audio, "en", hints)
                elapsed = time.perf_counter() - t0
                if tr.engine_id != ENGINE:
                    raise ValueError("wrong engine replied")
                de, dn = errors(ref, tr.text, "en")
                if dn <= 0:
                    continue
                clips.append({"engine": tr.engine_id, "pcm_sha256": pcm_digest(audio),
                              "errors": int(de), "words": int(dn), "host_s": tr.latency_s,
                              "roundtrip_s": elapsed, "audio_s": dur_s, "exact": ref == tr.text})
                err_counts.append(int(de))
                ref_counts.append(int(dn))
                latencies_s.append(float(tr.latency_s))
                audio_durations_s.append(dur_s)

                if len(err_counts) % 25 == 0:
                    cur_wer = 100.0 * sum(err_counts) / sum(ref_counts)
                    print(f"  {key}: {len(err_counts)}/{n_clips} clips (running WER {cur_wer:.2f}%)", flush=True)
                if len(err_counts) >= n_clips:
                    break

            if len(clips) != n_clips:
                raise ValueError(f"{key}: expected {n_clips} clips, received {len(clips)}")
            tot_err = sum(err_counts)
            tot_ref = sum(ref_counts)
            wer_pct = round(100.0 * tot_err / tot_ref, 2) if tot_ref else None
            ci95 = bootstrap_ci(err_counts, ref_counts) if err_counts else None
            lat_ms = [x * 1000.0 for x in latencies_s]
            tot_audio = sum(audio_durations_s)
            tot_compute = sum(latencies_s)
            rtfx = round(tot_audio / tot_compute, 1) if tot_compute > 0 else None

            ds_res = {
                "clips": clips,
                "repo": repo,
                "config": cfg,
                "split": split,
                "stride": stride,
                "n": len(err_counts),
                "total_ref_words": tot_ref,
                "total_errors": tot_err,
                "wer_pct": wer_pct,
                "ci95": ci95,
                "median_latency_ms": round(float(np.median(lat_ms)), 1) if lat_ms else None,
                "p95_latency_ms": round(float(np.percentile(lat_ms, 95)), 1) if lat_ms else None,
                "median_audio_s": round(float(np.median(audio_durations_s)), 2) if audio_durations_s else None,
                "total_audio_s": round(tot_audio, 1),
                "total_compute_s": round(tot_compute, 2),
                "rtfx": rtfx,
                "wall_s": round(time.perf_counter() - t_ds, 1),
            }
            results["datasets"][key] = ds_res
            print(
                f"DONE {key}: n={ds_res['n']}, WER={wer_pct}% {ci95}, "
                f"p50={ds_res['median_latency_ms']}ms, p95={ds_res['p95_latency_ms']}ms, "
                f"RTFx={rtfx}x (wall {ds_res['wall_s']}s)",
                flush=True,
            )
    out_path.parent.mkdir(parents=True, exist_ok=True)
    tmp = out_path.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(results, indent=2, allow_nan=False) + "\n")
    tmp.replace(out_path)
    print(f"Saved results to {out_path}", flush=True)


def main() -> None:
    ap = argparse.ArgumentParser(description="Benchmark Cadence nano-q3 against public FLEURS & ESB splits.")
    ap.add_argument("--n", type=int, default=100, help="Number of clips per dataset split (default: 100)")
    ap.add_argument("--model", type=Path, default=model_dir(ENGINE), help="Path to local nano-q3 model directory")
    ap.add_argument("--out", type=Path, default=DEFAULT_OUT, help="Output JSON path (default: results/verified/public_bench.json)")
    ap.add_argument("--hosts", type=Path, help="directory of packaged host binaries")
    args = ap.parse_args()
    run_benchmarks(args.n, args.model, args.out, args.hosts)


if __name__ == "__main__":
    main()
