"""Exercise the Q3 release host and the separate Q4 Python reference. Apple Silicon only: uv run pytest -m models -v"""

from functools import cache

import pytest

from bench.common import ROOT, errors, load_fleurs

pytestmark = pytest.mark.models
MAX_CLIP_ERR = 0.3  # one clip: loose enough for noise, tight enough to catch garbage output
NANO_Q3 = ROOT / "models" / "nano-q3"
NANO_Q4 = ROOT / "models" / "nano-q4"


@cache
def model():
    if not (NANO_Q4 / "config.json").exists():
        pytest.skip(f"{NANO_Q4} not built yet (run bench/step1.sh)")
    from mlx_audio.stt import load
    return load(str(NANO_Q4))


@pytest.mark.parametrize("lang", ["en", "de", "ja", "ar"])
def test_nano_q4(lang):
    reference = model()
    from bench.run_mlx import transcribe
    c = load_fleurs(lang, 1)[0]
    hyp, _ = transcribe(reference, "cohere", c["audio"], lang)
    e, n = errors(c["ref"], hyp, lang)
    assert hyp, "empty transcript"
    assert e / n <= MAX_CLIP_ERR, f"err={e / n:.2f} ref={c['ref']!r} hyp={hyp!r}"


def test_nano_q4_empty_input_returns_empty_text():
    import numpy as np
    assert model().generate(np.zeros(0, dtype=np.float32), language="en").text == ""


def test_rust_host_through_engine_manager():
    """The Rust Nano host (cargo build --release -p cadence-nano) behind EngineManager. No Q4 or Python MLX needed."""
    import numpy as np

    from cadence.asr.base import Hints
    from cadence.host.client import EngineError
    from cadence.host.manager import RUST_HOST, EngineManager

    if not RUST_HOST.exists() or not (NANO_Q3 / "config.json").exists():
        pytest.skip("build the Rust host and provision models/nano-q3 first")
    c = load_fleurs("en", 1)[0]
    with EngineManager(manifest=str(ROOT / "models.toml"), ready_timeout=60) as m:
        m.start("nano-q3")
        info = m._current.client.info()
        assert info.id == "nano-q3" and info.family == "cohere" and len(info.capabilities.languages) == 14
        rust = m.transcribe(c["audio"], "en", Hints(transcript_mode="verbatim"))
        assert rust.engine_id == "nano-q3" and rust.hints_used == ("transcript_mode",) and rust.latency_s > 0
        assert m.transcribe(np.zeros(0, np.float32), "en").text == ""
        with pytest.raises(EngineError) as e:
            m.transcribe(c["audio"], "xx")
        assert e.value.type == "UnsupportedLanguage"
        m.restart()
        assert m.transcribe(c["audio"], "en", Hints(transcript_mode="verbatim")).text == rust.text


def test_mlx_swap_returns_memory_to_baseline():
    """Swapping nano-q3 -> nano-q4-python -> nano-q3 retires the Python host and returns RSS near baseline."""
    import psutil

    from cadence.host.manager import RUST_HOST, EngineManager

    if not RUST_HOST.exists() or not (NANO_Q3 / "config.json").exists():
        pytest.skip("build the Rust host and provision models/nano-q3 first")
    if not (NANO_Q4 / "config.json").exists():
        pytest.skip("provision the separate Q4 Python reference for swap tests")
    audio = load_fleurs("en", 1)[0]["audio"]
    with EngineManager(manifest=str(ROOT / "models.toml"), ready_timeout=60) as m:
        m.start("nano-q3")
        assert m.transcribe(audio, "en").text
        baseline = psutil.Process(m._current.proc.pid).memory_info().rss

        m.swap("nano-q4-python")
        assert m.transcribe(audio, "en").text
        py_pid = m._current.proc.pid

        m.swap("nano-q3")
        m.wait_retired()
        assert not psutil.pid_exists(py_pid)
        assert m.transcribe(audio, "en").text
        after = psutil.Process(m._current.proc.pid).memory_info().rss
        assert abs(after - baseline) < 50 * 1024 * 1024, (
            f"RSS drift too high: baseline={baseline / 1e6:.1f} MB after={after / 1e6:.1f} MB"
        )
