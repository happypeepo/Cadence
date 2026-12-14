"""Render a matched public host run with `uv run python -m bench.render_charts [--check]`.

Older comparison charts have no complete per-clip inputs and remain historical artifacts.
"""
import argparse
import json
import math
import re
import statistics
import xml.etree.ElementTree as ET
from pathlib import Path
from xml.sax.saxutils import escape

from bench.evidence import MANIFEST, model_entry, sha256
from bench.public_bench import DATASETS, DEFAULT_OUT, ENGINE

LABELS = {
    "fleurs_en": "FLEURS English", "librispeech_clean": "LibriSpeech Clean",
    "librispeech_other": "LibriSpeech Other", "common_voice_en": "Common Voice",
    "ami": "AMI Meetings", "earnings22": "Earnings22",
}
PALETTES = {"light": ("#fcfdfd", "#183330", "#067568"), "dark": ("#101619", "#edf5f4", "#7de3ce")}


def validate(data):
    """Fail closed on stand-ins, unverifiable identities or mixed/edited result sets."""
    expected = model_entry(ENGINE)
    host = data.get("engine")
    if (data.get("schema") != 1 or data.get("scope") != "host" or not isinstance(host, dict)
            or host.get("id") != ENGINE or any(host.get(k) != expected[k] for k in ("files", "runtime", "source"))
            or data.get("manifest_sha256") != sha256(MANIFEST)
            or not re.fullmatch("[0-9a-f]{64}", host.get("binary_sha256", ""))
            or not re.fullmatch("[0-9a-f]{40}", data.get("source_commit", ""))
            or data.get("language") != "en" or data.get("transcript_mode") != "verbatim"
            or not all(data.get(k) for k in ("normalizer", "platform", "machine", "warmup", "timing", "measured_at"))):
        raise ValueError("expected a versioned, pinned MLX host run")
    if set(data["datasets"]) != LABELS.keys() or data["target_n"] < 1:
        raise ValueError("missing or unexpected split")
    for key, repo, config, split, _, stride in DATASETS:
        ds = data["datasets"][key]
        rows = ds["clips"]
        if ([ds[k] for k in ("repo", "config", "split", "stride")] != [repo, config, split, stride]
                or len(rows) != ds["n"] or ds["n"] != data["target_n"]):
            raise ValueError(f"{key}: incompatible split or count")
        if any(r["engine"] != ENGINE or not re.fullmatch("[0-9a-f]{64}", r["pcm_sha256"])
               or r["words"] <= 0 or r["errors"] < 0 or not math.isfinite(r["host_s"]) or r["host_s"] < 0
               for r in rows):
            raise ValueError(f"{key}: wrong engine or invalid measurement")
        words, edits = (sum(r[k] for r in rows) for k in ("words", "errors"))
        if (words != ds["total_ref_words"] or edits != ds["total_errors"]
                or round(100 * edits / words, 2) != ds["wer_pct"]
                or round(statistics.median(1000 * r["host_s"] for r in rows), 1) != ds["median_latency_ms"]):
            raise ValueError(f"{key}: summary disagrees with per-clip evidence")


def render(data, palette):
    bg, fg, accent = palette
    parts = [
        '<svg xmlns="http://www.w3.org/2000/svg" width="840" height="370" viewBox="0 0 840 370" '
        'font-family="system-ui,sans-serif" font-size="14" role="img" aria-label="English host measurements">',
        f'<rect width="840" height="370" rx="12" fill="{bg}"/>',
    ]

    def text(x, y, label, size=14, color=fg):
        parts.append(f'<text x="{x}" y="{y}" font-size="{size}" fill="{color}">{escape(label)}</text>')

    text(22, 34, f'{ENGINE} · English · warmed host · verbatim', 19)
    text(22, 60, f'{data["target_n"]} clips per split · {data["platform"]} · {data["source_commit"][:10]}', 13, accent)
    text(22, 95, "Dataset")
    text(226, 95, "Word error rate")
    text(646, 95, "Median host latency")
    ceiling = max(1, max(d["wer_pct"] for d in data["datasets"].values()))
    for i, (key, label) in enumerate(LABELS.items()):
        y = 127 + i * 37
        ds = data["datasets"][key]
        text(22, y, label)
        width = 309 * ds["wer_pct"] / ceiling
        parts.append(f'<rect x="226" y="{y-11}" width="{width:.2f}" height="11" rx="3" fill="{accent}"/>')
        text(547, y, f'{ds["wer_pct"]:.2f}%')
        text(646, y, f'{ds["median_latency_ms"]:.1f} ms')
    text(22, 349, "Host time excludes audio capture, transport, text processing and insertion.", 13)
    return "\n".join(parts + ["</svg>", ""])


def generate(source, output, check=False):
    data = json.loads(source.read_text())
    validate(data)
    for theme, palette in PALETTES.items():
        path = output / f"public-bench-{theme}.svg"
        svg = render(data, palette)
        ET.fromstring(svg)
        if check:
            if path.read_text() != svg:
                raise ValueError(f"stale chart: {path}")
        else:
            output.mkdir(parents=True, exist_ok=True)
            path.write_text(svg)


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--source", type=Path, default=DEFAULT_OUT)
    ap.add_argument("--output", type=Path, default=DEFAULT_OUT.parent / "charts")
    ap.add_argument("--check", action="store_true")
    args = ap.parse_args()
    generate(args.source, args.output, args.check)
