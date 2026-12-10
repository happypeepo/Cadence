"""Dictation-style clips for step 2: synthetic (mlx-audio TTS) and real recordings, reported separately.

uv run python -m bench.dictation synth            # build data/dictation/synth (Pocket TTS, ~80 clips)
uv run python -m bench.dictation record [--speaker NAME]   # record the same prompts into data/dictation/real

Each prompt has a spoken form (what the speaker says, also what the TTS reads) and a written form (what a
dictation app should insert). Scoring uses the written form by default; both are kept. English only:
the TTS voices are English, and the commands in step 3 are English.

Clips load like FLEURS clips (dicts with id, audio float32 16 kHz, ref) plus spoken, eos_s (end of speech in
the clip, for end-to-end latency), voice, speed and noise.
"""

import argparse
import json
from pathlib import Path

import numpy as np

from bench.common import ROOT, SR, load_fleurs

DATA = ROOT / "data" / "dictation"

# (spoken, written). 3-10 s each: punctuation words, names, numbers, emails, code identifiers, commands.
PROMPTS = [
    ("hi Priya comma thanks for the notes period", "Hi Priya, thanks for the notes."),
    ("can we move the standup to nine thirty tomorrow question mark", "Can we move the standup to 9:30 tomorrow?"),
    ("email jane dot doe at example dot com about the invoice", "Email jane.doe@example.com about the invoice."),
    ("the meeting is on March third at four thirty p m", "The meeting is on March 3rd at 4:30 PM."),
    ("rename the function parse config to load settings", "Rename the function parse_config to load_settings."),
    ("set the timeout to two hundred fifty milliseconds period", "Set the timeout to 250 milliseconds."),
    ("new paragraph", "\n\n"),
    ("delete that", ""),
    ("send twenty five dollars to Mateo for the tickets", "Send $25 to Mateo for the tickets."),
    ("my phone number is five five five comma one two three comma four five six seven", "My phone number is 555, 123, 4567."),
    ("the build failed on line forty two of main dot rs", "The build failed on line 42 of main.rs."),
    ("call get user by id with the session token", "Call getUserById with the session token."),
    ("please review pull request one thousand two hundred and four before Friday", "Please review pull request 1204 before Friday."),
    ("Siobhan and Nguyen will join the call from Dublin", "Siobhan and Nguyen will join the call from Dublin."),
    ("open quote ship it close quote is not a plan", "\"Ship it\" is not a plan."),
    ("the API returns a four oh four when the user ID is missing", "The API returns a 404 when the user ID is missing."),
    ("add a new line and then type best regards", "Add a new line and then type best regards."),
    ("we grew revenue by twelve point five percent last quarter", "We grew revenue by 12.5% last quarter."),
    ("install numpy with pip and pin version two point one", "Install numpy with pip and pin version 2.1."),
    ("Kowalski said the deadline is the fifteenth exclamation mark", "Kowalski said the deadline is the 15th!"),
    ("let's sync with Aiko and Oluwaseun after lunch", "Let's sync with Aiko and Oluwaseun after lunch."),
    ("the variable is called max retries in snake case", "The variable is called max_retries in snake case."),
    ("book a table for six at seven fifteen on Saturday", "Book a table for 6 at 7:15 on Saturday."),
    ("cd into the src folder and run cargo test", "cd into the src folder and run cargo test."),
    ("undo", ""),
    ("the server at one nine two dot one six eight dot one dot ten is down", "The server at 192.168.1.10 is down."),
    ("forward this to support at cadence dot dev with the logs attached", "Forward this to support@cadence.dev with the logs attached."),
    ("my flight is UA eight thirty seven leaving at six a m", "My flight is UA837 leaving at 6 AM."),
    ("use git rebase dash i to squash the last three commits", "Use git rebase -i to squash the last three commits."),
    ("Dr Okonkwo prescribed it twice a day for ten days", "Dr. Okonkwo prescribed it twice a day for 10 days."),
    ("the latency dropped from two hundred to one hundred fourteen milliseconds", "The latency dropped from 200 to 114 milliseconds."),
    ("set the color to hash ff five seven three three", "Set the color to #ff5733."),
    ("capitalize that", ""),
    ("quick reminder colon the offsite starts at eight sharp", "Quick reminder: the offsite starts at 8 sharp."),
    ("ask Zhang Wei whether the Q three report is final", "Ask Zhang Wei whether the Q3 report is final."),
    ("the docs live at docs dot cadence dot dev slash setup", "The docs live at docs.cadence.dev/setup."),
    ("stop listening", ""),
    ("ping me on Slack if the deploy breaks again", "Ping me on Slack if the deploy breaks again."),
    ("the order total was one hundred nineteen dollars and ninety nine cents", "The order total was $119.99."),
    ("import torch from the requirements file and remove tensorflow", "Import torch from the requirements file and remove tensorflow."),
]
# Commands whose written form is an action, not text: scored on the spoken form only.
COMMANDS = {i for i, (_, w) in enumerate(PROMPTS) if not w.strip()}

VOICES = ["alba", "marius", "javert", "jean", "fantine", "cosette", "eponine", "azelma"]
SPEEDS = [1.0, 0.9, 1.15]
NOISES = [None, ("babble", 15.0), ("pink", 10.0)]
RENDERS = 2  # renders per prompt, each with a different voice/speed/noise


def end_of_speech(audio, sr=SR, frame_s=0.01, below_peak_db=35.0):
    """Seconds to the end of the last 10 ms frame within `below_peak_db` of the loudest frame."""
    f = int(sr * frame_s)
    rms = np.sqrt(np.mean(audio[: len(audio) // f * f].reshape(-1, f) ** 2, axis=1) + 1e-12)
    loud = np.nonzero(20 * np.log10(rms / rms.max()) > -below_peak_db)[0]
    return float((loud[-1] + 1) * frame_s) if len(loud) else len(audio) / sr


def _pink(n, rng):
    # Voss-McCartney is overkill; 1/f shaping in the frequency domain is enough for a noise bed.
    spec = np.fft.rfft(rng.standard_normal(n))
    spec /= np.sqrt(np.maximum(np.arange(len(spec)), 1))
    x = np.fft.irfft(spec, n)
    return x.astype(np.float32)


def _babble(n, rng):
    # Three FLEURS speakers in other languages, summed: unintelligible to an English listener.
    out = np.zeros(n, np.float32)
    for lang in ("de", "fr", "es"):
        c = load_fleurs(lang, 20)[rng.integers(20)]["audio"]
        c = np.resize(c, n)
        out += c / (np.std(c) + 1e-9)
    return out


def _mix(speech, kind, snr_db, rng):
    noise = _pink(len(speech), rng) if kind == "pink" else _babble(len(speech), rng)
    p_s = np.mean(speech[np.abs(speech) > 1e-4] ** 2)
    noise *= np.sqrt(p_s / (np.mean(noise ** 2) * 10 ** (snr_db / 10)))
    y = speech + noise
    return (y / max(1.0, np.abs(y).max() / 0.99)).astype(np.float32)


def build_synth():
    import librosa
    import soundfile as sf
    from mlx_audio.tts.utils import load

    out = DATA / "synth"
    out.mkdir(parents=True, exist_ok=True)
    model = load("mlx-community/pocket-tts")
    rng = np.random.default_rng(0)
    meta = []
    for i, (spoken, written) in enumerate(PROMPTS):
        for r in range(RENDERS):
            k = i * RENDERS + r
            voice, speed, noise = VOICES[k % len(VOICES)], SPEEDS[k % len(SPEEDS)], NOISES[(k // 2) % len(NOISES)]
            res = next(model.generate(text=spoken, voice=voice))
            audio = librosa.resample(np.array(res.audio, dtype=np.float32), orig_sr=res.sample_rate, target_sr=SR)
            if speed != 1.0:
                audio = librosa.effects.time_stretch(audio, rate=speed)
            eos = end_of_speech(audio)  # from the clean speech, before noise
            audio = np.concatenate([np.zeros(int(0.3 * SR), np.float32), audio[: int((eos + 0.3) * SR)]])
            eos += 0.3
            if noise:
                audio = _mix(audio, *noise, rng)
            name = f"p{i:02d}_r{r}"
            sf.write(out / f"{name}.wav", audio, SR, subtype="FLOAT")
            meta.append({"id": name, "prompt": i, "spoken": spoken, "ref": written, "command": i in COMMANDS,
                         "voice": voice, "speed": speed, "noise": f"{noise[0]} {noise[1]:g} dB" if noise else "clean",
                         "eos_s": round(eos, 3), "dur_s": round(len(audio) / SR, 3)})
            print(json.dumps(meta[-1]), flush=True)
    (out / "clips.jsonl").write_text("".join(json.dumps(m) + "\n" for m in meta))


def record(speaker):
    """Prompts one line at a time and records from the default input at 16 kHz. Enter starts, Enter stops."""
    import sounddevice as sd
    import soundfile as sf

    out = DATA / "real" / speaker
    out.mkdir(parents=True, exist_ok=True)
    meta = []
    for i, (spoken, written) in enumerate(PROMPTS):
        input(f"\n[{i + 1}/{len(PROMPTS)}] Say: {spoken}\n  Enter to start...")
        chunks = []
        with sd.InputStream(samplerate=SR, channels=1, dtype="float32", callback=lambda d, *_: chunks.append(d.copy())):
            input("  recording; Enter to stop")
        audio = np.concatenate(chunks)[:, 0]
        name = f"p{i:02d}"
        sf.write(out / f"{name}.wav", audio, SR, subtype="FLOAT")
        meta.append({"id": f"{speaker}_{name}", "prompt": i, "spoken": spoken, "ref": written, "command": i in COMMANDS,
                     "voice": speaker, "speed": 1.0, "noise": "room", "eos_s": round(end_of_speech(audio), 3),
                     "dur_s": round(len(audio) / SR, 3)})
    (out / "clips.jsonl").write_text("".join(json.dumps(m) + "\n" for m in meta))


def load_dictation(kind="synth", commands=False):
    """Clips of one kind ('synth' or 'real'); real merges every speaker. Commands excluded unless asked."""
    import soundfile as sf

    clips = []
    for meta_path in sorted((DATA / kind).rglob("clips.jsonl")):
        for line in meta_path.read_text().splitlines():
            m = json.loads(line)
            if m["command"] and not commands:
                continue
            m["audio"], _ = sf.read(meta_path.parent / f"{m['id'].rsplit('_', 1)[-1] if kind == 'real' else m['id']}.wav",
                                    dtype="float32")
            clips.append(m)
    return clips


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("cmd", choices=["synth", "record"])
    ap.add_argument("--speaker", default="speaker1")
    a = ap.parse_args()
    build_synth() if a.cmd == "synth" else record(a.speaker)
