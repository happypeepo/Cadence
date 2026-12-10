"""Step 3 command-parsing benchmark on the synthetic dictation set (70 dictation + 10 command clips).

uv run python -m bench.commands

Runs `nano-q4` with `Hints(transcript_mode="clean")` across all 80 clips from `load_dictation("synth", commands=True)`,
applies the same `parse_command` logic as `desktop/src/commands.rs`, prints a JSON summary, and writes
`results/step2/commands.json`.
"""

import json

from bench.common import RESULTS, ROOT
from bench.dictation import load_dictation
from cadence.asr.base import Hints
from cadence.host.manager import EngineManager

_PUNCT = '.,!?"\'“”‘’'

_LANG_ALIASES = {
    "arabic": "ar",
    "german": "de",
    "greek": "el",
    "english": "en",
    "spanish": "es",
    "french": "fr",
    "italian": "it",
    "japanese": "ja",
    "korean": "ko",
    "dutch": "nl",
    "polish": "pl",
    "portuguese": "pt",
    "vietnamese": "vi",
    "chinese": "zh",
    "mandarin": "zh",
    "mandarin chinese": "zh",
    "auto": None,
    "automatic": None,
    "detect automatically": None,
    "auto detect": None,
    "auto-detect": None,
}

_EXACT_COMMANDS = {
    "new line": "new_line",
    "newline": "new_line",
    "new paragraph": "new_paragraph",
    "delete that": "delete_that",
    "scratch that": "delete_that",
    "undo": "undo",
    "undo that": "undo",
    "select last sentence": "select_last_sentence",
    "capitalize that": "capitalize_that",
    "capitalise that": "capitalize_that",
    "stop listening": "stop_listening",
    "stop dictation": "stop_listening",
    "send": "send",
}


def _strip_outer(s: str) -> str:
    while s and (s[0].isspace() or s[0] in _PUNCT):
        s = s[1:]
    while s and (s[-1].isspace() or s[-1] in _PUNCT):
        s = s[:-1]
    return s


def _strip_wake_prefix(s: str) -> str:
    for prefix in ("hey cadence", "cadence"):
        if s.startswith(prefix):
            rest = s[len(prefix):]
            if rest and (rest[0].isspace() or rest[0] in (",", ":")):
                i = 0
                while i < len(rest) and (rest[i].isspace() or rest[i] in _PUNCT or rest[i] == ":"):
                    i += 1
                return _strip_outer(rest[i:])
    return s


def parse_command(text: str) -> str | None:
    """Mirror of `desktop/src/commands.rs::parse`."""
    collapsed = " ".join(text.split()).lower()
    phrase = _strip_wake_prefix(_strip_outer(collapsed))

    if phrase in _EXACT_COMMANDS:
        return _EXACT_COMMANDS[phrase]
    if phrase.startswith("switch to "):
        lang = phrase[len("switch to "):]
        if lang in _LANG_ALIASES:
            code = _LANG_ALIASES[lang]
            return f"switch_language:{code or 'auto'}"
    return None


def main():
    clips = load_dictation("synth", commands=True)
    hints = Hints(transcript_mode="clean")
    rows = []

    with EngineManager(manifest=str(ROOT / "models.toml"), ready_timeout=120) as m:
        m.start("nano-q4")
        for c in clips:
            t = m.transcribe(c["audio"], "en", hints)
            expected = parse_command(c["spoken"]) if c["command"] else None
            predicted = parse_command(t.text)
            rows.append({
                "id": c["id"],
                "prompt": c["prompt"],
                "command": c["command"],
                "spoken": c["spoken"],
                "ref": c["ref"],
                "hyp": t.text,
                "expected": expected,
                "predicted": predicted,
                "correct": predicted == expected,
                "voice": c["voice"],
                "speed": c["speed"],
                "noise": c["noise"],
            })

    cmd_rows = [r for r in rows if r["command"]]
    dict_rows = [r for r in rows if not r["command"]]
    tp = sum(1 for r in cmd_rows if r["predicted"] == r["expected"])
    fn = len(cmd_rows) - tp
    fp = sum(1 for r in dict_rows if r["predicted"] is not None)
    tn = len(dict_rows) - fp

    per_command = {}
    for cmd in sorted({r["expected"] for r in cmd_rows}):
        sub = [r for r in cmd_rows if r["expected"] == cmd]
        hits = sum(1 for r in sub if r["predicted"] == cmd)
        per_command[cmd] = {
            "n": len(sub),
            "tp": hits,
            "accuracy": round(hits / len(sub), 4) if sub else 0.0,
        }

    summary = {
        "engine": "nano-q4",
        "transcript_mode": "clean",
        "n_clips": len(rows),
        "n_command_clips": len(cmd_rows),
        "n_dictation_clips": len(dict_rows),
        "true_positives": tp,
        "false_negatives": fn,
        "false_positives": fp,
        "true_negatives": tn,
        "true_positive_rate": round(tp / len(cmd_rows), 4) if cmd_rows else 0.0,
        "false_positive_rate": round(fp / len(dict_rows), 4) if dict_rows else 0.0,
        "overall_accuracy": round((tp + tn) / len(rows), 4) if rows else 0.0,
        "per_command": per_command,
        "mismatches": [r for r in rows if not r["correct"]],
    }

    out = RESULTS / "step2" / "commands.json"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(summary | {"rows": rows}, indent=2))
    print(json.dumps(summary, indent=2))


if __name__ == "__main__":
    main()
