"""Shared FLEURS loading and scoring for the step 1 benchmark."""

import io
import json
import re
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parent.parent
RESULTS = ROOT / "results"

# The 14 Cohere Transcribe 2.0 Nano languages -> FLEURS configs.
FLEURS = {
    "en": "en_us", "fr": "fr_fr", "de": "de_de", "it": "it_it", "es": "es_419",
    "pt": "pt_br", "el": "el_gr", "nl": "nl_nl", "pl": "pl_pl", "zh": "cmn_hans_cn",
    "ja": "ja_jp", "ko": "ko_kr", "vi": "vi_vn", "ar": "ar_eg",
}
LANGS = list(FLEURS)
CER_LANGS = {"zh", "ja", "ko"}
# Phonon-2.5 covers 25 European languages; these are the 9 we share.
PHONON25_LANGS = ["en", "fr", "de", "it", "es", "pt", "el", "nl", "pl"]
# Same mode in reference and MLX so parity compares like with like.
TRANSCRIPT_MODE = "verbatim"
SR = 16000


CLIP_CACHE = ROOT / "data" / "fleurs"


def load_fleurs(lang, n):
    """First n clips of the FLEURS test split as dicts with id, audio (float32 16k), ref.

    Cached as .npz so benchmark processes never import `datasets`: streaming
    one language holds ~3 GB of parquet in RSS, which swamps the model's footprint.
    """
    path = CLIP_CACHE / f"{lang}.npz"
    if path.exists():
        z = np.load(path)
        if len(z["ids"]) >= n:
            bounds = z["offsets"]
            return [{"id": int(z["ids"][i]), "audio": z["audio"][bounds[i]:bounds[i + 1]], "ref": str(z["refs"][i])}
                    for i in range(n)]
    clips = _stream_fleurs(lang, n)
    path.parent.mkdir(parents=True, exist_ok=True)
    np.savez(path, audio=np.concatenate([c["audio"] for c in clips]),
             offsets=np.cumsum([0] + [len(c["audio"]) for c in clips]),
             ids=np.array([c["id"] for c in clips]), refs=np.array([c["ref"] for c in clips]))
    return clips


def _stream_fleurs(lang, n):
    import soundfile as sf
    from datasets import Audio, load_dataset

    # decode=False: datasets>=4 wants torchcodec to decode; soundfile is enough here.
    ds = load_dataset("google/fleurs", FLEURS[lang], split="test", streaming=True)
    ds = ds.cast_column("audio", Audio(decode=False))
    out = []
    for row in ds:
        audio, sr = sf.read(io.BytesIO(row["audio"]["bytes"]), dtype="float32")
        if audio.ndim > 1:
            audio = audio.mean(axis=1)
        if sr != SR:
            import librosa
            audio = librosa.resample(audio, orig_sr=sr, target_sr=SR)
        out.append({"id": row["id"], "audio": np.ascontiguousarray(audio), "ref": row["raw_transcription"]})
        if len(out) >= n:
            break
    return out


_norm = {}
_ARABIC_MARKS = re.compile("[\u0610-\u061a\u064b-\u065f\u0670\u06d6-\u06ed\u0640]")


def normalize(text, lang):
    if lang not in _norm:
        from whisper_normalizer.basic import BasicTextNormalizer
        from whisper_normalizer.english import EnglishTextNormalizer
        _norm[lang] = EnglishTextNormalizer() if lang == "en" else BasicTextNormalizer()
    text = text or ""
    if lang == "ar":
        # Strip harakat and tatweel first: Whisper's basic normalizer turns combining marks into spaces,
        # which splits words whenever reference and hypothesis vocalise differently.
        text = _ARABIC_MARKS.sub("", text)
    text = _norm[lang](text)
    text = re.sub(r"\s+", " ", text).strip()
    if lang in CER_LANGS:
        text = text.replace(" ", "")
    return text


def errors(ref, hyp, lang):
    """(edit errors, reference length) in words, or characters for zh/ja/ko."""
    import jiwer
    r, h = normalize(ref, lang), normalize(hyp, lang)
    if lang in CER_LANGS:
        r, h = " ".join(r), " ".join(h)
    if not r:
        return len(h.split()), 0
    m = jiwer.process_words(r, h)
    return m.substitutions + m.deletions + m.insertions, len(r.split())


def error_rate(rows, lang):
    e = n = 0
    for row in rows:
        de, dn = errors(row["ref"], row["hyp"], lang)
        e, n = e + de, n + dn
    return e / n if n else float("nan")


def write_jsonl(path, rows):
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "w") as f:
        for r in rows:
            f.write(json.dumps(r, ensure_ascii=False) + "\n")


def read_jsonl(path):
    with open(path) as f:
        return [json.loads(line) for line in f if line.strip()]


if __name__ == "__main__":
    # Prefetch clips: uv run python -m bench.common --n 50
    import argparse
    ap = argparse.ArgumentParser()
    ap.add_argument("--n", type=int, default=50)
    ap.add_argument("--langs", nargs="*", default=LANGS)
    a = ap.parse_args()
    for lang in a.langs:
        print(lang, len(load_fleurs(lang, a.n)), flush=True)
