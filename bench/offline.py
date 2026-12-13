"""Step 2 offline accuracy: Cadence (nano-q3, Rust host) against the baselines' models on the same files.

uv run python -m bench.offline [--n 50] [--sets fleurs,synth,real] [--engines cadence,parakeet,whisper]

Reference models: Parakeet v3 and Whisper large-v3-turbo through mlx-audio, as an accuracy yardstick (no app is compared).
Every clip goes to every engine before the next clip, in rotating order, one request at a time, so all engines
see the same thermal state and any background load alike. Writes results/step2/offline/rows.jsonl and meta.json.
"""

import argparse
import os
import json
import subprocess
import time
from pathlib import Path

import psutil

os.environ.setdefault("TQDM_DISABLE", "1")  # mlx-audio whisper prints a progress bar per clip

from bench.common import LANGS, RESULTS, ROOT, SR, TRANSCRIPT_MODE, load_fleurs, read_jsonl, write_jsonl
from bench.dictation import load_dictation
from cadence.asr.base import Hints
from cadence.host.manager import EngineManager

OUT = RESULTS / "step2" / "offline"
PARAKEET = "mlx-community/parakeet-tdt-0.6b-v3"
WHISPER = "mlx-community/whisper-large-v3-turbo"
# Parakeet v3 covers 25 European languages; of Nano's 14 it lacks these.
PARAKEET_MISSING = {"zh", "ja", "ko", "vi", "ar"}


class Cadence:
    name = "cadence"

    def __init__(self):
        self.m = EngineManager(manifest=str(ROOT / "models.toml"), ready_timeout=120)
        self.m.start("nano-q3")
        self.hints = Hints(transcript_mode=TRANSCRIPT_MODE)

    def __call__(self, audio, lang):
        t = self.m.transcribe(audio, lang, self.hints)
        return t.text, t.latency_s

    def close(self):
        self.m.close()


class _MLX:
    def __init__(self, repo):
        import mlx.core as mx
        from mlx_audio.stt import load
        # Without a cap the MLX buffer cache grew until the run was killed (12 GB swap, disk full, 2026-12-10).
        mx.set_cache_limit(1 << 30)
        self.model = load(repo)

    def close(self):
        pass


class Parakeet(_MLX):
    name = "parakeet-v3"

    def __init__(self):
        super().__init__(PARAKEET)

    def __call__(self, audio, lang):
        import mlx.core as mx
        if lang in PARAKEET_MISSING:
            return None, None
        t = time.perf_counter()
        text = self.model.generate(mx.array(audio)).text
        return text.strip(), time.perf_counter() - t


class Whisper(_MLX):
    name = "whisper-turbo"

    def __init__(self):
        super().__init__(WHISPER)
        if self.model._processor is None:  # the MLX repo has weights only; the tokenizer is the original's
            from transformers import WhisperProcessor
            self.model._processor = WhisperProcessor.from_pretrained("openai/whisper-large-v3-turbo")

    def __call__(self, audio, lang):
        import mlx.core as mx
        t = time.perf_counter()
        # Language given, as Cadence gets it.
        text = self.model.generate(mx.array(audio), language=lang, verbose=False).text
        return text.strip(), time.perf_counter() - t


ENGINES = {"cadence": Cadence, "parakeet": Parakeet, "whisper": Whisper}


def other_load():
    """Build/compile processes sharing the machine (the M4 Air is fanless and shared with other sessions)."""
    out = subprocess.run(["pgrep", "-l", "cargo|rustc|node|tauri|swift"], capture_output=True, text=True).stdout
    return sorted({line.split(" ", 1)[1] for line in out.splitlines() if " " in line})


def clips_for(sets, n, langs=LANGS):
    out = []
    if "fleurs" in sets:
        out += [{"set": "fleurs", "lang": lang, "id": str(c["id"]), "audio": c["audio"], "ref": c["ref"]}
                for lang in langs for c in load_fleurs(lang, n)]
    for kind in ("synth", "real"):
        if kind in sets:
            out += [{"set": kind, "lang": "en", "id": c["id"], "audio": c["audio"], "ref": c["ref"],
                     "spoken": c["spoken"], "noise": c["noise"]} for c in load_dictation(kind)]
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--n", type=int, default=50, help="FLEURS clips per language")
    ap.add_argument("--sets", default="fleurs,synth,real")
    ap.add_argument("--engines", default="cadence,parakeet,whisper")
    ap.add_argument("--langs", default=",".join(LANGS), help="FLEURS languages")
    ap.add_argument("--merge", action="store_true",
                    help="replace only this run's (engine, set, language) rows in rows.jsonl, keep the rest")
    a = ap.parse_args()
    clips = clips_for(a.sets.split(","), a.n, a.langs.split(","))
    engines = [ENGINES[e]() for e in a.engines.split(",")]
    load = {"start": other_load()}
    started = time.time()
    rows = []
    try:
        for e in engines:  # warm-up: first calls compile kernels
            e(clips[0]["audio"], clips[0]["lang"])
        for k, c in enumerate(clips):
            order = engines[k % len(engines):] + engines[:k % len(engines)]
            for e in order:
                hyp, s = e(c["audio"], c["lang"])
                if hyp is None:
                    continue
                rows.append({k2: v for k2, v in c.items() if k2 != "audio"} | {"engine": e.name, "hyp": hyp, "latency_s": s})
            if k % 50 == 0:
                load.setdefault("during", set()).update(other_load())
                print(f"{k}/{len(clips)} {c['set']} {c['lang']} rss {psutil.Process().memory_info().rss >> 20} MB",
                      flush=True)
    finally:
        for e in engines:
            e.close()
    load["during"] = sorted(load.get("during", set()))
    load["end"] = other_load()
    runs = []
    if a.merge and (OUT / "rows.jsonl").exists():
        previous = json.loads((OUT / "meta.json").read_text())
        if previous["models"]["cadence"] != "nano-q3 (Rust host)" or previous["transcript_mode"] != TRANSCRIPT_MODE:
            raise ValueError("cannot merge different engines or transcript modes")
        done = {(r["engine"], r["set"], r["lang"]) for r in rows}
        rows = [r for r in read_jsonl(OUT / "rows.jsonl") if (r["engine"], r["set"], r["lang"]) not in done] + rows
        runs = json.loads((OUT / "meta.json").read_text()).get("runs", [])
    write_jsonl(OUT / "rows.jsonl", rows)
    runs.append({"n_fleurs": a.n, "sets": a.sets, "langs": a.langs, "engines": [e.name for e in engines],
                 "other_load": load, "wall_s": round(time.time() - started), "date": time.strftime("%Y-%m-%d %H:%M")})
    (OUT / "meta.json").write_text(json.dumps({"models": {"cadence": "nano-q3 (Rust host)", "parakeet-v3": PARAKEET,
                                                          "whisper-turbo": WHISPER},
                                               "transcript_mode": TRANSCRIPT_MODE, "runs": runs}, indent=2))
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
