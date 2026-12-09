"""Load Nano q4 and transcribe one FLEURS clip per language. Apple Silicon only: uv run pytest -m models -v"""

from functools import cache

import pytest

from bench.common import ROOT, errors, load_fleurs
from bench.run_mlx import transcribe

pytestmark = pytest.mark.models
MAX_CLIP_ERR = 0.3  # one clip: loose enough for noise, tight enough to catch garbage output
NANO_Q4 = ROOT / "models" / "nano-q4"


@cache
def model():
    if not (NANO_Q4 / "config.json").exists():
        pytest.skip(f"{NANO_Q4} not built yet (run bench/step1.sh)")
    from mlx_audio.stt import load
    return load(str(NANO_Q4))


@pytest.mark.parametrize("lang", ["en", "de", "ja", "ar"])
def test_nano_q4(lang):
    c = load_fleurs(lang, 1)[0]
    hyp, _ = transcribe(model(), "cohere", c["audio"], lang)
    e, n = errors(c["ref"], hyp, lang)
    assert hyp, "empty transcript"
    assert e / n <= MAX_CLIP_ERR, f"err={e / n:.2f} ref={c['ref']!r} hyp={hyp!r}"


def test_nano_q4_empty_input_returns_empty_text():
    import numpy as np
    assert model().generate(np.zeros(0, dtype=np.float32), language="en").text == ""
