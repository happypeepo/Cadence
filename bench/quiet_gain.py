"""Local paired gain experiment. Uses only cached English recordings and installed MLX weights."""
import argparse
from pathlib import Path

import numpy as np

from bench.evidence import verified_host
from bench.quality import cached_clips, measure, summary


def gain(pcm):
    peak = np.abs(pcm).max(initial=0)
    if not 0.00002 <= peak < 0.001:
        return pcm
    # Require a changing envelope, avoiding steady background noise.
    if len(pcm) < 3200:
        return pcm
    frames = pcm[:len(pcm)//320*320].reshape(-1, 320)
    energy = np.sum(frames * frames, axis=1)
    if energy.max() < 4 * energy.mean():
        return pcm
    return pcm * np.float32(min(16, 0.005 / peak))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cache", type=Path)
    parser.add_argument("weights", type=Path)
    args = parser.parse_args()
    clips = cached_clips(args.cache, 50)
    with verified_host("nano-q3", args.weights) as (client, identity):
        print(identity["binary_sha256"])
        for db in (0, -30, -20, -10):
            raw = [(i, x * np.float32(10 ** (db / 20)), r, t) for i, x, r, t in clips]
            adjusted = [(i, gain(x), r, t) for i, x, r, t in raw]
            changed = sum(x[1] is not y[1] for x, y in zip(raw, adjusted))
            for name, data in (("raw", raw), ("adjusted", adjusted)):
                scores = summary(list(measure({"nano-q3": client}, data, name)))
                print(db, name, changed, scores["errors"], scores["words"], scores["wer_pct"], flush=True)
