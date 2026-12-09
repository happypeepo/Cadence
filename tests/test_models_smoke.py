"""Load each model and transcribe one FLEURS clip. Apple Silicon only: uv run pytest -m models -v"""

from functools import cache
from pathlib import Path

import pytest

from bench.common import ROOT, errors, load_fleurs
from bench.run_mlx import transcribe

pytestmark = pytest.mark.models
MAX_CLIP_ERR = 0.3  # one clip: loose enough for noise, tight enough to catch garbage output


@cache
def model(name):
    from mlx_audio.stt import load
    return load(name)


@cache
def clip(lang):
    return load_fleurs(lang, 1)[0]


def check(model_id, family, lang):
    c = clip(lang)
    hyp, _ = transcribe(model(model_id), family, c["audio"], lang)
    e, n = errors(c["ref"], hyp, lang)
    assert hyp, "empty transcript"
    assert e / n <= MAX_CLIP_ERR, f"err={e / n:.2f} ref={c['ref']!r} hyp={hyp!r}"


def local(name):
    path = ROOT / "models" / name
    if not (path / "config.json").exists():
        pytest.skip(f"{path} not built yet (run bench/step1.sh)")
    return str(path)


def test_phonon2_en():
    check("mlx-community/Phonon-2", "phonon", "en")


def test_phonon25_english():
    check("FermionResearch/Phonon-2.5-English", "phonon", "en")


@pytest.mark.parametrize("lang", ["en", "de"])
def test_phonon25_multilingual(lang):
    check("FermionResearch/Phonon-2.5", "phonon", lang)


def test_phonon_empty_input_raises():
    import mlx.core as mx
    with pytest.raises(Exception):
        model("mlx-community/Phonon-2").generate(mx.zeros((0,)))


def test_qwen3asr_hub_8bit():
    check("mlx-community/Qwen3-ASR-0.6B-8bit", "qwen", "en")


def test_qwen3asr_hotwords_call_path():
    out = model("mlx-community/Qwen3-ASR-0.6B-8bit").generate(clip("en")["audio"], language="en", hotwords=["Cadence", "MLX"])
    assert out.text.strip()


@pytest.mark.parametrize("variant", ["nano-bf16", "nano-q8", "nano-q4"])
@pytest.mark.parametrize("lang", ["en", "ja"])
def test_cohere_nano(variant, lang):
    check(local(variant), "cohere", lang)


@pytest.mark.parametrize("variant", ["qwen3asr-bf16", "qwen3asr-q8", "qwen3asr-q4"])
def test_qwen3asr_converted(variant):
    check(local(variant), "qwen", "en")
