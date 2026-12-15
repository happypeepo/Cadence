"""Refresh the Vercel build's standalone inputs from the checkout."""

import csv
import json
import math
import re
import struct
import wave
from pathlib import Path
from urllib.request import urlopen


def read(path):
    return Path("..", path).read_text()


def save(path, data):
    Path(path).write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n")


# Recreate the cell fills and the two offsets from desktop/src/view.rs.
glyphs = re.findall(
    r'"([#.]{4})"',
    read("desktop/src/view.rs").split("const LETTERS:")[1].split("];\n")[0],
)
assert len(glyphs) == 35
cells = {
    (5 * (i // 5) + j, i % 5)
    for i, row in enumerate(glyphs)
    for j, c in enumerate(row)
    if c == "#"
}
edges = blocks = ""
for x, y in sorted(cells):
    a, b = x * 13, y * 13
    for dx, dy in [(-1, 0), (1, 0), (0, -1), (0, 1)]:
        if (x + dx, y + dy) not in cells:
            edges += f"M{a + 13 * max(0, dx)} {b + 13 * max(0, dy)}" + (
                "v13" if dx else "h13"
            )
    w = 13 if (x + 1, y) in cells else 11.5
    blocks += f"M{a} {b}h{w}v11H{a}Z"
save("lib/wordmark.json", {"edges": edges, "blocks": blocks})

samples = []
for name, label, text in [
    (
        "note",
        "Team update",
        "Let's move the design review to Friday and send the updated notes to the team.",
    ),
    (
        "code",
        "Code review",
        "Open a pull request for the new keyboard shortcuts and update the readme.",
    ),
    (
        "wake",
        "Wake phrase",
        "Hey Cadence. Send the team a reminder about our meeting tomorrow.",
    ),
]:
    with wave.open("public/" + name + ".wav") as w:
        n = w.getnframes()
        pcm = struct.unpack(f"<{n}h", w.readframes(n))
        levels = [
            math.sqrt(
                sum(x * x for x in pcm[i * n // 145 : (i + 1) * n // 145]) / (n / 145)
            )
            for i in range(145)
        ]
        samples.append(
            {
                "name": name,
                "label": label,
                "text": text,
                "duration": n / w.getframerate(),
                "levels": [round(100 * (x / max(levels)) ** 0.62) for x in levels],
            }
        )
save("lib/samples.json", samples)


def tables(path):
    output = []
    for table in re.findall(r"(?:^\|.*\|\n?){3,}", read(path), re.MULTILINE):
        rows = [
            [col.strip() for col in row.strip("|").split("|")]
            for row in table.splitlines()
        ]
        output.append([dict(zip(rows[0], row)) for row in rows[2:]])
    return output


langs, parity, runtime = tables("results/step1_report.md")
_, offline, noise = tables("results/step2_report.md")
scores = tables("docs/v0.2.1.md")[0]
q3 = list(csv.reader(read("docs/q3-700.csv").splitlines()))[1:]
study = json.loads(Path("public/q3-study.json").read_text())
save(
    "lib/bench.json",
    {
        "extra": study["extra"],
        "public": json.loads(read("results/public_bench.json"))["datasets"],
        "langs": langs,
        "parity": parity,
        "runtime": runtime,
        "offline": offline,
        "noise": noise,
        "scores": scores,
        "q3": q3,
    },
)

releases = json.load(
    urlopen("https://api.github.com/repos/happypeepo/Cadence/releases")
)
save(
    "lib/releases.json",
    [
        {
            "tag_name": r["tag_name"],
            "prerelease": r["prerelease"],
            "body": r["body"].split("\n\n")[0],
            "assets": [{"name": a["name"], "size": a["size"]} for a in r["assets"]],
        }
        for r in releases
    ],
)

project = json.load(urlopen("https://api.github.com/repos/happypeepo/Cadence"))
save(
    "lib/stats.json",
    {"stars": project["stargazers_count"], "forks": project["forks_count"]},
)
