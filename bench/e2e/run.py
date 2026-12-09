"""Step 2 end-to-end harness: real apps, real insertion, measured from outside.

uv run python -m bench.e2e.run --apps fake[,handy,voiceink,megaphone,cadence] [--sets synth,fleurs] [--n 10] [--fleurs-langs en]
uv run python -m bench.e2e.run --selftest     # checks key posting and AX reading against TextEdit only

For each clip and each app (rotating order, so apps alternate clip by clip): clear a TextEdit document and focus
it, press the app's hotkey, play the clip into BlackHole (the app's mic must be set to "BlackHole 2ch"),
release at the end of playback, and timestamp each change of the focused field's value with `axtool watch`.

Measured per clip: latency from end of speech to the final text (and to the first text), latency from release,
and inserted-text WER. Per app: phys_footprint of the app and its child processes, sampled every 250 ms, and disk
(bundle plus model files). Writes results/step2/e2e/<app>.jsonl and <app>.meta.json.
"""

import argparse
import ctypes
import json
import os
import subprocess
import threading
import time
from pathlib import Path

import numpy as np
import psutil
import sounddevice as sd

from bench.common import LANGS, RESULTS, ROOT, SR, errors, load_fleurs, write_jsonl
from bench.dictation import end_of_speech, load_dictation
from bench.offline import other_load

OUT = RESULTS / "step2" / "e2e"
AXTOOL = ROOT / "data" / "bin" / "axtool"
DEVICE = "BlackHole 2ch"
TAIL_S = 0.2       # release this long after end of speech, like a person letting go of the key
SETTLE_S = 2.0     # text unchanged this long after release = done
TIMEOUT_S = 20.0
HOME = Path.home()


def now_ns():
    return time.clock_gettime_ns(time.CLOCK_UPTIME_RAW)


def axtool():
    src = Path(__file__).with_name("axtool.swift")
    if not AXTOOL.exists() or AXTOOL.stat().st_mtime < src.stat().st_mtime:
        AXTOOL.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run(["swiftc", "-O", str(src), "-o", str(AXTOOL)], check=True)
    return str(AXTOOL)


def osa(script):
    return subprocess.run(["osascript", "-e", script], capture_output=True, text=True, check=True).stdout.strip()


# --- memory and disk -------------------------------------------------------------------------------------

class _RusageV0(ctypes.Structure):
    _fields_ = [("uuid", ctypes.c_uint8 * 16)] + [(f, ctypes.c_uint64) for f in (
        "user_time", "system_time", "pkg_idle_wkups", "interrupt_wkups", "pageins", "wired_size", "resident_size",
        "phys_footprint", "proc_start_abstime", "proc_exit_abstime")]


_libc = ctypes.CDLL("/usr/lib/libSystem.B.dylib")


def phys_footprint(pid):
    buf = _RusageV0()
    return buf.phys_footprint if _libc.proc_pid_rusage(pid, 0, ctypes.byref(buf)) == 0 else 0


def tree(pids):
    out = set()
    for pid in pids:
        try:
            p = psutil.Process(pid)
            out |= {pid} | {c.pid for c in p.children(recursive=True)}
        except psutil.NoSuchProcess:
            pass
    return out


class MemSampler(threading.Thread):
    def __init__(self, app, period=0.25):
        super().__init__(daemon=True)
        self.app, self.period, self.samples, self.stop_flag = app, period, [], threading.Event()

    def run(self):
        while not self.stop_flag.is_set():
            self.samples.append(sum(phys_footprint(p) for p in tree(self.app.pids())))
            time.sleep(self.period)


def du(paths):
    total = 0
    for p in paths:
        p = Path(p).expanduser()
        if p.is_file():
            total += p.stat().st_size
        elif p.is_dir():
            total += sum(f.stat().st_size for f in p.rglob("*") if f.is_file() and not f.is_symlink())
    return total


# --- apps ------------------------------------------------------------------------------------------------

class App:
    """One dictation app as the harness sees it. Subclasses set the hotkey and paths, or override press/release."""
    name = ""
    hotkey = ""          # axtool key spec
    toggle = False       # True: tap to start, tap to stop; False: hold to talk
    bundle = ""          # /Applications/X.app
    process = ""         # process name, for pids()
    models = []          # model files or dirs counted as disk

    def available(self):
        return Path(self.bundle).exists()

    def start(self):
        subprocess.run(["open", "-g", "-a", self.bundle], check=True)
        time.sleep(5)

    def stop(self):
        subprocess.run(["osascript", "-e", f'quit app "{Path(self.bundle).stem}"'], check=False)

    def pids(self):
        return [p.pid for p in psutil.process_iter(["name"]) if p.info["name"] == self.process]

    def disk(self):
        return {"bundle": du([self.bundle]), "models": du(self.models)}

    def press(self, lang):
        subprocess.run([axtool(), "key", "tap" if self.toggle else "down", self.hotkey], check=True)

    def release(self, lang):
        subprocess.run([axtool(), "key", "tap" if self.toggle else "up", self.hotkey], check=True)


class FakeApp(App):
    """bench/e2e/fake_app.py: a Python stand-in that tests the harness itself. Its numbers are not Cadence's."""
    name = "fake"

    def available(self):
        return True

    def start(self):
        self.proc = subprocess.Popen([str(ROOT / ".venv" / "bin" / "python"), "-m", "bench.e2e.fake_app", "--axtool", axtool(),
                                      "--device", DEVICE], cwd=ROOT, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
                                     env=os.environ)
        assert self.proc.stdout.readline().strip() == "ready"

    def stop(self):
        self.proc.stdin.close()
        self.proc.wait(30)

    def pids(self):
        return [self.proc.pid]

    def disk(self):
        return {"bundle": 0, "models": du([ROOT / "models" / "nano-q4"])}

    def press(self, lang):
        self.proc.stdin.write("press\n")
        self.proc.stdin.flush()

    def release(self, lang):
        self.proc.stdin.write(f"release {lang}\n")
        self.proc.stdin.flush()


class Handy(App):
    # Handy 0.10.3 defaults, from src-tauri/src/settings.rs: option+space, "hold or toggle" (holding = push to talk).
    name, bundle, process = "handy", "/Applications/Handy.app", "handy"
    hotkey = "alt+space"
    models = ["~/Library/Application Support/com.pais.handy/models"]


class VoiceInk(App):
    # VoiceInk's hotkey is user-set; right Option held is one of its presets (not checked: not installed).
    name, bundle, process = "voiceink", "/Applications/VoiceInk.app", "VoiceInk"
    hotkey = "rightalt"
    models = ["~/Library/Application Support/com.prakashjoshipax.VoiceInk/WhisperModels",
              "~/Library/Application Support/FluidAudio"]


class Megaphone(App):
    # Megaphone 1.4.1 default: hold Fn (README). Apple's speech assets are shared OS files, not counted as disk.
    name, bundle, process = "megaphone", "/Applications/Megaphone.app", "Megaphone"
    hotkey = "fn"
    models = []


class CadenceApp(App):
    # The Tauri app in desktop/ (step 3). Hotkey and bundle path to be confirmed once it has a release build.
    name, bundle, process = "cadence", str(ROOT / "target" / "release" / "bundle" / "macos" / "Cadence.app"), "cadence"
    hotkey = "alt+space"
    models = [str(ROOT / "models" / "nano-q4")]


APPS = {a.name: a for a in (FakeApp, Handy, VoiceInk, Megaphone, CadenceApp)}


# --- one clip ----------------------------------------------------------------------------------------------

class Watcher:
    """`axtool watch` in the background; keeps (t_ns, value) for every change of the focused field."""

    def __init__(self):
        self.proc = subprocess.Popen([axtool(), "watch"], stdout=subprocess.PIPE, text=True)
        assert self.proc.stdout.readline().split("\t")[1].strip() == "ready"
        self.events, self.lock = [], threading.Lock()
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        for line in self.proc.stdout:
            t, v = line.rstrip("\n").split("\t", 1)
            with self.lock:
                self.events.append((int(t), json.loads(v)))

    def since(self, t0):
        with self.lock:
            return [e for e in self.events if e[0] >= t0]

    def value(self):
        with self.lock:
            return self.events[-1][1] if self.events else ""

    def close(self):
        self.proc.terminate()


def textedit_pid():
    return int(osa('tell application "TextEdit" to launch\ntell application "System Events" to get unix id of process "TextEdit"'))


def frontmost():
    return int(subprocess.run([axtool(), "front"], capture_output=True, text=True, check=True).stdout)


def focus_textedit():
    osa('tell application "TextEdit"\nactivate\nif (count of documents) = 0 then make new document\n'
        'set text of front document to ""\nend tell')
    time.sleep(0.2)
    return frontmost() == int(os.environ["AX_PID"])


def play(audio, rate):
    """Plays into BlackHole and returns the uptime-clock time (ns) at which the first sample reached the device."""
    pos, t0 = [0], [None]
    done = threading.Event()

    def cb(out, frames, info, status):
        if t0[0] is None:
            t0[0] = now_ns() + int((info.outputBufferDacTime - info.currentTime) * 1e9)
        chunk = audio[pos[0]:pos[0] + frames]
        out[:len(chunk), 0] = out[:len(chunk), 1] = chunk
        out[len(chunk):] = 0
        pos[0] += frames
        if pos[0] >= len(audio):
            raise sd.CallbackStop

    with sd.OutputStream(device=DEVICE, samplerate=rate, channels=2, dtype="float32", callback=cb, finished_callback=done.set):
        done.wait(len(audio) / rate + 5)
    return t0[0]


def run_clip(app, watcher, clip, rate):
    import librosa
    if not focus_textedit():
        return None  # something else is frontmost: an app under test would type into it, so skip
    deadline = time.time() + 3
    while watcher.value() != "" and time.time() < deadline:
        time.sleep(0.01)
    eos = clip["eos_s"]
    audio = clip["audio"][: int((eos + TAIL_S) * SR)]
    audio = librosa.resample(audio, orig_sr=SR, target_sr=rate)
    app.press(clip["lang"])
    time.sleep(0.15)  # hotkey to mic open; leading silence in the clip covers the rest
    t_play = play(audio, rate)
    t_release = now_ns()
    app.release(clip["lang"])
    t_eos = t_play + int(eos * 1e9)
    focus_kept = frontmost() == int(os.environ["AX_PID"])
    while True:
        ev = watcher.since(t_release - int(5e9))
        last = ev[-1][0] if ev else t_release
        if (now_ns() - max(last, t_release)) / 1e9 > SETTLE_S or (now_ns() - t_release) / 1e9 > TIMEOUT_S:
            break
        time.sleep(0.05)
    ev = [e for e in watcher.since(t_play) if e[1] != ""]
    text = watcher.value()
    first = ev[0][0] if ev else None
    final = next((t for t, v in ev if v == text), None) if text else None
    e, n = errors(clip["ref"], text, clip["lang"])
    ms = lambda t, base: None if t is None else round((t - base) / 1e6, 1)
    return {"set": clip["set"], "lang": clip["lang"], "id": clip["id"], "ref": clip["ref"], "hyp": text, "errors": e, "words": n,
            "eos_to_final_ms": ms(final, t_eos), "eos_to_first_ms": ms(first, t_eos), "release_to_final_ms": ms(final, t_release),
            "timed_out": text == "" or final is None, "focus_kept": focus_kept and frontmost() == int(os.environ["AX_PID"])}


def clips_for(sets, n, langs):
    out = []
    if "synth" in sets:
        out += [{"set": "synth", "lang": "en", "id": c["id"], "audio": c["audio"], "ref": c["ref"], "eos_s": c["eos_s"]}
                for c in load_dictation("synth")[:n]]
    if "real" in sets:
        out += [{"set": "real", "lang": "en", "id": c["id"], "audio": c["audio"], "ref": c["ref"], "eos_s": c["eos_s"]}
                for c in load_dictation("real")[:n]]
    if "fleurs" in sets:
        out += [{"set": "fleurs", "lang": lang, "id": str(c["id"]), "audio": c["audio"], "ref": c["ref"],
                 "eos_s": end_of_speech(c["audio"])} for lang in langs for c in load_fleurs(lang, n)]
    return out


def selftest():
    """Key posting and AX reading against TextEdit, no app and no audio."""
    os.environ["AX_PID"] = str(textedit_pid())
    w = Watcher()
    try:
        assert focus_textedit(), "TextEdit is not frontmost"
        t0 = now_ns()
        subprocess.run([axtool(), "key", "tap", "a"], check=True)
        subprocess.run([axtool(), "insert", "hello world"], check=True)
        time.sleep(0.3)
        ev = w.since(t0)
        print("events:", [(round((t - t0) / 1e6, 1), v) for t, v in ev])
        assert w.value() == "ahello world", w.value()
        print("selftest ok: key tap and AX insert both reached TextEdit and were seen by the watcher")
    finally:
        w.close()
        focus_textedit()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--apps", default="fake")
    ap.add_argument("--sets", default="synth")
    ap.add_argument("--n", type=int, default=10, help="clips per set (per language for FLEURS)")
    ap.add_argument("--fleurs-langs", default="en")
    ap.add_argument("--selftest", action="store_true")
    a = ap.parse_args()
    if a.selftest:
        return selftest()
    apps = [APPS[n]() for n in a.apps.split(",")]
    missing = [x.name for x in apps if not x.available()]
    if missing:
        raise SystemExit(f"not installed: {', '.join(missing)}")
    langs = LANGS if a.fleurs_langs == "all" else a.fleurs_langs.split(",")
    clips = clips_for(a.sets.split(","), a.n, langs)
    rate = int(sd.query_devices(DEVICE, "output")["default_samplerate"])
    load = {"start": other_load()}
    rows = {x.name: [] for x in apps}
    skipped = 0
    os.environ["AX_PID"] = str(textedit_pid())  # inherited by axtool and by the fake app's inserts
    mem = {}
    watcher = Watcher()
    try:
        for x in apps:
            x.start()
            idle = sum(phys_footprint(p) for p in tree(x.pids()))
            mem[x.name] = MemSampler(x)
            mem[x.name].idle = idle
            mem[x.name].start()
        for k, clip in enumerate(clips):
            for x in apps[k % len(apps):] + apps[:k % len(apps)]:
                r = run_clip(x, watcher, clip, rate)
                if r is None or not r["focus_kept"]:
                    print(f"{x.name:8} {clip['set']}/{clip['id']}: skipped, TextEdit lost focus", flush=True)
                    skipped += 1
                    if skipped > 5:
                        raise SystemExit("TextEdit keeps losing focus; stopping so no app types into another window")
                    continue
                rows[x.name].append(r)
                print(f"{x.name:8} {clip['set']}/{clip['id']}: {r['eos_to_final_ms']} ms  {r['errors']}/{r['words']}  {r['hyp'][:60]!r}",
                      flush=True)
            if k % 10 == 0:
                load.setdefault("during", set()).update(other_load())
    finally:
        for x in apps:
            if x.name in mem:
                mem[x.name].stop_flag.set()
            x.stop()
        watcher.close()
    load["during"] = sorted(load.get("during", set()))
    OUT.mkdir(parents=True, exist_ok=True)
    for x in apps:
        s = np.array(mem[x.name].samples) / 2**20
        write_jsonl(OUT / f"{x.name}.jsonl", rows[x.name])
        (OUT / f"{x.name}.meta.json").write_text(json.dumps({
            "app": x.name, "clips": len(rows[x.name]), "sets": a.sets, "hotkey": x.hotkey, "toggle": x.toggle,
            "ram_mb": {"idle": round(mem[x.name].idle / 2**20), "median": round(float(np.median(s))) if len(s) else None,
                       "peak": round(float(s.max())) if len(s) else None},
            "disk_bytes": x.disk(), "other_load": load, "date": time.strftime("%Y-%m-%d %H:%M")}, indent=2))
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
