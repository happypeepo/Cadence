"""Generate theme-aware GitHub README SVG charts from benchmark results.

Stdlib-only. Generates 5 paired SVGs (-light.svg / -dark.svg) into docs/assets/charts/.

Usage:
    uv run python bench/render_charts.py
    uv run python bench/render_charts.py --check
"""

from __future__ import annotations

import argparse
import json
import sys
import xml.etree.ElementTree as ET
from pathlib import Path
from xml.sax.saxutils import escape

ROOT = Path(__file__).resolve().parent.parent
RESULTS_JSON = ROOT / "results" / "public_bench.json"
OUT_DIR = ROOT / "docs" / "assets" / "charts"

FONT_FAMILY = "-apple-system, BlinkMacSystemFont, 'Segoe UI', Helvetica, Arial, sans-serif"

PALETTES = {
    "light": {
        "fg": "#1f2328",
        "muted": "#656d76",
        "grid": "#eaeef2",
        "border": "#d0d7de",
        "panel": "#f6f8fa",
        "cadence": "#0969da",
        "wispr": "#8250df",
        "wisprLight": "#a475f9",
        "swCloud": "#1a7f37",
        "swLocal": "#2da44e",
        "whisper": "#6e7781",
        "parakeet": "#bf8700",
        "apple": "#1a7f37",
        "badgeBg": "#ddf4ff",
        "badgeFg": "#0969da",
        "cardBg": "#ffffff",
    },
    "dark": {
        "fg": "#e6edf3",
        "muted": "#8b949e",
        "grid": "#21262d",
        "border": "#30363d",
        "panel": "#161b22",
        "cadence": "#58a6ff",
        "wispr": "#bc8cff",
        "wisprLight": "#d2a8ff",
        "swCloud": "#3fb950",
        "swLocal": "#56d364",
        "whisper": "#8b949e",
        "parakeet": "#d29922",
        "apple": "#3fb950",
        "badgeBg": "#12263f",
        "badgeFg": "#58a6ff",
        "cardBg": "#0d1117",
    },
}


def svg_wrap(width: int, height: int, aria_label: str, body: str) -> str:
    """Wrap body elements in a standalone GitHub-safe UTF-8 SVG document."""
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" '
        f'viewBox="0 0 {width} {height}" font-family="{escape(FONT_FAMILY)}" '
        f'role="img" aria-label="{escape(aria_label)}">\n'
        f"{body}\n"
        f"</svg>\n"
    )


def t(
    x: float,
    y: float,
    text: str,
    *,
    size: float = 12,
    fill: str,
    weight: str | None = None,
    anchor: str | None = None,
    style: str | None = None,
) -> str:
    """Render an XML-escaped <text> element with minimum 12px font size."""
    attrs = [
        f'x="{x:.1f}"' if isinstance(x, float) else f'x="{x}"',
        f'y="{y:.1f}"' if isinstance(y, float) else f'y="{y}"',
        f'font-size="{max(size, 12)}"',
        f'fill="{fill}"',
    ]
    if weight:
        attrs.append(f'font-weight="{weight}"')
    if anchor:
        attrs.append(f'text-anchor="{anchor}"')
    if style:
        attrs.append(f'font-style="{style}"')
    return f'<text {" ".join(attrs)}>{escape(text)}</text>'


def render_public_bench(p: dict[str, str], public_data: dict) -> str:
    """Render Open-Source Benchmarks: Cadence vs. Wispr Flow vs. Superwhisper."""
    W, H = 840, 375
    ds = public_data["datasets"]

    # Left panel: Wispr Flow's Public English Sets (0..11%)
    lx0, lw = 136, 212
    sx_l = lambda v: lx0 + (v / 11.0) * lw

    left_groups = [
        (
            "LibriSpeech",
            f"Clean · n={ds['librispeech_clean']['n']}",
            [
                (ds["librispeech_clean"]["wer_pct"], p["cadence"], True),
                (1.0, p["wispr"], False),
                (1.5, p["wisprLight"], False),
            ],
        ),
        (
            "FLEURS En",
            f"Read · n={ds['fleurs_en']['n']}",
            [
                (ds["fleurs_en"]["wer_pct"], p["cadence"], True),
                (2.1, p["wispr"], False),
                (3.1, p["wisprLight"], False),
            ],
        ),
        (
            "Common Voice",
            f"English · n={ds['common_voice_en']['n']}",
            [
                (ds["common_voice_en"]["wer_pct"], p["cadence"], True),
                (6.8, p["wispr"], False),
                (8.8, p["wisprLight"], False),
            ],
        ),
    ]

    parts: list[str] = [
        t(12, 22, "Open-Source Benchmarks: Cadence vs. Wispr Flow vs. Superwhisper", size=15, weight="700", fill=p["fg"]),
        f'<rect x="650" y="7" width="178" height="22" rx="11" fill="{p["badgeBg"]}"/>',
        t(739, 22, "Lower WER is better", size=12, weight="600", anchor="middle", fill=p["badgeFg"]),
        # Legend row
        f'<rect x="12" y="37" width="11" height="11" rx="2.5" fill="{p["cadence"]}"/>',
        t(27, 47, "Cadence (Local, Free)", size=12, weight="700", fill=p["fg"]),
        f'<rect x="172" y="37" width="11" height="11" rx="2.5" fill="{p["wispr"]}"/>',
        t(187, 47, "Wispr Canto-2 / Raw", size=12, fill=p["muted"]),
        f'<rect x="318" y="37" width="11" height="11" rx="2.5" fill="{p["swCloud"]}"/>',
        t(333, 47, "SW S1-Voice (Cloud)", size=12, fill=p["muted"]),
        f'<rect x="468" y="37" width="11" height="11" rx="2.5" fill="{p["swLocal"]}"/>',
        t(483, 47, "SW Cohere (1.3 GB)", size=12, fill=p["muted"]),
        f'<rect x="606" y="37" width="11" height="11" rx="2.5" fill="{p["parakeet"]}"/>',
        t(621, 47, "SW Parakeet", size=12, fill=p["muted"]),
        f'<rect x="708" y="37" width="11" height="11" rx="2.5" fill="{p["whisper"]}"/>',
        t(723, 47, "SW Whisper Sm", size=12, fill=p["muted"]),
        f'<line x1="416" y1="64" x2="416" y2="342" stroke="{p["border"]}" stroke-width="1" stroke-dasharray="3,3"/>',
        t(lx0, 70, "Wispr's Public English Sets (Canto-2 / Canto-1)", size=12.5, weight="600", fill=p["fg"]),
        t(540, 70, "Superwhisper's ESB Open Sets (S1 / Cohere / Wispr Raw)", size=12.5, weight="600", fill=p["fg"]),
    ]

    for tick in (0, 3, 6, 9):
        x = sx_l(tick)
        parts.append(f'<line x1="{x:.1f}" y1="78" x2="{x:.1f}" y2="318" stroke="{p["grid"]}" stroke-width="1"/>')
        parts.append(t(x, 336, f"{tick}%", size=12, anchor="middle", fill=p["muted"]))

    for gi, (label, sub, bars) in enumerate(left_groups):
        gy = 88 + gi * 78
        parts.append(t(126, gy + 19, label, size=12.5, weight="600", anchor="end", fill=p["fg"]))
        parts.append(t(126, gy + 35, sub, size=12, anchor="end", fill=p["muted"]))
        for bi, (val, col, bold) in enumerate(bars):
            by = gy + bi * 19
            bw = (val / 11.0) * lw
            op = "1" if bold else "0.82"
            parts.append(f'<rect x="{lx0}" y="{by}" width="{bw:.1f}" height="13" rx="3" fill="{col}" opacity="{op}"/>')
            txt = f"{val:.2f}%" if bold else f"{val:.1f}%"
            parts.append(t(lx0 + bw + 6, by + 11, txt, size=12, weight="700" if bold else "500", fill=p["cadence"] if bold else p["fg"]))

    # Right panel: Superwhisper's ESB Open Sets (0..21%)
    rx0, rw = 540, 240
    sx_r = lambda v: rx0 + (v / 21.0) * rw
    right_groups = [
        (
            "LibriSpeech",
            f"Other · n={ds['librispeech_other']['n']}",
            [
                (ds["librispeech_other"]["wer_pct"], p["cadence"], True),
                (2.2, p["swCloud"], False),
                (2.2, p["swLocal"], False),
                (3.5, p["wispr"], False),
                (5.9, p["parakeet"], False),
                (7.3, p["whisper"], False),
            ],
        ),
        (
            "AMI Meetings",
            f"ESB · n={ds['ami']['n']}",
            [
                (ds["ami"]["wer_pct"], p["cadence"], True),
                (7.5, p["swCloud"], False),
                (7.4, p["swLocal"], False),
                (10.6, p["wispr"], False),
                (10.0, p["parakeet"], False),
                (18.2, p["whisper"], False),
            ],
        ),
        (
            "Earnings 22",
            f"ESB · n={ds['earnings22']['n']}",
            [
                (ds["earnings22"]["wer_pct"], p["cadence"], True),
                (8.3, p["swCloud"], False),
                (8.0, p["swLocal"], False),
                (8.6, p["wispr"], False),
                (12.6, p["parakeet"], False),
                (14.3, p["whisper"], False),
            ],
        ),
    ]

    for tick in (0, 5, 10, 15, 20):
        x = sx_r(tick)
        parts.append(f'<line x1="{x:.1f}" y1="78" x2="{x:.1f}" y2="318" stroke="{p["grid"]}" stroke-width="1"/>')
        parts.append(t(x, 336, f"{tick}%", size=12, anchor="middle", fill=p["muted"]))

    for gi, (label, sub, bars) in enumerate(right_groups):
        gy = 84 + gi * 79
        parts.append(t(530, gy + 26, label, size=12.5, weight="600", anchor="end", fill=p["fg"]))
        parts.append(t(530, gy + 42, sub, size=12, anchor="end", fill=p["muted"]))
        for bi, (val, col, bold) in enumerate(bars):
            by = gy + bi * 11.8
            bw = (val / 21.0) * rw
            op = "1" if bold else "0.82"
            parts.append(f'<rect x="{rx0}" y="{by:.1f}" width="{bw:.1f}" height="9.2" rx="2.5" fill="{col}" opacity="{op}"/>')
            txt = f"{val:.2f}%" if bold else f"{val:.1f}%"
            parts.append(t(rx0 + bw + 5, by + 8.5, txt, size=12, weight="700" if bold else "400", fill=p["cadence"] if bold else p["muted"]))

    parts.append(
        t(
            12,
            362,
            "Note: Left panel light-purple = Wispr Canto-1. Cadence beats Wispr Flow (raw) on all 3 ESB sets and matches/beats 1.3 GB Cohere & cloud S1-Voice on AMI.",
            size=12,
            fill=p["muted"],
        )
    )
    return svg_wrap(W, H, "Open-source benchmarks comparing Cadence, Wispr Flow, and Superwhisper", "\n".join(parts))


def render_accuracy_noise(p: dict[str, str], _public_data: dict) -> str:
    """Render Multilingual Accuracy (14-lang FLEURS) & Synthetic Dictation Noise Robustness."""
    W, H = 840, 315
    lx0, lw = 158, 215
    sx_l = lambda v: lx0 + (v / 40.0) * lw

    left_groups = [
        (
            "FLEURS 14-lang",
            "n=700 clips",
            [
                ("Cadence", 6.41, 5.67, 7.16, p["cadence"], True, None),
                ("Whisper", 7.67, 6.91, 8.43, p["whisper"], False, None),
                ("Parakeet", None, None, None, p["parakeet"], False, "9/14 langs only"),
            ],
        ),
        (
            "FLEURS 9-lang",
            "n=450 clips",
            [
                ("Cadence", 6.67, 5.72, 7.71, p["cadence"], True, None),
                ("Whisper", 7.49, 6.53, 8.53, p["whisper"], False, None),
                ("Parakeet", 10.18, 9.21, 11.15, p["parakeet"], False, None),
            ],
        ),
        (
            "Synthetic Dictation",
            "n=70 TTS clips",
            [
                ("Cadence", 22.63, 16.92, 29.03, p["cadence"], True, None),
                ("Whisper", 28.60, 21.40, 36.40, p["whisper"], False, None),
                ("Parakeet", 28.77, 22.17, 35.77, p["parakeet"], False, None),
            ],
        ),
    ]

    parts: list[str] = [
        t(12, 22, "Multilingual Accuracy & Noise Robustness (Local Open Models)", size=15, weight="700", fill=p["fg"]),
        f'<rect x="650" y="7" width="178" height="22" rx="11" fill="{p["badgeBg"]}"/>',
        t(739, 22, "Lower error is better", size=12, weight="600", anchor="middle", fill=p["badgeFg"]),
        f'<rect x="12" y="38" width="12" height="12" rx="3" fill="{p["cadence"]}"/>',
        t(29, 48.5, "Cadence (Nano Q4)", size=12, weight="600", fill=p["fg"]),
        f'<rect x="172" y="38" width="12" height="12" rx="3" fill="{p["whisper"]}"/>',
        t(189, 48.5, "Whisper large-v3-turbo", size=12, fill=p["muted"]),
        f'<rect x="348" y="38" width="12" height="12" rx="3" fill="{p["parakeet"]}"/>',
        t(365, 48.5, "Parakeet v3", size=12, fill=p["muted"]),
        f'<line x1="432" y1="62" x2="432" y2="298" stroke="{p["border"]}" stroke-width="1" stroke-dasharray="3,3"/>',
        t(lx0, 60, "14-Language & Dictation (95% CI)", size=12.5, weight="600", fill=p["fg"]),
        t(566, 60, "Synthetic Dictation by Noise", size=12.5, weight="600", fill=p["fg"]),
    ]

    for tick in (0, 10, 20, 30, 40):
        x = sx_l(tick)
        parts.append(f'<line x1="{x:.1f}" y1="68" x2="{x:.1f}" y2="275" stroke="{p["grid"]}" stroke-width="1"/>')
        parts.append(t(x, 292, f"{tick}%", size=12, anchor="middle", fill=p["muted"]))

    for gi, (label, sub, bars) in enumerate(left_groups):
        gy = 76 + gi * 68
        parts.append(t(148, gy + 17, label, size=12.5, weight="600", anchor="end", fill=p["fg"]))
        parts.append(t(148, gy + 33, sub, size=12, anchor="end", fill=p["muted"]))
        for bi, (_name, val, lo, hi, col, bold, note) in enumerate(bars):
            by = gy + bi * 17
            if note is not None:
                parts.append(t(lx0 + 4, by + 11, note, size=12, style="italic", fill=p["muted"]))
            else:
                bw = (val / 40.0) * lw
                op = "1" if bold else "0.82"
                parts.append(f'<rect x="{lx0}" y="{by}" width="{bw:.1f}" height="12" rx="3" fill="{col}" opacity="{op}"/>')
                xlo, xhi, ym = sx_l(lo), sx_l(hi), by + 6
                parts.append(f'<line x1="{xlo:.1f}" y1="{ym}" x2="{xhi:.1f}" y2="{ym}" stroke="{p["fg"]}" stroke-width="1.3" opacity="0.7"/>')
                parts.append(f'<line x1="{xlo:.1f}" y1="{ym - 3}" x2="{xlo:.1f}" y2="{ym + 3}" stroke="{p["fg"]}" stroke-width="1.3" opacity="0.7"/>')
                parts.append(f'<line x1="{xhi:.1f}" y1="{ym - 3}" x2="{xhi:.1f}" y2="{ym + 3}" stroke="{p["fg"]}" stroke-width="1.3" opacity="0.7"/>')
                parts.append(t(xhi + 6, by + 10.5, f"{val:.1f}%", size=12, weight="700" if bold else "500", fill=p["cadence"] if bold else p["fg"]))

    rx0, rw = 566, 212
    sx_r = lambda v: rx0 + (v / 65.0) * rw
    right_groups = [
        ("Clean", "n=22 (no noise)", [(17.93, p["cadence"], True), (16.30, p["whisper"], False), (15.76, p["parakeet"], False)]),
        ("Babble 15 dB", "n=24 (cafe crowd)", [(21.08, p["cadence"], True), (19.12, p["whisper"], False), (26.47, p["parakeet"], False)]),
        ("Pink 10 dB", "n=24 (heavy noise)", [(29.12, p["cadence"], True), (57.69, p["whisper"], False), (44.51, p["parakeet"], False)]),
    ]

    for tick in (0, 20, 40, 60):
        x = sx_r(tick)
        parts.append(f'<line x1="{x:.1f}" y1="68" x2="{x:.1f}" y2="275" stroke="{p["grid"]}" stroke-width="1"/>')
        parts.append(t(x, 292, f"{tick}%", size=12, anchor="middle", fill=p["muted"]))

    for gi, (label, sub, bars) in enumerate(right_groups):
        gy = 76 + gi * 68
        parts.append(t(556, gy + 17, label, size=12.5, weight="600", anchor="end", fill=p["fg"]))
        parts.append(t(556, gy + 33, sub, size=12, anchor="end", fill=p["muted"]))
        for bi, (val, col, bold) in enumerate(bars):
            by = gy + bi * 17
            bw = (val / 65.0) * rw
            op = "1" if bold else "0.82"
            parts.append(f'<rect x="{rx0}" y="{by}" width="{bw:.1f}" height="12" rx="3" fill="{col}" opacity="{op}"/>')
            parts.append(t(rx0 + bw + 6, by + 10.5, f"{val:.1f}%", size=12, weight="700" if bold else "500", fill=p["cadence"] if bold else p["fg"]))

    return svg_wrap(W, H, "Multilingual FLEURS and noise robustness chart", "\n".join(parts))


def render_speed_footprint(p: dict[str, str], public_data: dict) -> str:
    """Render Speed (latency + RTFx throughput) and Model Download / RAM Footprint."""
    W, H = 840, 315
    lx0, lw = 186, 178
    sx_l = lambda v: lx0 + (v / 450.0) * lw

    rtfx_vals = [d["rtfx"] for d in public_data["datasets"].values() if isinstance(d, dict) and "rtfx" in d]
    rtfx_lo, rtfx_hi = round(min(rtfx_vals)), round(max(rtfx_vals))

    parts: list[str] = [
        t(12, 22, "Speed & Footprint (M4 MacBook Air)", size=15, weight="700", fill=p["fg"]),
        f'<rect x="650" y="7" width="178" height="22" rx="11" fill="{p["badgeBg"]}"/>',
        t(739, 22, "Smaller & faster is better", size=12, weight="600", anchor="middle", fill=p["badgeFg"]),
        f'<line x1="440" y1="45" x2="440" y2="260" stroke="{p["border"]}" stroke-width="1" stroke-dasharray="3,3"/>',
        t(lx0, 54, "Median Latency (ms)", size=12.5, weight="600", fill=p["fg"]),
        t(562, 54, "Download (light) vs RAM (solid)", size=12.5, weight="600", fill=p["fg"]),
    ]

    for tick in (0, 150, 300, 450):
        x = sx_l(tick)
        parts.append(f'<line x1="{x:.1f}" y1="68" x2="{x:.1f}" y2="232" stroke="{p["grid"]}" stroke-width="1"/>')
        parts.append(t(x, 249, f"{tick} ms", size=12, anchor="middle", fill=p["muted"]))

    lat_rows = [
        ("Wait after release", "6 s+ segmented", (25, 50), p["cadence"], "25–50 ms"),
        ("Apple SpeechAnalyzer", "macOS 26 default", 110, p["apple"], "110 ms"),
        ("Nano MLX GPU", "Apple Silicon", 114, p["cadence"], f"114 ms ({rtfx_lo}–{rtfx_hi}×)"),
        ("Nano GGUF CPU", "M4 CPU (Win/Linux)", 352, p["whisper"], "352 ms"),
    ]

    for i, (label, sub, val, col, text_lbl) in enumerate(lat_rows):
        y = 76 + i * 39
        parts.append(t(176, y + 13, label, size=12.5, weight="600", anchor="end", fill=p["fg"]))
        parts.append(t(176, y + 27, sub, size=12, anchor="end", fill=p["muted"]))
        if isinstance(val, tuple):
            x1, x2 = sx_l(val[0]), sx_l(val[1])
            parts.append(f'<rect x="{lx0}" y="{y + 6}" width="{x2 - lx0:.1f}" height="16" rx="4" fill="{col}" opacity="0.28"/>')
            parts.append(f'<rect x="{x1:.1f}" y="{y + 6}" width="{x2 - x1:.1f}" height="16" rx="4" fill="{col}"/>')
            parts.append(t(x2 + 7, y + 18, text_lbl, size=12, weight="700", fill=p["cadence"]))
        else:
            bw = (val / 450.0) * lw
            parts.append(f'<rect x="{lx0}" y="{y + 6}" width="{bw:.1f}" height="16" rx="4" fill="{col}"/>')
            parts.append(t(lx0 + bw + 7, y + 18, text_lbl, size=12, weight="600", fill=p["fg"]))

    rx0, rw = 562, 210
    sx_r = lambda v: rx0 + (v / 550.0) * rw
    for tick in (0, 200, 400):
        x = sx_r(tick)
        parts.append(f'<line x1="{x:.1f}" y1="68" x2="{x:.1f}" y2="232" stroke="{p["grid"]}" stroke-width="1"/>')
        parts.append(t(x, 249, f"{tick} MB", size=12, anchor="middle", fill=p["muted"]))

    mem_rows = [
        ("Apple Speech", "Built into macOS 26", 0, 100, p["apple"]),
        ("Nano MLX GPU", "Apple Silicon", 350, 355, p["cadence"]),
        ("Nano GGUF CPU", "Windows / Linux", 335, 380, p["whisper"]),
        ("SW Cohere / Para", "Superwhisper Pro", 494, None, p["parakeet"]),
    ]

    for i, (label, sub, dl, ram, col) in enumerate(mem_rows):
        y = 76 + i * 39
        parts.append(t(552, y + 13, label, size=12.5, weight="600", anchor="end", fill=p["fg"]))
        parts.append(t(552, y + 27, sub, size=12, anchor="end", fill=p["muted"]))
        dw = max((dl / 550.0) * rw if dl > 0 else 2.0, 2.0)
        parts.append(f'<rect x="{rx0}" y="{y + 3}" width="{dw:.1f}" height="11" rx="3" fill="{col}" opacity="0.45"/>')
        parts.append(t(rx0 + dw + 6, y + 12.5, f"{dl} MB dl", size=12, fill=p["muted"]))
        if ram is not None:
            rw_bar = (ram / 550.0) * rw
            parts.append(f'<rect x="{rx0}" y="{y + 17}" width="{rw_bar:.1f}" height="11" rx="3" fill="{col}"/>')
            parts.append(t(rx0 + rw_bar + 6, y + 26.5, f"~{ram} MB RAM", size=12, weight="600", fill=p["fg"]))
        else:
            parts.append(t(rx0, y + 26.5, "SW Cohere: 1.3 GB · Handy: 1.8 GB", size=12, style="italic", fill=p["muted"]))

    parts.append(f'<rect x="12" y="272" width="816" height="32" rx="6" fill="{p["panel"]}" stroke="{p["border"]}" stroke-width="1"/>')
    parts.append(t(24, 292, "Throughput (RTFx):", size=12, weight="600", fill=p["fg"]))
    parts.append(t(150, 292, f"Cadence MLX {rtfx_lo}–{rtfx_hi}×", size=12, weight="700", fill=p["cadence"]))
    parts.append(t(305, 292, "· SW Parakeet V3 118× · SW S1-Voice 26× · SW Cohere 24× · Wispr Raw 5.1×", size=12, fill=p["muted"]))
    return svg_wrap(W, H, "Latency, throughput, and memory footprint chart", "\n".join(parts))


def render_fleurs_langs(p: dict[str, str], _public_data: dict) -> str:
    """Render 14-language FLEURS Cleveland dot plot."""
    W, H = 840, 435
    x0, w, max_v = 135, 600, 16.0
    sx = lambda v: x0 + (min(v, max_v) / max_v) * w

    langs = [
        ("ko*", "Korean", 2.81, 3.72, None),
        ("de", "German", 4.19, 4.19, 5.12),
        ("es", "Spanish", 4.37, 4.13, 4.53),
        ("it", "Italian", 5.06, 6.07, 5.14),
        ("ja*", "Japanese", 5.63, 4.74, None),
        ("en", "English", 5.69, 6.26, 6.17),
        ("fr", "French", 6.63, 7.91, 6.48),
        ("zh*", "Chinese", 6.65, 6.29, None),
        ("nl", "Dutch", 6.68, 7.84, 8.82),
        ("vi", "Vietnamese", 7.08, 12.06, None),
        ("ar", "Arabic", 7.54, 13.16, None),
        ("pt", "Portuguese", 8.40, 8.07, 8.32),
        ("el", "Greek", 9.17, 14.04, 37.09),
        ("pl", "Polish", 9.82, 8.89, 9.93),
    ]

    parts: list[str] = [
        t(12, 22, "14-Language FLEURS Error Rate (50 clips/language)", size=15, weight="700", fill=p["fg"]),
        t(828, 22, "*CER for ko, ja, zh; WER otherwise", size=12, anchor="end", fill=p["muted"]),
        f'<circle cx="18" cy="44" r="5.5" fill="{p["cadence"]}"/>',
        t(29, 48, "Cadence (all 14)", size=12, weight="600", fill=p["fg"]),
        f'<rect x="150" y="39.5" width="9" height="9" rx="1.5" fill="{p["whisper"]}"/>',
        t(165, 48, "Whisper large-v3-turbo (all 14)", size=12, fill=p["muted"]),
        f'<circle cx="385" cy="44" r="5" fill="{p["cardBg"]}" stroke="{p["parakeet"]}" stroke-width="2.2"/>',
        t(396, 48, "Parakeet v3 (9 European langs only)", size=12, fill=p["muted"]),
    ]

    for tick in (0, 4, 8, 12, 16):
        x = sx(tick)
        parts.append(f'<line x1="{x:.1f}" y1="64" x2="{x:.1f}" y2="395" stroke="{p["grid"]}" stroke-width="1"/>')
        parts.append(t(x, 413, f"{tick}%", size=12, anchor="middle", fill=p["muted"]))

    for i, (code, name, cad, wh, pa) in enumerate(langs):
        y = 76 + i * 23
        parts.append(f'<line x1="{x0}" y1="{y}" x2="{x0 + w}" y2="{y}" stroke="{p["grid"]}" stroke-width="0.8"/>')
        parts.append(
            f'<text x="124" y="{y + 4}" font-size="12" font-weight="600" text-anchor="end" fill="{p["fg"]}">'
            f'{escape(name)} <tspan fill="{p["muted"]}" font-weight="400">({escape(code)})</tspan></text>'
        )
        vals = [min(v, max_v) for v in (cad, wh, pa) if v is not None]
        parts.append(
            f'<line x1="{sx(min(vals)):.1f}" y1="{y}" x2="{sx(max(vals)):.1f}" y2="{y}" '
            f'stroke="{p["border"]}" stroke-width="2.2"/>'
        )
        if pa is not None:
            if pa > max_v:
                parts.append(t(x0 + w + 8, y + 4, f"→ Parakeet {pa:.1f}%", size=12, weight="600", fill=p["parakeet"]))
            else:
                parts.append(
                    f'<circle cx="{sx(pa):.1f}" cy="{y}" r="5" fill="{p["cardBg"]}" '
                    f'stroke="{p["parakeet"]}" stroke-width="2.2"/>'
                )
        parts.append(f'<rect x="{sx(wh) - 4.5:.1f}" y="{y - 4.5}" width="9" height="9" rx="1.5" fill="{p["whisper"]}"/>')
        cx = sx(cad)
        parts.append(f'<circle cx="{cx:.1f}" cy="{y}" r="5.5" fill="{p["cadence"]}"/>')
        parts.append(t(cx - 10, y + 4, f"{cad:.1f}%", size=12, weight="700", anchor="end", fill=p["cadence"]))

    return svg_wrap(W, H, "14-language FLEURS error rate breakdown", "\n".join(parts))


def render_subsystems(p: dict[str, str], _public_data: dict) -> str:
    """Render 6-card Pipeline Subsystems & Bundle Scorecard."""
    W, H = 840, 195
    cards = [
        ('Wake Word ("hey cadence")', "15.0% miss · 1.74 FA/h", "Gate 0.85, patience 2 · 0 FA on En (1.15 h FLEURS)", 8, 36),
        ("Voice Commands", "95.0% accuracy", "6/10 command recall · 0/70 false positives", 286, 36),
        ("Turn Endpointing", "80/80 ends · 338 ms", "p95 566 ms · 88.6% cutoff on mid-sentence pause", 564, 36),
        ("Apple SpeechAnalyzer", "7.7% En · 110 ms", "macOS 26 default (9 langs) · 42% synth dictation", 8, 116),
        ("Bundle & Binary Sizes", "37 MB app · 241 MB .app", "13 MB ONNX pipeline · 174 MB mlx.metallib", 286, 116),
        ("GGUF CPU Parity (M4)", "5.34% vs 5.42% MLX", "40 FLEURS clips · 72.5% exact transcript match", 564, 116),
    ]

    parts = [t(10, 22, "Pipeline Subsystems & Bundle Scorecard", size=14, weight="700", fill=p["fg"])]
    for title, big, sub, x, y in cards:
        parts.append(f'<rect x="{x}" y="{y}" width="268" height="68" rx="8" fill="{p["panel"]}" stroke="{p["border"]}" stroke-width="1"/>')
        parts.append(t(x + 12, y + 20, title, size=12, weight="600", fill=p["muted"]))
        parts.append(t(x + 12, y + 40, big, size=13.5, weight="700", fill=p["fg"]))
        parts.append(t(x + 12, y + 57, sub, size=12, fill=p["muted"]))

    return svg_wrap(W, H, "Pipeline subsystems and bundle scorecard", "\n".join(parts))


CHARTS = {
    "public-bench": render_public_bench,
    "accuracy-noise": render_accuracy_noise,
    "speed-footprint": render_speed_footprint,
    "fleurs-langs": render_fleurs_langs,
    "subsystems": render_subsystems,
}


def generate() -> list[Path]:
    """Generate all 10 light/dark SVGs into docs/assets/charts/."""
    public_data = json.loads(RESULTS_JSON.read_text())
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    written: list[Path] = []
    for name, fn in CHARTS.items():
        for theme, palette in PALETTES.items():
            out = OUT_DIR / f"{name}-{theme}.svg"
            out.write_text(fn(palette, public_data), encoding="utf-8")
            written.append(out)
    return written


def check() -> None:
    """Validate every generated SVG for strict XML, dimensions, font-size >= 12, and safety."""
    expected = [OUT_DIR / f"{name}-{theme}.svg" for name in CHARTS for theme in PALETTES]
    for path in expected:
        if not path.exists():
            raise FileNotFoundError(f"Missing SVG: {path}")
        raw = path.read_text(encoding="utf-8")
        root = ET.fromstring(raw)
        if not root.tag.endswith("svg"):
            raise ValueError(f"{path}: unexpected root tag {root.tag}")
        for attr in ("width", "height", "viewBox"):
            if not root.attrib.get(attr):
                raise ValueError(f"{path}: missing {attr}")
        for el in root.iter():
            tag = el.tag.split("}")[-1]
            if tag in ("script", "foreignObject"):
                raise ValueError(f"{path}: forbidden tag <{tag}>")
            if tag == "text":
                fs = float(el.attrib.get("font-size", "0"))
                if fs < 12:
                    raise ValueError(f"{path}: <text> font-size {fs} < 12")
    print(f"OK: verified {len(expected)} SVGs in {OUT_DIR.relative_to(ROOT)}")


def main() -> None:
    ap = argparse.ArgumentParser(description="Generate or validate Cadence README SVG charts.")
    ap.add_argument("--check", action="store_true", help="Validate generated SVGs without regenerating")
    args = ap.parse_args()
    if args.check:
        check()
    else:
        written = generate()
        check()
        print(f"Generated {len(written)} SVG files.")


if __name__ == "__main__":
    main()
