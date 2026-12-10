"""End-to-end check of Cadence for Mac (apple/, Apple SpeechAnalyzer) through its headless test mode.

Audio is played into the BlackHole 2ch loopback; the app records from it as from a mic, streams to SpeechAnalyzer
while it plays, and on "stop" (what a hotkey release does) waits for the quiet tail and returns the final text.
Same Dictation code path as the app; no hotkey, indicator or paste.

  swift build -c release --package-path apple
  uv run python -m bench.swift_app --n 20

Two sets: FLEURS en clips (played as WAV), and dictation prompts spoken by `say -a "BlackHole 2ch"`. FLEURS clips
are also transcribed offline (whole file) for comparison. Stop is sent the moment playback ends, so
stop-to-text = quiet tail + the analyzer finishing. Writes results/swift_app/rows.jsonl and results/swift_app_report.md.
"""

import argparse
import json
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

import soundfile as sf

from bench import common
from bench.common import RESULTS, ROOT, SR, error_rate, write_jsonl
from bench.dictation import PROMPTS

BIN = ROOT / "apple" / ".build" / "release" / "Cadence"
DEVICE = "BlackHole2ch_UID"


class App:
    def __init__(self, locale):
        self.p = subprocess.Popen([str(BIN), "--test", "--locale", locale, "--mic", DEVICE, "--out", DEVICE],
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)

    def __call__(self, cmd):
        self.p.stdin.write(cmd + "\n")
        self.p.stdin.flush()
        r = json.loads(self.p.stdout.readline())
        if "error" in r:
            raise RuntimeError(f"{cmd}: {r['error']}")
        return r

    def close(self):
        self.p.stdin.close()
        self.p.wait(10)


def pct(xs, q):
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(q * len(xs)))]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--n", type=int, default=20, help="FLEURS en clips")
    ap.add_argument("--locale", default="en-US")
    a = ap.parse_args()
    if not common.CLIP_CACHE.exists():  # in a git worktree, data/ lives in the main checkout
        main_root = Path(subprocess.check_output(["git", "rev-parse", "--git-common-dir"], cwd=ROOT, text=True).strip())
        common.CLIP_CACHE = (ROOT / main_root).resolve().parent / "data" / "fleurs"
    clips = common.load_fleurs("en", a.n)
    app = App(a.locale)
    tmp = Path(tempfile.mkdtemp(prefix="swift_app_"))
    rows = []
    try:
        app("start"); app("stop")  # warm-up
        for c in clips:
            wav = tmp / f"{c['id']}.wav"
            sf.write(wav, c["audio"], SR, subtype="FLOAT")
            app("start")
            app(f"play {wav}")
            r = app("stop")
            off = app(f"file {wav}")
            rows.append({"set": "fleurs", "id": c["id"], "ref": c["ref"], "hyp": r["text"], "offline_hyp": off["text"],
                         "audio_s": len(c["audio"]) / SR, **{k: r[k] for k in ("stop_to_text_ms", "tail_ms", "volatile_updates")}})
            print(f"fleurs {c['id']}: {r['stop_to_text_ms']:.0f} ms  {r['text'][:70]}", flush=True)
        for i, (spoken, written) in enumerate(p for p in PROMPTS if p[1].strip()):
            app("start")
            t = time.perf_counter()
            subprocess.run(["say", "-a", "BlackHole 2ch", spoken], check=True)
            r = app("stop")
            rows.append({"set": "say", "id": i, "ref": written, "spoken": spoken, "hyp": r["text"],
                         "audio_s": time.perf_counter() - t,
                         **{k: r[k] for k in ("stop_to_text_ms", "tail_ms", "volatile_updates")}})
            print(f"say {i}: {r['stop_to_text_ms']:.0f} ms  {r['text'][:70]}", flush=True)
    finally:
        app.close()
    write_jsonl(RESULTS / "swift_app" / "rows.jsonl", rows)

    fl = [r for r in rows if r["set"] == "fleurs"]
    say = [r for r in rows if r["set"] == "say"]
    lat = [r["stop_to_text_ms"] for r in rows]
    tails = [r["tail_ms"] for r in rows]
    lines = [
        "# Cadence for Mac (Swift, Apple SpeechAnalyzer): end-to-end test",
        "",
        f"Measured {time.strftime('%Y-%m-%d %H:%M')} on this Mac with `uv run python -m bench.swift_app --n {a.n}`, "
        f"locale {a.locale}. Audio played into BlackHole 2ch and recorded by the app's own pipeline "
        "(no hotkey, indicator or paste). Stop is sent when playback ends.",
        "",
        "| set | clips | WER (live, as pasted) | WER (offline, whole file) |",
        "|---|---|---|---|",
        f"| FLEURS en | {len(fl)} | {100 * error_rate(fl, 'en'):.1f}% | "
        f"{100 * error_rate([{**r, 'hyp': r['offline_hyp']} for r in fl], 'en'):.1f}% |",
        f"| `say` dictation prompts (written-form refs) | {len(say)} | {100 * error_rate(say, 'en'):.1f}% | - |",
        "",
        "| stop-to-text (ms) | median | p90 | max |",
        "|---|---|---|---|",
        f"| all {len(lat)} utterances | {statistics.median(lat):.0f} | {pct(lat, 0.9):.0f} | {max(lat):.0f} |",
        f"| of which quiet tail | {statistics.median(tails):.0f} | {pct(tails, 0.9):.0f} | {max(tails):.0f} |",
        "",
        f"Live text: a median of {statistics.median(r['volatile_updates'] for r in rows):.0f} volatile updates per utterance.",
        "",
    ]
    (RESULTS / "swift_app_report.md").write_text("\n".join(lines))
    print("\n".join(lines))


if __name__ == "__main__":
    main()
