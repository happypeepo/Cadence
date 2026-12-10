"""Train and evaluate a compact `hey_cadence.onnx` wake-word classifier.

uv run --with onnx --with onnxruntime --with onnxscript python -m bench.train_wakeword

Uses ONLY the Apache-2.0 openWakeWord feature extractors already present in
`models/pipeline/melspectrogram.onnx` and `models/pipeline/embedding_model.onnx`,
trains a compact PyTorch MLP on Pocket TTS synthetic positives/confusables plus
FLEURS/noise negatives, exports a single self-contained ONNX model to
`models/pipeline/hey_cadence.onnx`, and writes metrics to
`results/step2/wakeword.json`.
"""

import copy
import gc
import hashlib
import json
import time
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


def eos_embedding_index(eos_sample: int, n_embs: int) -> int:
    """Embedding index whose 76-frame receptive field ends nearest `eos_sample`."""
    idx = round((eos_sample - 12512) / STEP_SAMPLES)
    return max(15, min(n_embs - 1, idx))


def synthesize_all() -> tuple[list[dict], list[dict], list[dict], list[dict], list[dict]]:
    """Synthesize multi-take positive/confusable/general clips for train and held-out val voices."""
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

    train_pos_base: list[dict] = []
    train_neg_base: list[dict] = []
    train_extra_neg_base: list[dict] = []
    val_pos_base: list[dict] = []
    val_neg_base: list[dict] = []

    for voice in VOICES:
        is_val = voice in VAL_VOICES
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

        print(f"  synthesized voice={voice} ({'val' if is_val else 'train'})", flush=True)

    del model
    gc.collect()
    return train_pos_base, train_neg_base, train_extra_neg_base, val_pos_base, val_neg_base


def build_train_data(
    fe: FeatureExtractor,
    train_pos_base: list[dict],
    train_neg_base: list[dict],
    train_extra_neg_base: list[dict],
    train_fleurs: dict[str, list[dict]],
    rng: np.random.Generator,
) -> tuple[np.ndarray, np.ndarray, np.ndarray]:
    """Build `[N, 16, 96]` training windows, labels, and per-sample flags."""
    babble_pool = [c["audio"] for lang in ("de", "fr", "es") for c in train_fleurs[lang]]
    all_train_fleurs = [c["audio"] for lang in TRAIN_FLEURS_LANGS for c in train_fleurs[lang]]

    pos_wins: list[np.ndarray] = []
    prefix_neg_wins: list[np.ndarray] = []

    # 3 augmentations per (6 voices * 3 phrases * 4 takes * 3 pitches * 5 speeds = 1080) = 3240 clips.
    for item in train_pos_base:
        speech = item["audio"]
        for aug_i in range(3):
            gain = float(rng.uniform(0.25, 1.1))
            s_scaled = speech * gain
            pre_s = 1.3 + float(rng.uniform(0.0, 0.4))
            post_s = 0.25 + float(rng.uniform(0.0, 0.4))
            pre = np.zeros(int(pre_s * SR), dtype=np.float32)
            # On 15% of samples, include prior background speech ending >=0.35 s before wake word.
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
            if mode < 0.34:
                noisy = buf
            elif mode < 0.67:
                noisy = mix_noise(
                    buf, s_start, s_start + len(s_scaled),
                    "babble", float(rng.uniform(10.0, 20.0)), babble_pool, rng,
                )
            else:
                noisy = mix_noise(
                    buf, s_start, s_start + len(s_scaled),
                    "pink", float(rng.uniform(10.0, 20.0)), babble_pool, rng,
                )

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

    # 1. Hard phonetic confusables (train voices only, clean + noisy).
    for item in train_neg_base:
        speech = item["audio"]
        for mode in ("clean", "noise"):
            gain = float(rng.uniform(0.25, 1.1))
            s_scaled = speech * gain
            pre = np.zeros(int((1.2 + rng.uniform(0.0, 0.3)) * SR), dtype=np.float32)
            post = np.zeros(int((0.3 + rng.uniform(0.0, 0.3)) * SR), dtype=np.float32)
            buf = np.concatenate([pre, s_scaled, post])
            if mode == "noise":
                n_kind = "babble" if rng.random() < 0.5 else "pink"
                buf = mix_noise(
                    buf, len(pre), len(pre) + len(s_scaled),
                    n_kind, float(rng.uniform(10.0, 20.0)), babble_pool, rng,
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

    for lang in LANGS:
        clips = load_fleurs(lang, FLEURS_TOTAL_N)[TRAIN_FLEURS_N:]
        lang_samples = sum(len(c["audio"]) for c in clips)
        total_samples += lang_samples

        stream = np.concatenate([x for c in clips for x in (c["audio"], gap)])
        embs = fe.embeddings(stream)
        wins = stack_windows(embs)
        probs = ort_score_windows(sess, wins)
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
    return {
        "n_languages": len(LANGS),
        "n_clips": sum(v["n_clips"] for v in per_lang.values()),
        "hours_evaluated": round(total_hours, 4),
        "false_accepts": total_fa,
        "false_accepts_per_hour": round(total_fa / total_hours, 4) if total_hours else 0.0,
        "cooldown_s": COOLDOWN_S,
        "patience": patience,
        "step_ms": int(STEP_S * 1000),
        "per_language": per_lang,
    }


def main() -> None:
    import argparse

    ap = argparse.ArgumentParser()
    ap.add_argument("--eval-only", action="store_true", help="Re-evaluate existing hey_cadence.onnx with patience gate")
    ap.add_argument("--patience", type=int, default=2)
    ap.add_argument("--threshold", type=float, default=None)
    args = ap.parse_args()

    t0 = time.perf_counter()
    rng = np.random.default_rng(SEED)
    fe = FeatureExtractor()

    train_pos_base, train_neg_base, train_extra_neg_base, val_pos_base, val_neg_base = synthesize_all()
    train_fleurs = {lang: load_fleurs(lang, FLEURS_TOTAL_N)[:TRAIN_FLEURS_N] for lang in TRAIN_FLEURS_LANGS}

    if args.eval_only:
        prev = json.loads(OUT_JSON.read_text()) if OUT_JSON.exists() else {}
        train_windows = prev.get("train_windows", {})
        sha256 = hashlib.sha256(OUT_ONNX.read_bytes()).hexdigest()
    else:
        print("Building training windows...", flush=True)
        x_all, y_all, kind_all = build_train_data(
            fe, train_pos_base, train_neg_base, train_extra_neg_base, train_fleurs, rng
        )
        train_windows = {
            "total": int(len(y_all)),
            "positives": int((y_all == 1).sum()),
            "negatives": int((y_all == 0).sum()),
            "confusable_negatives": int((kind_all == 2).sum()),
        }

    print("Building validation clips (held-out voices eponine & azelma)...", flush=True)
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

    summary = {
        "model_path": str(OUT_ONNX.relative_to(ROOT)),
        "model_sha256": sha256,
        "model_bytes": OUT_ONNX.stat().st_size,
        "train_voices": TRAIN_VOICES,
        "val_voices": VAL_VOICES,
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
