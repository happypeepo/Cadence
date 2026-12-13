"""Builds results/step2_report.md: Cadence's scorecard, with the best other open model as an offline reference.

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
CAD = "cadence"
# No baseline apps (decided 2026-12-10); the reference column is the better of two open models on each row.
APPS = {"reference": ["parakeet-v3", "whisper-turbo"]}
TITLES = {"reference": "Best other open model"}
COVERS = {"cadence": set(LANGS), "parakeet-v3": set("en fr de it es pt el nl pl".split()), "whisper-turbo": set(LANGS)}  # of Nano's 14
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


def best_vs(rows, engines, set_, langs):
    """Cadence against the best of `engines` that ran every language in `langs` on `set_`.
    Returns (engine, (cad point, cad CI, base point, base CI, verdict), n clips) or None."""
    sub = [r for r in rows if r["set"] == set_]
    cands = []
    for b in engines:
        if not langs or not set(langs) <= {r["lang"] for r in sub if r["engine"] == b}:
            continue
        ga, gb = paired(sub, CAD, b, langs)
        cands.append((b, compare(ga, gb), sum(len(e) for e, _ in ga)))
    return min(cands, key=lambda c: c[1][2]) if cands else None


def offline_rows(rows):
    out = []
    # Language coverage of Nano's 14: more is better, an exact count.
    cov = {a: max(len(COVERS[e]) for e in es) for a, es in APPS.items()}
    out.append(("Languages of Nano's 14 the model covers (higher is better)", "14", *(str(cov[a]) for a in APPS),
                *("tie" if cov[a] == 14 else "win" for a in APPS), "capability, not measured accuracy"))
    measured = lambda e: {r["lang"] for r in rows if r["engine"] == e and r["set"] == "fleurs"}
    for label, s, langs_for in [
            ("Error rate %: FLEURS, mean over Nano's 14 languages", "fleurs", lambda e: LANGS),
            ("Error rate %: FLEURS, mean over the reference model's own languages", "fleurs", lambda e: [l for l in LANGS if l in measured(e)]),
            ("Error rate %: dictation clips, synthetic (TTS)", "synth", lambda e: ["en"]),
            ("Error rate %: dictation clips, real speakers", "real", lambda e: ["en"])]:
        cells, verdicts, notes = [], [], []
        cad = "not measured"
        for a, es in APPS.items():
            # Row 2 only matters for partial-coverage models; full-coverage ones are already in row 1.
            es2 = [e for e in es if s != "fleurs" or "own" not in label or len(measured(e)) < 14]
            best = None
            for e in es2:
                r = best_vs(rows, [e], s, langs_for(e))
                if r and (best is None or r[1][2] < best[1][2]):
                    best = r
            if best is None:
                full = "own" not in label and s == "fleurs" and not any(COVERS[e] >= set(LANGS) for e in es)
                cells.append(f"n/a ({cov[a]} of 14)" if full else "not measured" if s != "fleurs" or "own" not in label else "n/a")
                verdicts.append("n/a" if full or "own" in label else "not measured")
                continue
            b, (pa, ca, pb, cb, v), n = best
            k = len(langs_for(b)) if s == "fleurs" else 1
            cad = fmt_ci(pa, ca) if "own" not in label else "see cells"
            cells.append(f"{fmt_ci(pb, cb)} ({b}{f', {k} langs' if 'own' in label else ''})" +
                         (f"; Cadence {pa:.2f} on the same" if "own" in label else ""))
            verdicts.append(v)
            notes.append(f"{TITLES[a]} n={n}")
        out.append((label, cad, *cells, *verdicts, "; ".join(notes) + ("; 95% CI" if notes else "") if notes else
                    ("no clips yet" if s == "real" else "")))
    # Engine compute time on the same clips (no capture, no insertion): informational next to end-to-end latency.
    cells, verdicts, cad = [], [], "-"
    lat = {}
    for e in {CAD} | {x for es in APPS.values() for x in es}:
        lat[e] = {(r["lang"], r["key"]): 1000 * r["latency_s"] for r in rows if r["engine"] == e and r["set"] == "fleurs"}
    for a, es in APPS.items():
        best = None
        for e in es:
            shared = lat[CAD].keys() & lat[e].keys()
            if shared:
                mc, mb = np.median([lat[CAD][k] for k in shared]), np.median([lat[e][k] for k in shared])
                if best is None or mb < best[2]:
                    best = (e, mc, mb, len(shared))
        if best is None:
            cells.append("not measured"); verdicts.append("not measured"); continue
        e, mc, mb, n = best
        cells.append(f"{mb:.0f} ({e}); Cadence {mc:.0f} on the same {n}")
        verdicts.append(tie10(mc, mb))
    out.append(("Engine compute p50 ms, FLEURS (offline, model only)", cad, *cells, *verdicts,
                "MLX ports; tie within 10%"))

    detail = ["| lang | " + " | ".join([CAD] + sorted(lat.keys() - {CAD})) + " |", "|---|" + "---|" * len(lat)]
    engines = [CAD] + sorted(lat.keys() - {CAD})
    for lang in LANGS:
        c = []
        for e in engines:
            sub = [r for r in rows if r["engine"] == e and r["set"] == "fleurs" and r["lang"] == lang]
            if not sub:
                c.append("n/a" if lang not in COVERS[e] else "not run")
                continue
            p, smp = boot([(np.array([r["errors"] for r in sub]), np.array([r["words"] for r in sub]))])
            c.append(f"{fmt_ci(p, tuple(np.percentile(smp, [2.5, 97.5])))} (n={len(sub)})")
        detail.append(f"| {lang}{' (CER)' if lang in CER_LANGS else ''} | " + " | ".join(c) + " |")
    detail += ["", "Synthetic dictation clips by noise condition (WER %, written-form reference):", "",
               "| noise | n | " + " | ".join(engines) + " |", "|---|---|" + "---|" * len(engines)]
    for noise in sorted({r.get("noise") for r in rows if r["set"] == "synth"}):
        sub = [r for r in rows if r["set"] == "synth" and r.get("noise") == noise]
        c = []
        for e in engines:
            x = [r for r in sub if r["engine"] == e]
            c.append(f"{rate(np.array([r['errors'] for r in x]), np.array([r['words'] for r in x])):.2f}" if x else "not run")
        detail.append(f"| {noise} | {len([r for r in sub if r['engine'] == CAD])} | " + " | ".join(c) + " |")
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
    names = ["cadence", *APPS]
    # Until the desktop app exists, the Python stand-in (Rust host, AX insert) fills Cadence's cells;
    # its verdicts are tagged so they don't count as product results.
    stand_in = "cadence" not in apps and "fake" in apps
    if stand_in:
        apps["cadence"] = apps["fake"]

    def cell(app, f):
        return f(*apps[app]) if app in apps else "n/a (no app)" if app == "reference" else "not measured"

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
        if stand_in and label.startswith("Disk"):
            cells = ["n/a (stand-in)", *(cell(a, f) for a in APPS)]
            v = ["not measured"] * len(APPS)
        else:
            cells = [cell(a, f) + (" (stand-in)" if a == "cadence" and stand_in else "") for a in names]
            v = ["n/a" if b == "reference" else "not measured" if "cadence" not in apps or b not in apps else
                 e2e_verdict(label, apps["cadence"], apps[b]) + (" (stand-in)" if stand_in else "") for b in APPS]
        n = {a: len(apps[a][1]) for a in names if a in apps}
        out.append((label, *cells, *v, ", ".join(f"{TITLES.get(a, 'Cadence')} n={k}" for a, k in n.items())))
    for app, (meta, rows) in apps.items():
        if app == "fake" and stand_in:
            continue
        x = [r["eos_to_final_ms"] for r in rows if r["eos_to_final_ms"] is not None]
        who = ("Cadence stand-in (`fake`: Python, Rust host, AX insert; not the desktop app)"
               if app == "cadence" and stand_in else TITLES.get(app, app))
        notes.append(f"- {who}: {len(rows)} clips ({meta['sets']}), "
                     f"end of speech to text p50 {np.median(x):.0f} ms, p95 {np.percentile(x, 95):.0f} ms; "
                     f"release to text p50 {np.median([r['release_to_final_ms'] for r in rows if r['release_to_final_ms'] is not None]):.0f} ms; "
                     f"inserted WER {wer(meta, rows)}; timeouts {sum(r['timed_out'] for r in rows)}; "
                     f"RAM median/peak {ram(meta, rows)} MB; other load during run: {', '.join(meta['other_load'].get('during', [])) or 'none'}.")
    return out, notes


def main():
    lines = ["# Step 2 results: Cadence scorecard", ""]
    table, detail, meta = [], [], {}
    if (OFF / "rows.jsonl").exists():
        meta = json.loads((OFF / "meta.json").read_text())
        table, detail = offline_rows(scored(read_jsonl(OFF / "rows.jsonl")))
    r, notes = e2e_rows()
    table += r
    na = ("n/a (Cadence only)",) * len(APPS) + ("n/a",) * len(APPS)
    table += [("Wake word false accepts / h, miss rate", "not built yet", *na, "not counted"),
              ("Voice command accuracy", "not built yet", *na, "not counted")]
    heads = [TITLES[a] for a in APPS]
    lines += ["Lower is better unless stated. Offline rows compare Cadence (" + meta.get("models", {}).get("cadence", "engine unknown") + ") with the better of Parakeet v3 and "
              "Whisper large-v3-turbo (mlx-audio ports) on the same clips, interleaved. No other app is compared end to end.", "",
              "| Metric | Cadence | " + " | ".join(heads) + " | " + " | ".join(f"vs {h}" for h in heads) + " | Notes |",
              "|---|---|" + "---|" * (2 * len(heads)) + "---|"]
    lines += ["| " + " | ".join(r) + " |" for r in table]
    tally = []
    for i, h in enumerate(heads):
        c = {}
        for r in table:
            v = r[2 + len(heads) + i]
            if v in ("win", "loss", "tie"):
                c[v] = c.get(v, 0) + 1
        tally.append(f"vs {h}: " + (", ".join(f"{k} {v}" for k, v in sorted(c.items())) or "nothing measured"))
    lines += ["", "Measured comparisons, " + "; ".join(tally) + ". Rows not measured or n/a don't count.", ""]
    for run in meta.get("runs", []):
        ol = run["other_load"]
        lines.append(f"- Offline run {run['date']}: engines {', '.join(run['engines'])}; sets {run['sets']}; languages {run['langs']}; "
                     f"{run['wall_s']} s. Other processes seen (pgrep cargo|rustc|node|tauri|swift): start {ol['start'] or 'none'}, "
                     f"during {ol.get('during') or 'none'}, end {ol['end'] or 'none'}.")
    if detail:
        lines += ["", f"Transcript mode `{meta['transcript_mode']}`.", "", "## Offline detail: FLEURS error % by language [95% CI]", ""] + detail
    lines += ["", "## End-to-end", ""] + (notes or ["No end-to-end runs yet."])
    out = RESULTS / "step2" / "report.md"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text("\n".join(lines) + "\n")
    print("\n".join(lines))


if __name__ == "__main__":
    main()
