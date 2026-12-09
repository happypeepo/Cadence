"""Step 2 offline accuracy: Cadence (nano-q4, Rust host) against the baselines' models on the same files.

uv run python -m bench.offline [--n 50] [--sets fleurs,synth,real] [--engines cadence,parakeet,whisper]

Baselines are the models Handy ships, run through mlx-audio (Handy itself runs Parakeet v3 as int8 ONNX and
Whisper through whisper.cpp; VoiceInk offers both too): numbers are the model's, not the app's.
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
        self.m.start("nano-q4")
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
        # Language given, as Cadence gets it; Handy's default is auto-detect.
        text = self.model.generate(mx.array(audio), language=lang, verbose=False).text
        return text.strip(), time.perf_counter() - t


class AppleSpeech:
    """Apple SpeechAnalyzer (macOS 26) through bench/apple_speech.swift: the engine Megaphone uses, without
    Megaphone's Foundation Models cleanup. Only locales already installed on this Mac run; others are skipped."""
    name = "apple-speech"
    LOCALES = {"en": "en-US", "fr": "fr-FR", "de": "de-DE", "it": "it-IT", "es": "es-MX", "pt": "pt-BR",
               "zh": "zh-CN", "ja": "ja-JP", "ko": "ko-KR"}  # SpeechTranscriber has no el, nl, pl, vi, ar

    def __init__(self):
        import tempfile
        src, binary = Path(__file__).with_name("apple_speech.swift"), ROOT / "data" / "bin" / "apple_speech"
        if not binary.exists() or binary.stat().st_mtime < src.stat().st_mtime:
            binary.parent.mkdir(parents=True, exist_ok=True)
            subprocess.run(["swiftc", "-O", "-parse-as-library", str(src), "-o", str(binary)], check=True)
        out = subprocess.run([str(binary), "locales"], capture_output=True, text=True, check=True).stdout
        self.installed = set(out.splitlines()[0].split()[1:])
        self.proc = subprocess.Popen([str(binary)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.tmp = Path(tempfile.mkdtemp(prefix="apple_speech_"))

    def __call__(self, audio, lang):
        import soundfile as sf
        loc = self.LOCALES.get(lang)
        if loc not in self.installed:
            return None, None
        wav = self.tmp / "clip.wav"
        sf.write(wav, audio, SR, subtype="FLOAT")
        self.proc.stdin.write(f"{wav}\t{loc}\n")
        self.proc.stdin.flush()
        r = json.loads(self.proc.stdout.readline())
        if "error" in r:
            raise RuntimeError(f"apple_speech: {r['error']}")
        return r["text"], r["s"]

    def close(self):
        self.proc.stdin.close()
        self.proc.wait(10)


ENGINES = {"cadence": Cadence, "parakeet": Parakeet, "whisper": Whisper, "apple": AppleSpeech}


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
    ap.add_argument("--engines", default="cadence,parakeet,whisper,apple")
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
                import mlx.core as mx
                print(f"{k}/{len(clips)} {c['set']} {c['lang']} rss {psutil.Process().memory_info().rss >> 20} MB "
                      f"mlx active {mx.get_active_memory() >> 20} cache {mx.get_cache_memory() >> 20} MB "
                      f"{rows[-1]['engine']}: {rows[-1]['hyp'][:50]!r}", flush=True)
    finally:
        for e in engines:
            e.close()
    load["during"] = sorted(load.get("during", set()))
    load["end"] = other_load()
    runs = []
    if a.merge and (OUT / "rows.jsonl").exists():
        done = {(r["engine"], r["set"], r["lang"]) for r in rows}
        rows = [r for r in read_jsonl(OUT / "rows.jsonl") if (r["engine"], r["set"], r["lang"]) not in done] + rows
        runs = json.loads((OUT / "meta.json").read_text()).get("runs", [])
    write_jsonl(OUT / "rows.jsonl", rows)
    runs.append({"n_fleurs": a.n, "sets": a.sets, "langs": a.langs, "engines": [e.name for e in engines],
                 "other_load": load, "wall_s": round(time.time() - started), "date": time.strftime("%Y-%m-%d %H:%M")})
    (OUT / "meta.json").write_text(json.dumps({"models": {"cadence": "nano-q4 (Rust host)", "parakeet-v3": PARAKEET,
                                                          "whisper-turbo": WHISPER, "apple-speech": "SpeechAnalyzer, macOS 26"},
                                               "transcript_mode": TRANSCRIPT_MODE, "runs": runs}, indent=2))
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
