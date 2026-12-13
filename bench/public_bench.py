"""Evaluate Cadence (nano-q4 Rust MLX host) against open-source public ASR benchmarks.

Usage:
    uv run python -m bench.public_bench [--n 100] [--model PATH] [--out results/public_bench.json]
"""

from __future__ import annotations

import argparse
import io
import json
import os
import select
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import librosa
import numpy as np
import soundfile as sf
from datasets import Audio, load_dataset

from bench.common import RESULTS, ROOT, SR, errors, normalize
from cadence.asr.base import Hints
from cadence.host.client import EngineClient

HOST_BIN = ROOT / "target" / "release" / "cadence-engine-host"
DEFAULT_OUT = RESULTS / "public_bench.json"

DATASETS = [
    ("fleurs_en", "google/fleurs", "en_us", "test", "raw_transcription", 1),
    ("librispeech_clean", "hf-audio/esb-datasets-test-only-sorted", "librispeech", "test.clean", "text", 3),
    ("librispeech_other", "hf-audio/esb-datasets-test-only-sorted", "librispeech", "test.other", "text", 3),
    ("common_voice_en", "hf-audio/esb-datasets-test-only-sorted", "common_voice", "test", "text", 3),
    ("ami", "hf-audio/esb-datasets-test-only-sorted", "ami", "test", "text", 3),
    ("earnings22", "hf-audio/esb-datasets-test-only-sorted", "earnings22", "test", "text", 3),
]


def default_model_dir() -> Path:
    """Resolve local nano-q4 weights from repo models/ or macOS Application Support."""
    repo_model = ROOT / "models" / "nano-q4"
    if repo_model.exists():
        return repo_model
    return Path.home() / "Library" / "Application Support" / "dev.cadence.desktop" / "models" / "nano-q4"


def wait_ready(proc: subprocess.Popen, timeout: float = 120.0) -> None:
    """Block until the engine host prints READY or exits."""
    deadline = time.monotonic() + timeout
    buf = b""
    while b"READY\n" not in buf:
        left = deadline - time.monotonic()
        if left <= 0 or not select.select([proc.stdout], [], [], left)[0]:
            raise RuntimeError(f"host not ready within {timeout}s; buf={buf!r}")
        chunk = os.read(proc.stdout.fileno(), 4096)
        if not chunk:
            raise RuntimeError(f"host exited during startup (code {proc.wait()}); buf={buf!r}")
        buf += chunk


def decode_audio(audio_obj: dict) -> tuple[np.ndarray, float]:
    """Decode audio bytes or path and resample to 16 kHz mono float32."""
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


def run_benchmarks(n_clips: int, model_dir: Path, out_path: Path) -> None:
    """Stream public datasets through cadence-engine-host and write JSON results."""
    if not HOST_BIN.exists():
        raise FileNotFoundError(f"Missing binary: {HOST_BIN} (run cargo build --release -p cadence-nano)")
    if not model_dir.exists():
        raise FileNotFoundError(f"Missing model dir: {model_dir}")

    tmpdir = tempfile.mkdtemp(dir="/tmp", prefix="cad-pub-")
    sock = os.path.join(tmpdir, "s")
    proc = subprocess.Popen(
        [
            str(HOST_BIN),
            "--socket", sock,
            "--engine-id", "nano-q4",
            "--model", str(model_dir),
            "--license", "Apache-2.0",
        ],
        stdout=subprocess.PIPE,
        bufsize=0,
    )

    client: EngineClient | None = None
    results = {
        "engine": "nano-q4 (cadence-engine-host MLX GPU)",
        "model": "nano-q4 (local weights)",
        "target_n": n_clips,
        "measured_at": time.strftime("%Y-%m-%d %H:%M:%S"),
        "datasets": {},
    }

    try:
        t_boot = time.perf_counter()
        wait_ready(proc, timeout=120.0)
        client = EngineClient(sock)
        client.transcribe(np.zeros(int(1.5 * SR), dtype=np.float32), "en", Hints(transcript_mode="verbatim"))
        print(f"Host ready & warmed up in {time.perf_counter() - t_boot:.2f}s", flush=True)

        hints = Hints(transcript_mode="verbatim")
        for key, repo, cfg, split, text_col, stride in DATASETS:
            t_ds = time.perf_counter()
            print(f"\n--- Streaming {key}: {repo} [{cfg}] ({split}), stride={stride} ---", flush=True)
            try:
                ds = load_dataset(repo, cfg, split=split, streaming=True)
                ds = ds.cast_column("audio", Audio(decode=False))
                valid_seen = 0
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

                    tr = client.transcribe(audio, "en", hints)
                    de, dn = errors(ref, tr.text, "en")
                    if dn <= 0:
                        continue
                    err_counts.append(int(de))
                    ref_counts.append(int(dn))
                    latencies_s.append(float(tr.latency_s))
                    audio_durations_s.append(dur_s)

                    if len(err_counts) % 25 == 0:
                        cur_wer = 100.0 * sum(err_counts) / sum(ref_counts)
                        print(f"  {key}: {len(err_counts)}/{n_clips} clips (running WER {cur_wer:.2f}%)", flush=True)
                    if len(err_counts) >= n_clips:
                        break

                tot_err = sum(err_counts)
                tot_ref = sum(ref_counts)
                wer_pct = round(100.0 * tot_err / tot_ref, 2) if tot_ref else None
                ci95 = bootstrap_ci(err_counts, ref_counts) if err_counts else None
                lat_ms = [x * 1000.0 for x in latencies_s]
                tot_audio = sum(audio_durations_s)
                tot_compute = sum(latencies_s)
                rtfx = round(tot_audio / tot_compute, 1) if tot_compute > 0 else None

                ds_res = {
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
            except Exception as e:
                results["datasets"][key] = {"error": f"{type(e).__name__}: {e}"}
                print(f"ERROR {key}: {type(e).__name__}: {e}", flush=True)

        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(json.dumps(results, indent=2) + "\n")
        print(f"\nSaved results to {out_path}", flush=True)
    finally:
        if client is not None:
            try:
                client.shutdown()
            except Exception:
                pass
            client.close()
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
        if proc.stdout:
            proc.stdout.close()
        shutil.rmtree(tmpdir, ignore_errors=True)


def main() -> None:
    ap = argparse.ArgumentParser(description="Benchmark Cadence nano-q4 against public FLEURS & ESB splits.")
    ap.add_argument("--n", type=int, default=100, help="Number of clips per dataset split (default: 100)")
    ap.add_argument("--model", type=Path, default=default_model_dir(), help="Path to local nano-q4 model directory")
    ap.add_argument("--out", type=Path, default=DEFAULT_OUT, help="Output JSON path (default: results/public_bench.json)")
    args = ap.parse_args()
    run_benchmarks(args.n, args.model, args.out)


if __name__ == "__main__":
    main()
