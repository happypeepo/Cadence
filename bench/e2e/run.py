"""Disposable Mac field test for a dedicated test account and BlackHole audio.

Run with --apps cadence and a provisioned installed build, then repeat with --decoy.
Set Cadence to Alt+Space Hold with BlackHole 2ch as input. Requires sounddevice and
Accessibility access for the test helper. The fake app measures only the harness.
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
import queue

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
        return {"bundle": 0, "models": du([ROOT / "models" / "nano-q3"])}

    def press(self, lang):
        self.proc.stdin.write("press\n")
        self.proc.stdin.flush()

    def release(self, lang):
        self.proc.stdin.write(f"release {lang}\n")
        self.proc.stdin.flush()


class CadenceApp(App):
    # The cpui app in desktop/ (release build: `bash desktop/scripts/release.sh`, or CADENCE_APP=/path/Cadence.app
    # for an installed one). Release builds keep downloaded models in the app data dir.
    name, process = "cadence", "cadence-desktop"
    bundle = os.environ.get("CADENCE_APP", "/Applications/Cadence.app")
    hotkey = "alt+space"
    models = [str(HOME / "Library" / "Application Support" / "dev.cadence.desktop" / "models")]

    def start(self):
        if self.pids():
            raise RuntimeError("Quit the existing desktop app before qualifying the installed bundle")
        super().start()
        pids = self.pids()
        binary = Path(self.bundle) / "Contents" / "MacOS" / self.process
        if len(pids) != 1 or not binary.samefile(psutil.Process(pids[0]).exe()):
            raise RuntimeError("Could not verify the launched desktop executable")
        from bench.evidence import sha256
        self.identity = {"bundle_sha256_executable": sha256(binary),
                         "version": subprocess.check_output([str(binary), "--version"], text=True).strip()}

    def stop(self):
        # Let the user close the GUI after the run. Never kill an unrelated process.
        pass


APPS = {a.name: a for a in (FakeApp, CadenceApp)}


# --- one clip ----------------------------------------------------------------------------------------------

class Watcher:
    """Collect changes to two new, private controls, with explicit reset and focus acknowledgments."""

    def __init__(self):
        self.proc = subprocess.Popen([axtool(), "fields"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        os.environ["AX_PID"] = str(self.proc.pid)
        self.events, self.lock, self.acks = [], threading.Lock(), queue.Queue()
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        for line in self.proc.stdout:
            t, kind, original, decoy = line.rstrip("\n").split("\t")
            with self.lock:
                if kind == "reset":
                    self.events.clear()
                elif kind == "change":
                    self.events.append((int(t), json.loads(original), json.loads(decoy)))
            if kind != "change":
                self.acks.put(kind)

    def focus(self, field):
        self.proc.stdin.write(field + "\n")
        self.proc.stdin.flush()
        if self.acks.get(timeout=5) != field:
            raise RuntimeError("Lost field synchronization")
        time.sleep(0.2)
        if frontmost() != self.proc.pid:
            raise RuntimeError("Test window lost focus")

    def since(self, t0):
        if self.proc.poll() is not None:
            raise RuntimeError("Test field observer exited")
        with self.lock:
            return [e for e in self.events if e[0] >= t0]

    def close(self):
        self.proc.stdin.close()
        self.proc.wait(timeout=5)


def frontmost():
    return int(subprocess.run([axtool(), "front"], capture_output=True, text=True, check=True).stdout)


def field_outcome(events, expect_no_write):
    if any(decoy for _, _, decoy in events):
        return "wrong_field"
    if expect_no_write:
        return "unexpected_write" if events else "no_write_observed"
    if not events or not events[-1][1]:
        return "timeout"
    if len(events) != 1:
        return "multiple_changes"
    return "single_change"


def play(audio, rate):
    """Plays into BlackHole and returns the uptime-clock time (ns) at which the first sample reached the device."""
    import sounddevice as sd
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


def run_clip(app, watcher, clip, rate, decoy):
    import librosa
    watcher.focus("reset")
    eos = clip["eos_s"]
    audio = librosa.resample(clip["audio"][:int((eos + TAIL_S) * SR)], orig_sr=SR, target_sr=rate)
    t_start = now_ns()
    app.press(clip["lang"])
    try:
        time.sleep(0.15)
        t_play = play(audio, rate)
        if decoy:
            watcher.focus("decoy")
    finally:
        t_release = now_ns()
        app.release(clip["lang"])
    t_eos = t_play + int(eos * 1e9)
    while (now_ns() - t_release) / 1e9 < TIMEOUT_S:
        events = watcher.since(t_start)
        if events and (now_ns() - events[-1][0]) / 1e9 > SETTLE_S:
            break
        time.sleep(0.05)
    events = watcher.since(t_start)
    outcome = field_outcome(events, decoy)
    text = events[-1][1] if events else ""
    first = events[0][0] if events else None
    final = events[-1][0] if text else None
    e, n = errors(clip["ref"], text, clip["lang"])
    ms = lambda t, base: None if t is None else round((t - base) / 1e6, 1)
    return {"set": clip["set"], "lang": clip["lang"], "id": clip["id"], "errors": e, "words": n,
            "outcome": outcome, "changes": len(events), "exact": bool(text) and text == clip["ref"],
            "eos_to_final_ms": ms(final, t_eos), "eos_to_first_ms": ms(first, t_eos),
            "release_to_final_ms": ms(final, t_release), "timed_out": outcome == "timeout",
            "focus_kept": frontmost() == watcher.proc.pid}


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
    w = Watcher()
    try:
        for field in ("reset", "decoy"):
            w.focus(field)
            t0 = now_ns()
            subprocess.run([axtool(), "insert", "fixture"], check=True)
            time.sleep(0.3)
            seen = w.since(t0)
            assert seen and seen[-1][1 if field == "reset" else 2] == "fixture"
        print("Both disposable test fields reported their independent changes.")
    finally:
        w.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--apps", default="fake")
    ap.add_argument("--sets", default="synth")
    ap.add_argument("--n", type=int, default=10, help="clips per set (per language for FLEURS)")
    ap.add_argument("--fleurs-langs", default="en")
    ap.add_argument("--selftest", action="store_true")
    ap.add_argument("--decoy", action="store_true", help="move focus before release, expecting no edit")
    a = ap.parse_args()
    if a.selftest:
        return selftest()
    apps = [APPS[n]() for n in a.apps.split(",")]
    missing = [x.name for x in apps if not x.available()]
    if missing:
        raise SystemExit(f"not installed: {', '.join(missing)}")
    langs = LANGS if a.fleurs_langs == "all" else a.fleurs_langs.split(",")
    clips = clips_for(a.sets.split(","), a.n, langs)
    import sounddevice as sd
    rate = int(sd.query_devices(DEVICE, "output")["default_samplerate"])
    load = {"start": other_load()}
    rows = {x.name: [] for x in apps}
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
                r = run_clip(x, watcher, clip, rate, a.decoy)
                rows[x.name].append(r)
                print(x.name, k, r["outcome"], r["eos_to_final_ms"], flush=True)
                if not r["focus_kept"] or r["outcome"] in ("wrong_field", "unexpected_write", "timeout"):
                    break
            else:
                if k % 10 == 0:
                    load.setdefault("during", set()).update(other_load())
                continue
            break
    finally:
        for x in apps:
            if x.name in mem:
                mem[x.name].stop_flag.set()
            x.stop()
        watcher.close()
    load["during"] = sorted(load.get("during", set()))
    out = OUT / "decoy" if a.decoy else OUT
    out.mkdir(parents=True, exist_ok=True)
    for x in apps:
        s = np.array(mem[x.name].samples) / 2**20
        write_jsonl(out / f"{x.name}.jsonl", rows[x.name])
        (out / f"{x.name}.meta.json").write_text(json.dumps({
            "scope": "stand-in" if x.name == "fake" else "installed", "decoy": a.decoy,
            "identity": getattr(x, "identity", {}), "app": x.name, "clips": len(rows[x.name]), "sets": a.sets, "hotkey": x.hotkey, "toggle": x.toggle,
            "ram_mb": {"idle": round(mem[x.name].idle / 2**20), "median": round(float(np.median(s))) if len(s) else None,
                       "peak": round(float(s.max())) if len(s) else None},
            "disk_bytes": x.disk(), "other_load": load, "date": time.strftime("%Y-%m-%d %H:%M")}, indent=2))
    print(f"wrote {out}")
    expected = "no_write_observed" if a.decoy else "single_change"
    if not clips or any(len(group) != len(clips) or any(r["outcome"] != expected or not r["focus_kept"]
                                                         for r in group) for group in rows.values()):
        raise SystemExit("Incomplete or unexpected field results. Review the event counts.")


if __name__ == "__main__":
    main()
