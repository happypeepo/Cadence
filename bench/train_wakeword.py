"""Train and evaluate a compact `hey_cadence.onnx` wake-word classifier.

uv run --with onnx --with onnxruntime --with onnxscript python -m bench.train_wakeword

Uses ONLY the Apache-2.0 openWakeWord feature extractors already present in
`models/pipeline/melspectrogram.onnx` and `models/pipeline/embedding_model.onnx`,
trains a compact PyTorch MLP on Pocket TTS synthetic positives/confusables plus
FLEURS/noise negatives, exports a single self-contained ONNX model to
`models/pipeline/hey_cadence.onnx`, and writes metrics to
`results/step2/wakeword.json`.
"""

import argparse
import copy
import gc
import hashlib
import json
import os
import platform
import subprocess
import tempfile
import time
import wave
from pathlib import Path

import librosa
import numpy as np
import onnx
import onnxruntime as ort
import torch
import torch.nn as nn
import torch.nn.functional as F
from torch.utils.data import DataLoader, TensorDataset

from bench.common import LANGS, RESULTS, ROOT, SR, load_fleurs
from bench.dictation import PROMPTS, VOICES, end_of_speech

PIPELINE_DIR = ROOT / "models" / "pipeline"
MEL_ONNX = PIPELINE_DIR / "melspectrogram.onnx"
EMB_ONNX = PIPELINE_DIR / "embedding_model.onnx"
OUT_ONNX = PIPELINE_DIR / "hey_cadence.onnx"
OUT_JSON = RESULTS / "step2" / "wakeword.json"
WAKEWORD_DATA = ROOT / "data" / "wakeword"
REAL_POS_DIR = WAKEWORD_DATA / "real_pos"
REAL_NEG_DIR = WAKEWORD_DATA / "real_neg"
RIR_DIR = WAKEWORD_DATA / "rirs"

NOVELTY_MACOS_VOICES = {
    "Albert", "Bad News", "Bahh", "Bells", "Boing", "Bubbles", "Cellos",
    "Fred", "Good News", "Jester", "Junior", "Kathy", "Organ", "Ralph",
    "Superstar", "Trinoids", "Whisper", "Wobble", "Zarvox",
}
VAL_MACOS_VOICES = {"Daniel", "Karen", "Moira", "Tessa", "Aman"}

TRAIN_VOICES = ["alba", "marius", "javert", "jean", "fantine", "cosette"]
VAL_VOICES = ["eponine", "azelma"]
POS_PHRASES = ["hey cadence", "Hey Cadence!", "hey, cadence"]
CONFUSABLES = [
    "hey",
    "cadence",
    "hey candid",
    "hey patients",
    "play cadence",
    "the cadence",
    "okay cadence",
    "hey there",
    "hey siri",
    "hey claude",
    "say cadence",
    "decay dance",
]
EXTRA_TRAIN_NEG_PHRASES = [
    "keep the cadence",
    "a steady cadence",
    "match my cadence",
    "in cadence with",
    "cadence is ready",
    "hey can you help",
    "hey computer",
    "hey buddy",
    "hey good morning",
    "okay play that",
    "they can dance",
    "say that again",
] + [spoken for spoken, _ in PROMPTS[:20]]

SPEEDS = [0.85, 0.95, 1.0, 1.1, 1.2]
PITCHES = [-2.0, 0.0, 2.0]
TRAIN_FLEURS_LANGS = ["en", "de", "fr", "es", "it", "pt", "nl", "pl"]
TRAIN_FLEURS_N = 25   # first 25 clips per language for training
FLEURS_TOTAL_N = 50   # clips 25..50 strictly held out across all 14 langs

STEP_SAMPLES = 1280  # 80 ms at 16 kHz (8 mel frames)
STEP_S = STEP_SAMPLES / SR
COOLDOWN_S = 1.5
SEED = 42


class FeatureExtractor:
    """Wrapper around `melspectrogram.onnx` and `embedding_model.onnx`."""

    def __init__(self) -> None:
        opts = ort.SessionOptions()
        opts.inter_op_num_threads = 1
        opts.intra_op_num_threads = 4
        self.mel_sess = ort.InferenceSession(
            str(MEL_ONNX), sess_options=opts, providers=["CPUExecutionProvider"]
        )
        self.emb_sess = ort.InferenceSession(
            str(EMB_ONNX), sess_options=opts, providers=["CPUExecutionProvider"]
        )

    def embeddings(self, audio: np.ndarray, batch_size: int = 256) -> np.ndarray:
        """Return `[K, 96]` embeddings for 16 kHz mono float32 audio."""
        if len(audio) < 512:
            return np.empty((0, 96), dtype=np.float32)
        scaled = np.ascontiguousarray(audio * 32767.0, dtype=np.float32)[None, :]
        mel = self.mel_sess.run(None, {"input": scaled})[0][0, 0]
        mel = mel / 10.0 + 2.0
        if len(mel) < 76:
            return np.empty((0, 96), dtype=np.float32)

        wins = np.lib.stride_tricks.sliding_window_view(mel, 76, axis=0)[::8]
        wins = np.ascontiguousarray(wins.transpose(0, 2, 1)[..., None], dtype=np.float32)

        chunks = []
        for i in range(0, len(wins), batch_size):
            out = self.emb_sess.run(None, {"input_1": wins[i : i + batch_size]})[0]
            chunks.append(out[:, 0, 0, :])
        return np.concatenate(chunks, axis=0).astype(np.float32)


def stack_windows(embs: np.ndarray) -> np.ndarray:
    """Stack consecutive 16 embeddings into `[N, 16, 96]` feature windows."""
    if len(embs) < 16:
        return np.empty((0, 16, 96), dtype=np.float32)
    wins = np.lib.stride_tricks.sliding_window_view(embs, 16, axis=0)
    return np.ascontiguousarray(wins.transpose(0, 2, 1), dtype=np.float32)


def trim_speech(audio: np.ndarray, margin_s: float = 0.02, below_peak_db: float = 35.0) -> np.ndarray:
    """Trim leading and trailing dead air while preserving speech boundaries."""
    f = int(SR * 0.01)
    n = len(audio) // f * f
    if n < f:
        return audio
    rms = np.sqrt(np.mean(audio[:n].reshape(-1, f) ** 2, axis=1) + 1e-12)
    peak = rms.max()
    if peak < 1e-6:
        return audio
    loud = np.nonzero(20.0 * np.log10(rms / peak) > -below_peak_db)[0]
    if len(loud) == 0:
        return audio
    m = int(margin_s * SR)
    start = max(0, int(loud[0]) * f - m)
    end = min(len(audio), int(loud[-1] + 1) * f + m)
    return np.ascontiguousarray(audio[start:end], dtype=np.float32)


def pink_noise(n: int, rng: np.random.Generator) -> np.ndarray:
    spec = np.fft.rfft(rng.standard_normal(n))
    spec /= np.sqrt(np.maximum(np.arange(len(spec)), 1))
    x = np.fft.irfft(spec, n)
    return (x / (np.std(x) + 1e-9)).astype(np.float32)


def babble_noise(n: int, pool: list[np.ndarray], rng: np.random.Generator, speakers: int = 3) -> np.ndarray:
    out = np.zeros(n, dtype=np.float32)
    for _ in range(speakers):
        c = pool[int(rng.integers(len(pool)))]
        if len(c) > n:
            s = int(rng.integers(len(c) - n + 1))
            seg = c[s : s + n]
        else:
            seg = np.resize(c, n)
        out += seg / (np.std(seg) + 1e-9)
    return (out / (np.std(out) + 1e-9)).astype(np.float32)


def mix_noise(
    speech: np.ndarray,
    speech_mask_start: int,
    speech_mask_end: int,
    kind: str,
    snr_db: float,
    babble_pool: list[np.ndarray],
    rng: np.random.Generator,
) -> np.ndarray:
    n = len(speech)
    noise = pink_noise(n, rng) if kind == "pink" else babble_noise(n, babble_pool, rng)
    active = speech[speech_mask_start:speech_mask_end]
    voiced = active[np.abs(active) > 1e-4]
    p_s = float(np.mean(voiced**2)) if len(voiced) else float(np.mean(active**2) + 1e-8)
    p_n = float(np.mean(noise**2)) + 1e-12
    noise = noise * np.sqrt(p_s / (p_n * (10.0 ** (snr_db / 10.0))))
    y = speech + noise
    peak = float(np.max(np.abs(y)))
    if peak > 0.99:
        y = y * (0.99 / peak)
    return y.astype(np.float32)


def _list_macos_english_voices() -> list[tuple[str, str]]:
    if platform.system() != "Darwin":
        return []
    out = subprocess.run(["say", "-v", "?"], capture_output=True, text=True, check=False)
    voices: list[tuple[str, str]] = []
    seen = set()
    for line in out.stdout.splitlines():
        parts = line.split("#", 1)[0].split()
        if len(parts) < 2:
            continue
        locale = parts[-1]
        if not locale.startswith("en_"):
            continue
        # Handle voices with parenthesized accent suffixes like "Eddy (English (UK))"
        name_raw = line.split(locale, 1)[0].strip()
        if name_raw in NOVELTY_MACOS_VOICES or name_raw in seen:
            continue
        seen.add(name_raw)
        voices.append((name_raw, locale))
    return voices


def synthesize_macos_voices(
    train_pos_base: list[dict],
    train_neg_base: list[dict],
    train_extra_neg_base: list[dict],
    val_pos_base: list[dict],
    val_neg_base: list[dict],
) -> tuple[list[str], list[str]]:
    voices = _list_macos_english_voices()
    if not voices:
        return [], []
    train_names, val_names = [], []
    with tempfile.TemporaryDirectory() as tmp:
        wav_path = Path(tmp) / "utt.wav"
        for voice, _locale in voices:
            is_val = voice in VAL_MACOS_VOICES
            (val_names if is_val else train_names).append(voice)
            rates = [155, 180, 210] if is_val else [145, 175, 205]

            for phrase in POS_PHRASES:
                for rate in rates:
                    subprocess.run(
                        ["say", "-v", voice, "-r", str(rate), "-o", str(wav_path), "--data-format=LEI16@16000", phrase],
                        capture_output=True, check=False,
                    )
                    if not wav_path.exists():
                        continue
                    audio, _ = librosa.load(str(wav_path), sr=SR, mono=True)
                    clip = trim_speech(np.asarray(audio, dtype=np.float32))
                    item = {"voice": f"macos:{voice}", "phrase": phrase, "take": 0, "pitch": 0.0, "speed": rate / 175.0, "audio": clip}
                    (val_pos_base if is_val else train_pos_base).append(item)

            for phrase in CONFUSABLES:
                subprocess.run(
                    ["say", "-v", voice, "-r", "175", "-o", str(wav_path), "--data-format=LEI16@16000", phrase],
                    capture_output=True, check=False,
                )
                if not wav_path.exists():
                    continue
                audio, _ = librosa.load(str(wav_path), sr=SR, mono=True)
                clip = trim_speech(np.asarray(audio, dtype=np.float32))
                item = {"voice": f"macos:{voice}", "phrase": phrase, "take": 0, "pitch": 0.0, "speed": 1.0, "audio": clip}
                (val_neg_base if is_val else train_neg_base).append(item)

            if not is_val:
                for phrase in EXTRA_TRAIN_NEG_PHRASES[:12]:
                    subprocess.run(
                        ["say", "-v", voice, "-r", "175", "-o", str(wav_path), "--data-format=LEI16@16000", phrase],
                        capture_output=True, check=False,
                    )
                    if wav_path.exists():
                        audio, _ = librosa.load(str(wav_path), sr=SR, mono=True)
                        train_extra_neg_base.append({"voice": f"macos:{voice}", "phrase": phrase, "audio": trim_speech(np.asarray(audio, dtype=np.float32))})
    print(f"  synthesized macos voices: train={len(train_names)}, val={len(val_names)}", flush=True)
    return train_names, val_names


def load_real_clips(directory: Path) -> list[np.ndarray]:
    if not directory.exists():
        return []
    clips = []
    for p in sorted(directory.rglob("*")):
        if p.suffix.lower() not in {".wav", ".flac", ".m4a", ".ogg", ".mp3"}:
            continue
        audio, _ = librosa.load(str(p), sr=SR, mono=True)
        if len(audio) >= 1600:
            clips.append(np.ascontiguousarray(audio, dtype=np.float32))
    return clips


def fetch_mit_rirs(max_files: int = 40) -> None:
    """Optionally download compact MIT environmental RIRs via huggingface_hub into `data/wakeword/rirs/`."""
    from huggingface_hub import HfApi, hf_hub_download

    RIR_DIR.mkdir(parents=True, exist_ok=True)
    api = HfApi()
    files = [f for f in api.list_repo_files("davidscripka/MIT_environmental_impulse_responses", repo_type="dataset") if f.endswith(".wav")]
    for rel in files[:max_files]:
        dst = RIR_DIR / Path(rel).name
        if not dst.exists():
            cached = hf_hub_download("davidscripka/MIT_environmental_impulse_responses", rel, repo_type="dataset")
            dst.write_bytes(Path(cached).read_bytes())
    print(f"Fetched {min(len(files), max_files)} RIRs into {RIR_DIR}", flush=True)


def load_or_build_rirs(rng: np.random.Generator, n_synth: int = 32) -> list[np.ndarray]:
    real = load_real_clips(RIR_DIR)
    if real:
        out = []
        for r in real:
            peak = float(np.max(np.abs(r))) + 1e-9
            out.append((r[: SR] / peak).astype(np.float32))
        print(f"Loaded {len(out)} real RIRs from {RIR_DIR}", flush=True)
        return out

    # Synthetic multi-tap room impulse responses (RT60 0.15..0.75 s) with direct + early reflections + diffuse tail.
    rirs = []
    for _ in range(n_synth):
        rt60 = float(rng.uniform(0.15, 0.75))
        n = int(min(0.6, rt60) * SR)
        t = np.arange(n, dtype=np.float32) / SR
        decay = np.exp(-6.9078 * t / rt60)
        rir = rng.standard_normal(n).astype(np.float32) * decay
        rir[0] = float(rng.uniform(1.5, 4.0))
        for tap_ms in rng.uniform(8.0, 45.0, size=6):
            idx = int(tap_ms * SR / 1000.0)
            if idx < n:
                rir[idx] += float(rng.uniform(0.2, 0.8)) * (-1.0 if rng.random() < 0.5 else 1.0)
        rir /= float(np.sqrt(np.sum(rir ** 2)) + 1e-9)
        rirs.append(rir.astype(np.float32))
    return rirs


def apply_acoustic_aug(audio: np.ndarray, rirs: list[np.ndarray], rng: np.random.Generator) -> np.ndarray:
    """Apply random RIR reverb + mic spectral tilt/low-cut + level variation."""
    x = audio.astype(np.float32)
    if rirs and rng.random() < 0.75:
        rir = rirs[int(rng.integers(len(rirs)))]
        n_fft = 1 << int(np.ceil(np.log2(len(x) + len(rir) - 1)))
        y = np.fft.irfft(np.fft.rfft(x, n=n_fft) * np.fft.rfft(rir, n=n_fft), n=n_fft)[: len(x)]
        x = np.asarray(y, dtype=np.float32)
    # 1st-order spectral tilt (simulates laptop close-mic bass vs. far-field brightness loss)
    if rng.random() < 0.50:
        alpha = float(rng.uniform(-0.35, 0.35))
        if alpha >= 0:
            x = np.concatenate([x[:1], x[1:] - alpha * x[:-1]])
        else:
            b = -alpha
            y = np.empty_like(x)
            acc = 0.0
            for i in range(len(x)):
                acc = x[i] + b * acc
                y[i] = acc
            x = y
    peak = float(np.max(np.abs(x)))
    if peak > 0.99:
        x = x * (0.99 / peak)
    return x.astype(np.float32)


def record_real_takes(n_takes: int) -> None:
    import sounddevice as sd

    REAL_POS_DIR.mkdir(parents=True, exist_ok=True)
    existing = len(list(REAL_POS_DIR.glob("*.wav")))
    print(f"Recording {n_takes} takes of 'hey cadence' into {REAL_POS_DIR} (2.2 s each)...", flush=True)
    for i in range(n_takes):
        input(f"  Press Enter then say 'hey cadence' ({i + 1}/{n_takes})...")
        rec = sd.rec(int(2.2 * SR), samplerate=SR, channels=1, dtype="float32")
        sd.wait()
        pcm16 = np.clip(rec[:, 0] * 32767.0, -32768, 32767).astype(np.int16)
        out = REAL_POS_DIR / f"take_{existing + i + 1:03d}.wav"
        with wave.open(str(out), "wb") as wf:
            wf.setnchannels(1)
            wf.setsampwidth(2)
            wf.setframerate(SR)
            wf.writeframes(pcm16.tobytes())
        print(f"    saved {out.name}", flush=True)


def eos_embedding_index(eos_sample: int, n_embs: int) -> int:
    """Embedding index whose 76-frame receptive field ends nearest `eos_sample`."""
    idx = round((eos_sample - 12512) / STEP_SAMPLES)
    return max(15, min(n_embs - 1, idx))


def synthesize_all(engines: set[str]) -> tuple[list[dict], list[dict], list[dict], list[dict], list[dict], dict]:
    """Synthesize multi-take positive/confusable/general clips for train and held-out val voices."""
    train_pos_base: list[dict] = []
    train_neg_base: list[dict] = []
    train_extra_neg_base: list[dict] = []
    val_pos_base: list[dict] = []
    val_neg_base: list[dict] = []
    voice_meta = {"pocket_train": [], "pocket_val": [], "macos_train": [], "macos_val": []}

    if "macos" in engines:
        m_tr, m_val = synthesize_macos_voices(
            train_pos_base, train_neg_base, train_extra_neg_base, val_pos_base, val_neg_base
        )
        voice_meta["macos_train"] = m_tr
        voice_meta["macos_val"] = m_val

    if "pocket" in engines:
        import mlx.core as mx
        from mlx_audio.tts.utils import load

        mx.random.seed(SEED)
        print("Loading mlx-community/pocket-tts...", flush=True)
        model = load("mlx-community/pocket-tts")

        def gen_clip(text: str, voice: str) -> np.ndarray:
            res = next(model.generate(text=text, voice=voice))
            a16 = librosa.resample(
                np.array(res.audio, dtype=np.float32), orig_sr=res.sample_rate, target_sr=SR
            )
            return trim_speech(a16)

        for voice in VOICES:
            is_val = voice in VAL_VOICES
            (voice_meta["pocket_val"] if is_val else voice_meta["pocket_train"]).append(voice)
            pos_takes = 2 if is_val else 4
            neg_takes = 1 if is_val else 2

            for phrase in POS_PHRASES:
                for take in range(pos_takes):
                    raw = gen_clip(phrase, voice)
                    pitches = [0.0] if is_val else PITCHES
                    for pitch in pitches:
                        pitched = raw if pitch == 0.0 else librosa.effects.pitch_shift(raw, sr=SR, n_steps=pitch)
                        for sp in SPEEDS:
                            clip = pitched if sp == 1.0 else librosa.effects.time_stretch(pitched, rate=sp)
                            item = {
                                "voice": voice, "phrase": phrase, "take": take,
                                "pitch": pitch, "speed": sp,
                                "audio": np.ascontiguousarray(clip, dtype=np.float32),
                            }
                            (val_pos_base if is_val else train_pos_base).append(item)

            for phrase in CONFUSABLES:
                for take in range(neg_takes):
                    raw = gen_clip(phrase, voice)
                    pitches = [0.0] if is_val else PITCHES
                    speeds = SPEEDS if is_val else [0.85, 1.0, 1.2]
                    for pitch in pitches:
                        pitched = raw if pitch == 0.0 else librosa.effects.pitch_shift(raw, sr=SR, n_steps=pitch)
                        for sp in speeds:
                            clip = pitched if sp == 1.0 else librosa.effects.time_stretch(pitched, rate=sp)
                            item = {
                                "voice": voice, "phrase": phrase, "take": take,
                                "pitch": pitch, "speed": sp,
                                "audio": np.ascontiguousarray(clip, dtype=np.float32),
                            }
                            (val_neg_base if is_val else train_neg_base).append(item)

            if not is_val:
                for phrase in EXTRA_TRAIN_NEG_PHRASES:
                    raw = gen_clip(phrase, voice)
                    train_extra_neg_base.append({"voice": voice, "phrase": phrase, "audio": raw})

            print(f"  synthesized pocket voice={voice} ({'val' if is_val else 'train'})", flush=True)

        del model
        gc.collect()

    return train_pos_base, train_neg_base, train_extra_neg_base, val_pos_base, val_neg_base, voice_meta


def build_train_data(
    fe: FeatureExtractor,
    train_pos_base: list[dict],
    train_neg_base: list[dict],
    train_extra_neg_base: list[dict],
    train_fleurs: dict[str, list[dict]],
    rirs: list[np.ndarray],
    real_pos: list[np.ndarray],
    extra_negs: list[np.ndarray],
    rng: np.random.Generator,
) -> tuple[np.ndarray, np.ndarray, np.ndarray]:
    """Build `[N, 16, 96]` training windows, labels, and per-sample flags with RIR + noise augmentation."""
    babble_pool = [c["audio"] for lang in ("de", "fr", "es") for c in train_fleurs[lang]]
    all_train_fleurs = [c["audio"] for lang in TRAIN_FLEURS_LANGS for c in train_fleurs[lang]]

    pos_wins: list[np.ndarray] = []
    prefix_neg_wins: list[np.ndarray] = []

    all_pos = list(train_pos_base)
    for idx, rp in enumerate(real_pos):
        trimmed = trim_speech(rp)
        for _repeat in range(8):
            all_pos.append({"voice": f"real_{idx}", "phrase": "hey cadence", "audio": trimmed})

    for item in all_pos:
        speech = item["audio"]
        for aug_i in range(3):
            aug_speech = apply_acoustic_aug(speech, rirs, rng)
            # Cover wide real-world mic gain range (-24 dB .. 0 dB)
            gain = float(10.0 ** (rng.uniform(-24.0, 0.0) / 20.0)) if rng.random() < 0.65 else float(rng.uniform(0.25, 1.1))
            s_scaled = aug_speech * gain
            pre_s = 1.3 + float(rng.uniform(0.0, 0.4))
            post_s = 0.25 + float(rng.uniform(0.0, 0.4))
            pre = np.zeros(int(pre_s * SR), dtype=np.float32)
            # Include prior background speech ending >=0.35 s before wake word.
            if aug_i == 2 and rng.random() < 0.45:
                bg = all_train_fleurs[int(rng.integers(len(all_train_fleurs)))]
                max_take = min(len(bg), max(0, len(pre) - int(0.35 * SR)))
                if max_take > int(0.3 * SR):
                    take = int(rng.integers(int(0.3 * SR), max_take + 1))
                    off = int(rng.integers(len(bg) - take + 1))
                    pre[:take] = bg[off : off + take] * float(rng.uniform(0.2, 0.7))
            post = np.zeros(int(post_s * SR), dtype=np.float32)
            buf = np.concatenate([pre, s_scaled, post])
            s_start = len(pre)
            eos_sample = s_start + int(end_of_speech(s_scaled) * SR)

            mode = rng.random()
            snr_db = float(rng.uniform(3.0, 20.0))
            if mode < 0.30:
                noisy = buf
            elif mode < 0.65:
                noisy = mix_noise(buf, s_start, s_start + len(s_scaled), "babble", snr_db, babble_pool, rng)
            else:
                noisy = mix_noise(buf, s_start, s_start + len(s_scaled), "pink", snr_db, babble_pool, rng)

            embs = fe.embeddings(noisy)
            if len(embs) < 16:
                continue
            e_end = eos_embedding_index(eos_sample, len(embs))
            deltas = (-1, 0, 1, 2) if len(speech) > int(0.85 * SR) else (0, 1, 2)
            for delta in deltas:
                idx = max(15, min(len(embs) - 1, e_end + delta))
                pos_wins.append(embs[idx - 15 : idx + 1])

            max_neg_end = e_end - 5
            if aug_i == 0 and max_neg_end >= 15:
                for neg_end in range(15, max_neg_end + 1, 2):
                    prefix_neg_wins.append(embs[neg_end - 15 : neg_end + 1])

    neg_wins: list[np.ndarray] = []
    neg_is_conf: list[np.ndarray] = []

    if prefix_neg_wins:
        pnw = np.stack(prefix_neg_wins, axis=0).astype(np.float32)
        neg_wins.append(pnw)
        neg_is_conf.append(np.ones(len(pnw), dtype=bool))

    # 1. Hard phonetic confusables (train voices only, RIR + clean/noisy).
    for item in train_neg_base:
        speech = item["audio"]
        for mode in ("clean", "noise"):
            s_scaled = apply_acoustic_aug(speech, rirs, rng) * float(rng.uniform(0.15, 1.1))
            pre = np.zeros(int((1.2 + rng.uniform(0.0, 0.3)) * SR), dtype=np.float32)
            post = np.zeros(int((0.3 + rng.uniform(0.0, 0.3)) * SR), dtype=np.float32)
            buf = np.concatenate([pre, s_scaled, post])
            if mode == "noise":
                n_kind = "babble" if rng.random() < 0.5 else "pink"
                buf = mix_noise(
                    buf, len(pre), len(pre) + len(s_scaled),
                    n_kind, float(rng.uniform(5.0, 20.0)), babble_pool, rng,
                )
            w = stack_windows(fe.embeddings(buf))
            if len(w):
                neg_wins.append(w)
                neg_is_conf.append(np.ones(len(w), dtype=bool))

    # 2. Extra general English TTS phrases (train voices only).
    for item in train_extra_neg_base:
        a = item["audio"]
        pre = np.zeros(int(0.8 * SR), dtype=np.float32)
        post = np.zeros(int(0.3 * SR), dtype=np.float32)
        buf = np.concatenate([pre, a * float(rng.uniform(0.4, 1.0)), post])
        w = stack_windows(fe.embeddings(buf))
        if len(w):
            neg_wins.append(w)
            neg_is_conf.append(np.zeros(len(w), dtype=bool))

    # 3. Training FLEURS clips (first 25 clips of 8 langs: clean + noise + speed/pitch variants).
    for lang in TRAIN_FLEURS_LANGS:
        for i, clip in enumerate(train_fleurs[lang]):
            a = clip["audio"]
            for variant in range(3):
                if variant == 0:
                    cur = a
                elif variant == 1:
                    cur = mix_noise(
                        a * float(rng.uniform(0.4, 1.1)), 0, len(a),
                        "pink" if i % 2 == 0 else "babble",
                        float(rng.uniform(10.0, 20.0)), babble_pool, rng,
                    )
                else:
                    rate = 0.9 if i % 2 == 0 else 1.1
                    steps = -2.0 if i % 3 == 0 else 2.0
                    cur = librosa.effects.time_stretch(
                        librosa.effects.pitch_shift(a, sr=SR, n_steps=steps), rate=rate
                    )
                w = stack_windows(fe.embeddings(cur))
                if len(w):
                    neg_wins.append(w)
                    neg_is_conf.append(np.zeros(len(w), dtype=bool))

    # 4. Silence, pink noise, and babble noise.
    for amp in (1e-5, 1e-4, 5e-4, 1e-3):
        sil = (rng.standard_normal(SR * 10) * amp).astype(np.float32)
        w = stack_windows(fe.embeddings(sil))
        if len(w):
            neg_wins.append(w)
            neg_is_conf.append(np.zeros(len(w), dtype=bool))

    for amp in (0.005, 0.02, 0.06, 0.15, 0.3):
        pn = pink_noise(SR * 12, rng) * amp
        w = stack_windows(fe.embeddings(pn))
        if len(w):
            neg_wins.append(w)
            neg_is_conf.append(np.zeros(len(w), dtype=bool))

    for amp in (0.02, 0.06, 0.15, 0.3):
        bn = babble_noise(SR * 15, babble_pool, rng, speakers=4) * amp
        w = stack_windows(fe.embeddings(bn))
        if len(w):
            neg_wins.append(w)
            neg_is_conf.append(np.zeros(len(w), dtype=bool))

    # 5. Real negatives and extra long-form hard negatives (podcasts, conversations, music).
    for neg_clip in extra_negs:
        for chunk_start in range(0, len(neg_clip), SR * 60):
            seg = neg_clip[chunk_start : chunk_start + SR * 60]
            w = stack_windows(fe.embeddings(seg))
            if len(w):
                neg_wins.append(w)
                neg_is_conf.append(np.zeros(len(w), dtype=bool))

    x_pos = np.stack(pos_wins, axis=0).astype(np.float32)
    x_neg = np.concatenate(neg_wins, axis=0).astype(np.float32)
    conf_mask = np.concatenate(neg_is_conf, axis=0)

    # Negative-negative mixup to smooth out-of-distribution spikes.
    n_mix = 25000
    i1 = rng.integers(len(x_neg), size=n_mix)
    i2 = rng.integers(len(x_neg), size=n_mix)
    lam = rng.beta(0.4, 0.4, size=(n_mix, 1, 1)).astype(np.float32)
    x_mix = lam * x_neg[i1] + (1.0 - lam) * x_neg[i2]

    x_neg_full = np.concatenate([x_neg, x_mix], axis=0)
    conf_full = np.concatenate([conf_mask, np.zeros(n_mix, dtype=bool)], axis=0)

    x_all = np.concatenate([x_pos, x_neg_full], axis=0)
    y_all = np.concatenate([
        np.ones(len(x_pos), dtype=np.float32),
        np.zeros(len(x_neg_full), dtype=np.float32),
    ])
    kind_all = np.concatenate([
        np.ones(len(x_pos), dtype=np.int8),
        np.where(conf_full, 2, 0).astype(np.int8),
    ])
    return x_all, y_all, kind_all


def build_val_data(
    fe: FeatureExtractor,
    val_pos_base: list[dict],
    val_neg_base: list[dict],
    train_fleurs: dict[str, list[dict]],
    rng: np.random.Generator,
) -> tuple[list[dict], list[dict]]:
    """Build held-out voice positives and confusables."""
    babble_pool = [c["audio"] for lang in ("de", "fr", "es") for c in train_fleurs[lang]]
    val_pos: list[dict] = []
    for item in val_pos_base:
        speech = item["audio"]
        pre = np.zeros(int(1.4 * SR), dtype=np.float32)
        post = np.zeros(int(0.4 * SR), dtype=np.float32)
        clean = np.concatenate([pre, speech, post])
        val_pos.append({
            "voice": item["voice"], "phrase": item["phrase"], "speed": item["speed"],
            "noise": "clean", "windows": stack_windows(fe.embeddings(clean)),
        })
        kind = "pink" if rng.random() < 0.5 else "babble"
        noisy = mix_noise(
            clean, len(pre), len(pre) + len(speech), kind, 15.0, babble_pool, rng
        )
        val_pos.append({
            "voice": item["voice"], "phrase": item["phrase"], "speed": item["speed"],
            "noise": f"{kind}_15db", "windows": stack_windows(fe.embeddings(noisy)),
        })

    val_conf: list[dict] = []
    for item in val_neg_base:
        speech = item["audio"]
        pre = np.zeros(int(1.4 * SR), dtype=np.float32)
        post = np.zeros(int(0.4 * SR), dtype=np.float32)
        clean = np.concatenate([pre, speech, post])
        val_conf.append({
            "voice": item["voice"], "phrase": item["phrase"], "speed": item["speed"],
            "windows": stack_windows(fe.embeddings(clean)),
        })
    return val_pos, val_conf


def make_model() -> nn.Module:
    return nn.Sequential(
        nn.Flatten(),
        nn.Linear(16 * 96, 64),
        nn.LayerNorm(64),
        nn.ReLU(),
        nn.Dropout(0.2),
        nn.Linear(64, 1),
        nn.Sigmoid(),
    )


def score_windows_torch(model: nn.Module, wins: np.ndarray, batch_size: int = 2048) -> np.ndarray:
    if len(wins) == 0:
        return np.empty((0,), dtype=np.float32)
    model.eval()
    outs = []
    with torch.no_grad():
        for i in range(0, len(wins), batch_size):
            xb = torch.from_numpy(wins[i : i + batch_size])
            outs.append(model(xb).squeeze(-1).numpy())
    return np.concatenate(outs, axis=0)


def count_cooldown_triggers(
    probs: np.ndarray,
    threshold: float,
    cooldown_s: float = COOLDOWN_S,
    patience: int = 2,
) -> int:
    """Count streaming 80 ms triggers respecting `patience` consecutive frames and `cooldown_s`."""
    count = 0
    cooldown_steps = int(round(cooldown_s / STEP_S))
    cd = 0
    streak = 0
    for p in probs:
        if cd > 0:
            cd -= 1
            streak = 0
            continue
        streak = streak + 1 if p >= threshold else 0
        if streak >= max(1, patience):
            count += 1
            cd = cooldown_steps
            streak = 0
    return count


def best_val_metrics(
    model: nn.Module,
    val_pos: list[dict],
    val_conf: list[dict],
) -> tuple[tuple[float, int, float, float], float]:
    """Evaluate validation positives/confusables across thresholds 0.50..0.95."""
    cp = [float(score_windows_torch(model, c["windows"]).max()) for c in val_pos if c["noise"] == "clean"]
    npk = [float(score_windows_torch(model, c["windows"]).max()) for c in val_pos if c["noise"] != "clean"]
    cfp = [float(score_windows_torch(model, c["windows"]).max()) for c in val_conf]

    best = None
    for thr in [round(0.50 + 0.05 * i, 2) for i in range(10)]:
        cm = sum(1 for p in cp if p < thr) / len(cp)
        nm = sum(1 for p in npk if p < thr) / len(npk)
        fp = sum(1 for p in cfp if p >= thr)
        # Enforce <5% clean miss rate first, then minimize confusable FPs and prefer higher threshold.
        infeasible = 1 if cm >= 0.05 else 0
        key = (infeasible, cm if infeasible else 0.0, fp, nm, -min(thr, 0.85))
        if best is None or key < best[0]:
            best = (key, thr, cm, nm, fp)
    _, thr, cm, nm, fp = best
    return (cm, fp, nm, thr), thr


def train_model(
    x_all: np.ndarray,
    y_all: np.ndarray,
    kind_all: np.ndarray,
    val_pos: list[dict],
    val_conf: list[dict],
) -> nn.Module:
    torch.manual_seed(SEED)
    model = make_model()

    n_pos = float((y_all == 1).sum())
    n_neg = float((y_all == 0).sum())
    # Keep positive/negative balance matched to ~0.24 * (n_neg / n_pos) from ablation c1.
    pos_w = max(1.8, (n_neg / max(n_pos, 1.0)) * 0.22)
    weights = np.ones(len(y_all), dtype=np.float32)
    weights[kind_all == 1] = pos_w
    weights[kind_all == 2] = 4.0

    best_key = None
    best_state = copy.deepcopy(model.state_dict())

    def maybe_checkpoint(tag: str) -> None:
        nonlocal best_key, best_state
        (cm, fp, nm, thr), _ = best_val_metrics(model, val_pos, val_conf)
        infeasible = 1 if cm >= 0.05 else 0
        key = (infeasible, cm if infeasible else 0.0, fp, nm, -min(thr, 0.85))
        if best_key is None or key < best_key:
            best_key = key
            best_state = copy.deepcopy(model.state_dict())
        print(
            f"    [{tag}] thr={thr:.2f} val_clean_miss={cm:.3f} val_noisy_miss={nm:.3f} "
            f"val_conf_fp={fp}/{len(val_conf)}",
            flush=True,
        )

    def run_phase(w_vec: np.ndarray, epochs: int, lr: float, label: str, batch_size: int = 512) -> None:
        ds = TensorDataset(
            torch.from_numpy(x_all),
            torch.from_numpy(y_all),
            torch.from_numpy(w_vec),
        )
        dl = DataLoader(ds, batch_size=batch_size, shuffle=True, drop_last=False)
        opt = torch.optim.AdamW(model.parameters(), lr=lr, weight_decay=1e-2)
        sched = torch.optim.lr_scheduler.CosineAnnealingLR(opt, T_max=epochs)
        for ep in range(epochs):
            model.train()
            total_loss = 0.0
            total_n = 0
            for xb, yb, wb in dl:
                opt.zero_grad()
                xb_aug = F.dropout(xb + 0.8 * torch.randn_like(xb), p=0.10, training=True)
                p = model(xb_aug).squeeze(-1).clamp(1e-6, 1.0 - 1e-6)
                bce = F.binary_cross_entropy(p, yb, reduction="none") * wb
                loss = bce.mean() + 5e-4 * (model[5].weight ** 2).sum()
                loss.backward()
                opt.step()
                total_loss += float(loss.item()) * len(xb)
                total_n += len(xb)
            sched.step()
            if ((ep + 1) >= 8 or label != "p1") and (ep + 1) % 2 == 0:
                print(f"    {label} ep {ep + 1:2d}/{epochs} loss={total_loss / total_n:.4f}", flush=True)
                maybe_checkpoint(f"{label} ep{ep + 1}")

    print(f"Training Phase 1 (n_pos={int(n_pos)}, n_neg={int(n_neg)}, pos_w={pos_w:.2f})...", flush=True)
    run_phase(weights, epochs=20, lr=1.5e-3, label="p1")

    w_curr = weights.copy()
    for rnd, (epochs, lr) in enumerate([(8, 5e-4), (8, 2.5e-4)], start=1):
        scores = score_windows_torch(model, x_all)
        hard_neg = (y_all == 0) & (scores > 0.04)
        very_hard_neg = (y_all == 0) & (scores > 0.25)
        hard_pos = (y_all == 1) & (scores < 0.80)
        w_curr[hard_neg] *= 3.5
        w_curr[very_hard_neg] *= 2.0
        w_curr[hard_pos] *= 2.0
        print(
            f"Training HNM round {rnd} (hard_neg={int(hard_neg.sum())}, "
            f"very_hard_neg={int(very_hard_neg.sum())}, hard_pos={int(hard_pos.sum())})...",
            flush=True,
        )
        run_phase(w_curr, epochs=epochs, lr=lr, label=f"hnm{rnd}")

    model.load_state_dict(best_state)
    model.eval()
    return model


def export_onnx(model: nn.Module) -> str:
    """Export single self-contained ONNX file (opset 18, no external .data) and verify."""
    model.eval().cpu()
    dummy = torch.randn(1, 16, 96, dtype=torch.float32)
    OUT_ONNX.parent.mkdir(parents=True, exist_ok=True)
    data_sidecar = Path(str(OUT_ONNX) + ".data")
    if data_sidecar.exists():
        data_sidecar.unlink()

    torch.onnx.export(
        model,
        dummy,
        str(OUT_ONNX),
        input_names=["input"],
        output_names=["output"],
        opset_version=18,
        external_data=False,
    )
    assert not data_sidecar.exists(), f"Unexpected external data file created: {data_sidecar}"

    om = onnx.load(str(OUT_ONNX))
    onnx.checker.check_model(om)
    in_dims = [d.dim_value for d in om.graph.input[0].type.tensor_type.shape.dim]
    out_dims = [d.dim_value for d in om.graph.output[0].type.tensor_type.shape.dim]
    assert om.graph.input[0].name == "input" and in_dims == [1, 16, 96], f"Bad input: {in_dims}"
    assert om.graph.output[0].name == "output" and out_dims == [1, 1], f"Bad output: {out_dims}"

    sess = ort.InferenceSession(str(OUT_ONNX), providers=["CPUExecutionProvider"])
    pt_out = model(dummy).detach().numpy()
    ort_out = sess.run(None, {"input": dummy.numpy()})[0]
    assert ort_out.shape == (1, 1) and np.allclose(pt_out, ort_out, atol=1e-5), (
        f"ONNX parity mismatch: {pt_out} vs {ort_out}"
    )

    sha = hashlib.sha256(OUT_ONNX.read_bytes()).hexdigest()
    print(f"Exported {OUT_ONNX} ({OUT_ONNX.stat().st_size} bytes), sha256={sha}", flush=True)
    return sha


def ort_score_windows(sess: ort.InferenceSession, wins: np.ndarray) -> np.ndarray:
    """Run exported `[1, 16, 96]` ONNX model step-by-step like runtime."""
    probs = np.empty(len(wins), dtype=np.float32)
    for i in range(len(wins)):
        probs[i] = sess.run(None, {"input": wins[i : i + 1]})[0][0, 0]
    return probs


def sweep_threshold(
    sess: ort.InferenceSession,
    val_pos: list[dict],
    val_conf: list[dict],
    patience: int = 2,
) -> tuple[float, list[dict]]:
    """Sweep thresholds on validation held-out voices + validation confusables with `patience` gating."""
    pos_clean_scores = [ort_score_windows(sess, c["windows"]) for c in val_pos if c["noise"] == "clean"]
    pos_noisy_scores = [ort_score_windows(sess, c["windows"]) for c in val_pos if c["noise"] != "clean"]
    pos_all_scores = pos_clean_scores + pos_noisy_scores
    conf_scores = [ort_score_windows(sess, c["windows"]) for c in val_conf]

    thresholds = [round(0.50 + 0.05 * i, 2) for i in range(10)]
    sweep = []
    for thr in thresholds:
        hit = lambda sc: count_cooldown_triggers(sc, thr, COOLDOWN_S, patience) > 0
        clean_miss = sum(1 for sc in pos_clean_scores if not hit(sc)) / len(pos_clean_scores)
        all_miss = sum(1 for sc in pos_all_scores if not hit(sc)) / len(pos_all_scores)
        conf_fp = sum(1 for sc in conf_scores if hit(sc))
        sweep.append({
            "threshold": thr,
            "patience": patience,
            "val_clean_miss_rate": round(clean_miss, 4),
            "val_all_miss_rate": round(all_miss, 4),
            "val_confusable_fp": conf_fp,
            "val_confusable_n": len(conf_scores),
        })

    feasible = [s for s in sweep if s["val_all_miss_rate"] <= 0.20]
    if not feasible:
        feasible = [min(sweep, key=lambda s: (s["val_all_miss_rate"], s["val_confusable_fp"]))]

    best_fp = min(s["val_confusable_fp"] for s in feasible)
    tied = [s for s in feasible if s["val_confusable_fp"] == best_fp]
    under_cap = [s for s in tied if s["threshold"] <= 0.85]
    chosen = under_cap[-1] if under_cap else tied[-1]
    return chosen["threshold"], sweep


def evaluate_heldout_fleurs(
    fe: FeatureExtractor,
    sess: ort.InferenceSession,
    threshold: float,
    patience: int = 2,
) -> dict:
    """Stream all held-out FLEURS clips (clips 25..end across all 14 languages) in 80 ms steps."""
    total_samples = 0
    total_fa = 0
    per_lang = {}
    gap = np.zeros(int(0.5 * SR), dtype=np.float32)

    lang_probs: list[np.ndarray] = []
    for lang in LANGS:
        clips = load_fleurs(lang, FLEURS_TOTAL_N)[TRAIN_FLEURS_N:]
        lang_samples = sum(len(c["audio"]) for c in clips)
        total_samples += lang_samples

        stream = np.concatenate([x for c in clips for x in (c["audio"], gap)])
        embs = fe.embeddings(stream)
        wins = stack_windows(embs)
        probs = ort_score_windows(sess, wins)
        lang_probs.append(probs)
        fa = count_cooldown_triggers(probs, threshold, COOLDOWN_S, patience)
        total_fa += fa
        lang_hours = lang_samples / SR / 3600.0
        per_lang[lang] = {
            "n_clips": len(clips),
            "hours": round(lang_hours, 4),
            "false_accepts": fa,
            "fa_per_hour": round(fa / lang_hours, 4) if lang_hours else 0.0,
            "max_prob": round(float(probs.max()), 4) if len(probs) else 0.0,
        }

    total_hours = total_samples / SR / 3600.0
    sub_half_fa = []
    for p_frames in (1, 2, 3):
        for thr in (0.75, 0.80, 0.85, 0.90, 0.95):
            fa = sum(count_cooldown_triggers(pr, thr, COOLDOWN_S, p_frames) for pr in lang_probs)
            fa_hr = fa / total_hours if total_hours else 0.0
            if fa_hr <= 0.5:
                sub_half_fa.append({"threshold": thr, "patience": p_frames, "false_accepts": fa, "fa_per_hour": round(fa_hr, 4)})
    return {
        "n_languages": len(LANGS),
        "n_clips": sum(v["n_clips"] for v in per_lang.values()),
        "hours_evaluated": round(total_hours, 4),
        "false_accepts": total_fa,
        "false_accepts_per_hour": round(total_fa / total_hours, 4) if total_hours else 0.0,
        "cooldown_s": COOLDOWN_S,
        "patience": patience,
        "step_ms": int(STEP_S * 1000),
        "sub_0_5_fa_per_hour_ops": sub_half_fa,
        "per_language": per_lang,
    }


def evaluate_extra_negatives(
    fe: FeatureExtractor,
    sess: ort.InferenceSession,
    clips: list[np.ndarray],
    threshold: float,
    patience: int = 2,
) -> dict:
    if not clips:
        return {"clips": 0, "hours": 0.0, "false_accepts": 0, "fa_per_hour": 0.0}
    total_samples = 0
    total_fa = 0
    for clip in clips:
        total_samples += len(clip)
        for s in range(0, len(clip), SR * 60):
            wins = stack_windows(fe.embeddings(clip[s : s + SR * 60]))
            if len(wins):
                probs = ort_score_windows(sess, wins)
                total_fa += count_cooldown_triggers(probs, threshold, COOLDOWN_S, patience)
    hours = total_samples / SR / 3600.0
    return {
        "clips": len(clips),
        "hours": round(hours, 4),
        "false_accepts": total_fa,
        "fa_per_hour": round(total_fa / hours, 4) if hours else 0.0,
    }


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--eval-only", action="store_true", help="Re-evaluate existing hey_cadence.onnx with patience gate")
    ap.add_argument("--patience", type=int, default=2)
    ap.add_argument("--threshold", type=float, default=None)
    ap.add_argument(
        "--engines",
        default="macos,pocket" if platform.system() == "Darwin" else "pocket",
        help="Comma-separated TTS engines: macos, pocket",
    )
    ap.add_argument("--record-takes", type=int, default=0, help="Interactively record N real mic takes before training")
    ap.add_argument("--fetch-rirs", action="store_true", help="Fetch compact MIT RIR subset into data/wakeword/rirs/")
    ap.add_argument("--extra-neg-dir", type=Path, default=None, help="Directory of long speech/music WAV/FLAC negatives")
    args = ap.parse_args()

    if args.record_takes > 0:
        record_real_takes(args.record_takes)
    if args.fetch_rirs:
        fetch_mit_rirs()

    t0 = time.perf_counter()
    rng = np.random.default_rng(SEED)
    fe = FeatureExtractor()
    engines = {e.strip() for e in args.engines.split(",") if e.strip()}

    train_pos_base, train_neg_base, train_extra_neg_base, val_pos_base, val_neg_base, voice_meta = synthesize_all(engines)
    train_fleurs = {lang: load_fleurs(lang, FLEURS_TOTAL_N)[:TRAIN_FLEURS_N] for lang in TRAIN_FLEURS_LANGS}
    rirs = load_or_build_rirs(rng)
    real_pos = load_real_clips(REAL_POS_DIR)
    real_neg = load_real_clips(REAL_NEG_DIR)
    extra_neg_all = real_neg + (load_real_clips(args.extra_neg_dir) if args.extra_neg_dir else [])
    half = len(extra_neg_all) // 2
    train_extra_negs, val_extra_negs = extra_neg_all[:half], extra_neg_all[half:]

    if args.eval_only:
        prev = json.loads(OUT_JSON.read_text()) if OUT_JSON.exists() else {}
        train_windows = prev.get("train_windows", {})
        sha256 = hashlib.sha256(OUT_ONNX.read_bytes()).hexdigest()
    else:
        print(f"Building training windows (real_pos={len(real_pos)}, extra_negs={len(train_extra_negs)})...", flush=True)
        x_all, y_all, kind_all = build_train_data(
            fe, train_pos_base, train_neg_base, train_extra_neg_base, train_fleurs, rirs, real_pos, train_extra_negs, rng
        )
        train_windows = {
            "total": int(len(y_all)),
            "positives": int((y_all == 1).sum()),
            "negatives": int((y_all == 0).sum()),
            "confusable_negatives": int((kind_all == 2).sum()),
            "real_positives": len(real_pos),
        }

    print("Building validation clips (held-out voices)...", flush=True)
    val_pos, val_conf = build_val_data(fe, val_pos_base, val_neg_base, train_fleurs, rng)

    if not args.eval_only:
        model = train_model(x_all, y_all, kind_all, val_pos, val_conf)
        sha256 = export_onnx(model)

    sess = ort.InferenceSession(str(OUT_ONNX), providers=["CPUExecutionProvider"])
    auto_threshold, sweep = sweep_threshold(sess, val_pos, val_conf, patience=args.patience)
    threshold = args.threshold if args.threshold is not None else auto_threshold
    chosen_row = next((s for s in sweep if s["threshold"] == threshold), sweep[-1])
    print(f"Chosen threshold={threshold}, patience={args.patience}: {chosen_row}", flush=True)

    print("Evaluating strictly held-out FLEURS across all 14 languages...", flush=True)
    fleurs_eval = evaluate_heldout_fleurs(fe, sess, threshold, patience=args.patience)
    extra_neg_eval = evaluate_extra_negatives(fe, sess, val_extra_negs, threshold, patience=args.patience)

    summary = {
        "model_path": str(OUT_ONNX.relative_to(ROOT)),
        "model_sha256": sha256,
        "model_bytes": OUT_ONNX.stat().st_size,
        "voices": voice_meta,
        "rirs_loaded": len(load_real_clips(RIR_DIR)),
        "real_neg_heldout_eval": extra_neg_eval,
        "train_windows": train_windows,
        "threshold": threshold,
        "patience": args.patience,
        "val_heldout_clean_miss_rate": chosen_row["val_clean_miss_rate"],
        "val_heldout_all_miss_rate": chosen_row["val_all_miss_rate"],
        "val_heldout_confusable_fp": chosen_row["val_confusable_fp"],
        "val_heldout_confusable_n": chosen_row["val_confusable_n"],
        "threshold_sweep": sweep,
        "fleurs_heldout": fleurs_eval,
        "elapsed_s": round(time.perf_counter() - t0, 2),
    }

    OUT_JSON.parent.mkdir(parents=True, exist_ok=True)
    OUT_JSON.write_text(json.dumps(summary, indent=2))
    print(json.dumps(summary, indent=2), flush=True)


if __name__ == "__main__":
    main()
