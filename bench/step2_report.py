"""Builds results/step2_report.md: Cadence against Handy and VoiceInk, win/loss/tie per metric.

uv run python -m bench.step2_report

Reads results/step2/offline (bench.offline) and results/step2/e2e (bench.e2e.run). Error rates are corpus rates
(errors / reference words) with 95% bootstrap intervals over clips; a comparison is a win or loss only when the
paired bootstrap interval of the difference excludes zero, otherwise a tie. Single-number metrics (RAM, disk)
tie within 10%.
"""

import json

import numpy as np

from bench.common import CER_LANGS, LANGS, RESULTS, errors, read_jsonl

OFF, E2E = RESULTS / "step2" / "offline", RESULTS / "step2" / "e2e"
CAD, BASE = "cadence", ["parakeet-v3", "whisper-turbo"]
B = 2000
rng = np.random.default_rng(0)


def scored(rows):
    seen = {}
    for r in rows:
        # FLEURS repeats ids (one sentence, several speakers): key clips by id and occurrence.
        k = (r.get("engine"), r["set"], r["lang"], r["id"])
        seen[k] = seen.get(k, -1) + 1
        r["key"] = f"{r['id']}#{seen[k]}"
        if "errors" not in r:
            r["errors"], r["words"] = errors(r["ref"], r["hyp"], r["lang"])
    return rows


def rate(e, n):
    return 100 * e.sum() / n.sum()


def boot(groups):
    """groups: list of (errors, words) arrays, one per language; statistic = mean of per-group rates.
    Returns the point estimate and the bootstrap samples (resampling clips within each group)."""
    point = np.mean([rate(e, n) for e, n in groups])
    samples = np.zeros(B)
    for e, n in groups:
        idx = rng.integers(0, len(e), (B, len(e)))
        samples += 100 * e[idx].sum(1) / n[idx].sum(1)
    return point, samples / len(groups)


def paired(rows, a, b, langs):
    """Per-language aligned (errors, words) for engines a and b on the clips both ran; same resampling indices."""
    ga, gb = [], []
    for lang in langs:
        ra = {r["key"]: r for r in rows if r["engine"] == a and r["lang"] == lang}
        rb = {r["key"]: r for r in rows if r["engine"] == b and r["lang"] == lang}
        ids = sorted(ra.keys() & rb.keys())
        if ids:
            ga.append((np.array([ra[i]["errors"] for i in ids]), np.array([ra[i]["words"] for i in ids])))
            gb.append((np.array([rb[i]["errors"] for i in ids]), np.array([rb[i]["words"] for i in ids])))
    return ga, gb


def compare(ga, gb):
    """(a point, a CI, b point, b CI, verdict for a vs b), lower is better."""
    seed = rng.integers(1 << 30)
    out = []
    for g in (ga, gb):
        globals()["rng"] = np.random.default_rng(seed)  # same clip resamples for both engines: a paired bootstrap
        out.append(boot(g))
    (pa, sa), (pb, sb) = out
    d = np.percentile(sa - sb, [2.5, 97.5])
    verdict = "win" if d[1] < 0 else "loss" if d[0] > 0 else "tie"
    ci = lambda s: tuple(np.percentile(s, [2.5, 97.5]))
    return pa, ci(sa), pb, ci(sb), verdict


def fmt_ci(p, ci):
    return f"{p:.2f} [{ci[0]:.2f}, {ci[1]:.2f}]"


def tie10(a, b):
    return "tie" if abs(a - b) <= 0.1 * max(a, b) else ("win" if a < b else "loss")


def offline_rows(rows, meta):
    """Scorecard rows from the offline run: each against the better baseline model (both apps offer both)."""
    out, detail = [], []
    sets = [("FLEURS, mean over Nano's 14 languages", "fleurs", LANGS),
            ("FLEURS, the 9 languages Parakeet v3 covers", "fleurs", [l for l in LANGS if l not in {"zh", "ja", "ko", "vi", "ar"}]),
            ("Dictation clips, synthetic (TTS)", "synth", ["en"]),
            ("Dictation clips, real speakers", "real", ["en"])]
    for label, s, langs in sets:
        sub = [r for r in rows if r["set"] == s]
        if not sub:
            out.append((f"Error rate %: {label}", "not measured", "-", "-", "-", "-", "no clips yet" if s == "real" else ""))
            continue
        cands = []
        for b in BASE:
            have = {r["lang"] for r in sub if r["engine"] == b}
            if not set(langs) <= have:
                continue
            ga, gb = paired(sub, CAD, b, langs)
            cands.append((b, compare(ga, gb), sum(len(e) for e, _ in ga)))
        if not cands:
            continue
        b, (pa, ca, pb, cb, v), n = min(cands, key=lambda c: c[1][2])
        others = "; ".join(f"{bb}: {fmt_ci(x[2], x[3])} ({x[4]})" for bb, x, _ in cands if bb != b)
        out.append((f"Error rate %: {label}", fmt_ci(pa, ca), f"{fmt_ci(pb, cb)} ({b})", f"same ({b})", v, v,
                    f"n={n} clips; 95% CI; vs {others}" if others else f"n={n} clips; 95% CI"))
    # Engine compute time on the same clips (no capture, no insertion): informational next to end-to-end latency.
    lat = {}
    for e in [CAD] + BASE:
        lat[e] = {(r["lang"], r["key"]): 1000 * r["latency_s"] for r in rows if r["engine"] == e and r["set"] == "fleurs"}
    shared = set.intersection(*(set(v) for v in lat.values() if v)) if any(lat.values()) else set()
    med = {e: np.median([v[k] for k in shared]) for e, v in lat.items() if v}
    best = min((e for e in BASE if e in med), key=med.get, default=None)
    if best and CAD in med:
        v = tie10(med[CAD], med[best])
        out.append(("Engine compute p50 ms, FLEURS (offline, model only)", f"{med[CAD]:.0f}", f"{med[best]:.0f} ({best}, mlx-audio)",
                    f"same ({best})", v, v, f"n={len(shared)} clips all engines ran; MLX ports, not the apps' runtimes "
                    "(Handy: ONNX/whisper.cpp); tie within 10%"))
    # Per-language detail
    detail += ["| lang | " + " | ".join([CAD] + BASE) + " |", "|---|" + "---|" * (1 + len(BASE))]
    for lang in LANGS:
        cells = []
        for e in [CAD] + BASE:
            sub = [r for r in rows if r["engine"] == e and r["set"] == "fleurs" and r["lang"] == lang]
            if not sub:
                cells.append("n/a")
                continue
            p, s = boot([(np.array([r["errors"] for r in sub]), np.array([r["words"] for r in sub]))])
            cells.append(fmt_ci(p, tuple(np.percentile(s, [2.5, 97.5]))))
        detail.append(f"| {lang}{' (CER)' if lang in CER_LANGS else ''} | " + " | ".join(cells) + " |")
    detail += ["", "Synthetic dictation clips by noise condition (WER %, written-form reference):", "",
               "| noise | n | " + " | ".join([CAD] + BASE) + " |", "|---|---|" + "---|" * (1 + len(BASE))]
    for noise in sorted({r.get("noise") for r in rows if r["set"] == "synth"}):
        sub = [r for r in rows if r["set"] == "synth" and r.get("noise") == noise]
        cells = [f"{rate(np.array([r['errors'] for r in sub if r['engine'] == e]), np.array([r['words'] for r in sub if r['engine'] == e])):.2f}"
                 for e in [CAD] + BASE]
        detail.append(f"| {noise} | {len(sub) // 3} | " + " | ".join(cells) + " |")
    detail += ["", f"Engine compute ms on the {len(shared)} FLEURS clips all engines ran (p50 / p95): " + ", ".join(
        f"{e} {np.median([lat[e][k] for k in shared]):.0f} / {np.percentile([lat[e][k] for k in shared], 95):.0f}"
        for e in med)]
    return out, detail


def e2e_verdict(label, cad, other):
    """Latency: paired bootstrap of the p50 difference on shared clips. WER: paired bootstrap. RAM, disk: tie within 10%."""
    (mc, rc), (mo, ro) = cad, other
    if label.startswith("RAM"):
        return tie10(mc["ram_mb"]["median"], mo["ram_mb"]["median"])
    if label.startswith("Disk"):
        return tie10(sum(mc["disk_bytes"].values()), sum(mo["disk_bytes"].values()))
    a, b = ({(r["set"], r["lang"], r["key"]): r for r in rows} for rows in (rc, ro))
    ids = sorted(a.keys() & b.keys())
    if label.startswith("Inserted"):
        ga = [(np.array([a[i]["errors"] for i in ids]), np.array([a[i]["words"] for i in ids]))]
        gb = [(np.array([b[i]["errors"] for i in ids]), np.array([b[i]["words"] for i in ids]))]
        return compare(ga, gb)[4]
    ids = [i for i in ids if a[i]["eos_to_final_ms"] is not None and b[i]["eos_to_final_ms"] is not None]
    x, y = np.array([a[i]["eos_to_final_ms"] for i in ids]), np.array([b[i]["eos_to_final_ms"] for i in ids])
    idx = rng.integers(0, len(ids), (B, len(ids)))
    d = np.percentile(np.median(x[idx], 1) - np.median(y[idx], 1), [2.5, 97.5])
    return "win" if d[1] < 0 else "loss" if d[0] > 0 else "tie"


def e2e_rows():
    apps = {}
    for m in sorted(E2E.glob("*.meta.json")):
        meta = json.loads(m.read_text())
        apps[meta["app"]] = (meta, scored(read_jsonl(E2E / f"{meta['app']}.jsonl")))
    out, notes = [], []
    names = ["cadence", "handy", "voiceink"]

    def cell(app, f):
        return f(*apps[app]) if app in apps else "not measured"

    def lat(meta, rows):
        x = [r["eos_to_final_ms"] for r in rows if r["eos_to_final_ms"] is not None]
        return f"{np.median(x):.0f} / {np.percentile(x, 95):.0f}" if x else "-"

    def wer(meta, rows):
        e, n = np.array([r["errors"] for r in rows]), np.array([r["words"] for r in rows])
        p, s = boot([(e, n)])
        return fmt_ci(p, tuple(np.percentile(s, [2.5, 97.5])))

    def ram(meta, rows):
        return f"{meta['ram_mb']['median']} / {meta['ram_mb']['peak']}"

    def disk(meta, rows):
        d = meta["disk_bytes"]
        return f"{(d['bundle'] + d['models']) / 2**20:.0f}"

    for label, f in [("End of speech to inserted text, ms p50 / p95", lat), ("Inserted-text WER %", wer),
                     ("RAM MB, phys_footprint app + helpers, median / peak", ram), ("Disk MB, bundle + models", disk)]:
        cells = [cell(a, f) for a in names]
        v = ["not measured" if "cadence" not in apps or b not in apps else e2e_verdict(label, apps["cadence"], apps[b])
             for b in ("handy", "voiceink")]
        out.append((label, *cells, *v, ""))
    for app, (meta, rows) in apps.items():
        if app in names:
            continue
        x = [r["eos_to_final_ms"] for r in rows if r["eos_to_final_ms"] is not None]
        notes.append(f"- `{app}` (harness self-test target, not a product): {len(rows)} clips ({meta['sets']}), "
                     f"end of speech to text p50 {np.median(x):.0f} ms, p95 {np.percentile(x, 95):.0f} ms; "
                     f"release to text p50 {np.median([r['release_to_final_ms'] for r in rows if r['release_to_final_ms'] is not None]):.0f} ms; "
                     f"inserted WER {wer(meta, rows)}; timeouts {sum(r['timed_out'] for r in rows)}; "
                     f"RAM median/peak {ram(meta, rows)} MB; other load during run: {', '.join(meta['other_load'].get('during', [])) or 'none'}.")
    return out, notes


def main():
    lines = ["# Step 2 results: Cadence against Handy and VoiceInk", ""]
    table = []
    detail, notes, meta = [], [], {}
    if (OFF / "rows.jsonl").exists():
        meta = json.loads((OFF / "meta.json").read_text())
        rows = scored(read_jsonl(OFF / "rows.jsonl"))
        r, detail = offline_rows(rows, meta)
        table += r
    r, notes = e2e_rows()
    table += r
    table += [("Wake word false accepts / h, miss rate", "not built yet", "n/a (Cadence only)", "n/a (Cadence only)", "n/a", "n/a", "not counted"),
              ("Voice command accuracy", "not built yet", "n/a (Cadence only)", "n/a (Cadence only)", "n/a", "n/a", "not counted")]
    lines += ["Lower is better everywhere. Offline rows compare Cadence (nano-q4, Rust host) with the better of the two models "
              "both apps can run (Parakeet v3, Whisper large-v3-turbo), both run through mlx-audio on the same clips, interleaved.", "",
              "| Metric | Cadence | Handy | VoiceInk | vs Handy | vs VoiceInk | Notes |", "|---|---|---|---|---|---|---|"]
    lines += ["| " + " | ".join(r) + " |" for r in table]
    tally = []
    for col, app in ((4, "Handy"), (5, "VoiceInk")):
        c = {}
        for r in table:
            if r[col] in ("win", "loss", "tie"):
                c[r[col]] = c.get(r[col], 0) + 1
        tally.append(f"vs {app}: " + (", ".join(f"{k} {v}" for k, v in sorted(c.items())) or "nothing measured"))
    lines += ["", "Measured comparisons, " + "; ".join(tally) + ". Rows not measured don't count.", ""]
    if meta:
        ol = meta["other_load"]
        lines += [f"Offline run {meta['date']}, {meta['wall_s']} s wall, transcript mode `{meta['transcript_mode']}`. "
                  f"Other processes seen (pgrep cargo|rustc|node|tauri|swift): start {ol['start'] or 'none'}, during {ol['during'] or 'none'}, "
                  f"end {ol['end'] or 'none'}.", "", "## Offline detail: FLEURS error % by language [95% CI]", ""] + detail
    lines += ["", "## End-to-end", ""] + (notes or ["No end-to-end runs yet."])
    out = RESULTS / "step2_report.md"
    out.write_text("\n".join(lines) + "\n")
    print("\n".join(lines))


if __name__ == "__main__":
    main()
