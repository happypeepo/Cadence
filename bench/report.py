"""Build results/step1_report.md from results/<variant>/."""

import json

from bench.common import CER_LANGS, LANGS, RESULTS, error_rate, errors, normalize, read_jsonl

MB = 1024 * 1024


def fmt(x, spec=".2f", scale=1.0):
    return "-" if x is None or x != x else format(x * scale, spec)


def load_variants():
    out = {}
    for meta_path in sorted(RESULTS.glob("*/meta.json")):
        meta = json.loads(meta_path.read_text())
        mem = meta_path.parent / "memory.json"
        meta["memory"] = json.loads(mem.read_text()) if mem.exists() else {}
        rows = {p.stem: read_jsonl(p) for p in meta_path.parent.glob("*.jsonl")}
        out[meta["variant"]] = (meta, rows)
    return out


def main():
    variants = load_variants()
    ref = {p.stem: read_jsonl(p) for p in (RESULTS / "reference").glob("*.jsonl")}
    names = list(variants)
    lines = ["# Step 1 results", ""]

    # Error rate by language
    lines += ["## Error rate (%) by language", "", "WER, except CER for " + ", ".join(sorted(CER_LANGS)) + ". `n` = clips per language.", ""]
    cols = names + (["reference"] if ref else [])
    lines += ["| lang | n | " + " | ".join(cols) + " |", "|---|---|" + "---|" * len(cols)]
    for lang in LANGS:
        cells, n = [], 0
        for v in names:
            rows = variants[v][1].get(lang)
            n = max(n, len(rows or []))
            cells.append(fmt(error_rate(rows, lang), scale=100) if rows else "-")
        if ref:
            cells.append(fmt(error_rate(ref[lang], lang), scale=100) if lang in ref else "-")
        if any(c != "-" for c in cells):
            lines.append(f"| {lang} | {n} | " + " | ".join(cells) + " |")
    lines.append("")

    # Parity: MLX Nano vs PyTorch reference, same clips
    if ref:
        lines += ["## MLX parity against the PyTorch reference (Nano)", "",
                  "Exact = share of clips whose normalized MLX text equals the reference's. Divergence = error rate of MLX output scored against the reference output.", ""]
        nano = [v for v in names if variants[v][0]["family"] == "cohere"]
        lines += ["| lang | " + " | ".join(f"{v} exact | {v} diverg." for v in nano) + " |", "|---|" + "---|---|" * len(nano)]
        for lang in LANGS:
            if lang not in ref:
                continue
            by_id = {r["id"]: r["hyp"] for r in ref[lang]}
            cells = []
            for v in nano:
                rows = [r for r in variants[v][1].get(lang, []) if r["id"] in by_id]
                if not rows:
                    cells += ["-", "-"]
                    continue
                exact = sum(normalize(r["hyp"], lang) == normalize(by_id[r["id"]], lang) for r in rows) / len(rows)
                e = n = 0
                for r in rows:
                    de, dn = errors(by_id[r["id"]], r["hyp"], lang)
                    e, n = e + de, n + dn
                cells += [fmt(exact, ".0%"), fmt(e / n if n else None, scale=100)]
            lines.append(f"| {lang} | " + " | ".join(cells) + " |")
        lines.append("")

    # Runtime
    lines += ["## Runtime (M4 Air, 24 GB)", "",
              "Disk = weights the runtime loads; download = Hub repo size (Phonon-2.5 downloads a compressed archive). Model RSS = resident memory added by loading the model and transcribing one clip, measured in a fresh process (`bench.memory`); on Apple Silicon it includes the model's Metal buffers. Peak Metal covers the whole run, including the longest clips. Latency is wall time per clip after one warm-up call. `~10s` = clips of 7–13 s.", "",
              "| variant | disk MB | download MB | load s | model RSS MB | peak Metal MB | p50 s | p95 s | p50 ~10s | p95 ~10s | n ~10s | RTFx |",
              "|---|---|---|---|---|---|---|---|---|---|---|---|"]
    for v in names:
        m = variants[v][0]
        lines.append(" | ".join([
            f"| {v}", fmt(m["disk_bytes"], ".0f", 1 / MB), fmt(m.get("download_bytes"), ".0f", 1 / MB), fmt(m["load_s"]),
            fmt(m["memory"].get("rss_model_bytes"), ".0f", 1 / MB), fmt(m["peak_metal_bytes"], ".0f", 1 / MB),
            fmt(m["p50_s"], ".3f"), fmt(m["p95_s"], ".3f"), fmt(m["p50_10s_s"], ".3f"), fmt(m["p95_10s_s"], ".3f"),
            str(m["n_10s"]), fmt(m["rtfx"], ".1f"),
        ]) + " |")
    lines.append("")

    out = RESULTS / "step1_report.md"
    out.write_text("\n".join(lines))
    print("\n".join(lines))


if __name__ == "__main__":
    main()
