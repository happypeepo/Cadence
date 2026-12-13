"""Host-only measurement and scoring tests. No audio devices or downloaded models."""
from types import SimpleNamespace

import numpy as np
import pytest

from bench.dictation import PROMPTS
from bench.evidence import pcm_digest, sha256, verify_weights
from bench.quality import CRITICAL, cached_clips, exact_tokens, measure, silence_clips, summary


def test_exact_literals_precede_normalization():
    for i, tokens in CRITICAL.items():
        assert exact_tokens(PROMPTS[i][1], tokens) == len(tokens)
    for token, wrong in [
        ("max_retries", "max retries"), ("git rebase -i", "git rebase-i"), ("$25", "$250"),
        ("jane.doe@example.com", "jane.doe@example.com.invalid"),
        ("docs.cadence.dev/setup", "other.docs.cadence.dev/setup"), ("François", "Francois"),
        ("getUserById", "getUserByID"), ("भाषा", "भास"), ("2.1", "12.1"),
    ]:
        assert exact_tokens(f"({token}).", (token,)) == 1
        assert exact_tokens(wrong, (token,)) == 0


def test_host_rotation_identity_and_metrics():
    class Client:
        def __init__(self, engine):
            self.engine = engine

        def transcribe(self, audio, lang, hints):
            assert (lang, hints) == (None, None)
            return SimpleNamespace(text="max retries", latency_s=0.1, engine_id=self.engine)

    clips = [(i, np.zeros(1000, dtype=np.float32), "max_retries", ("max_retries",)) for i in range(3)]
    rows = list(measure({e: Client(e) for e in "abc"}, clips, "writing"))
    assert "".join(r["engine"] for r in rows) == "abcbcacab"
    assert {r["pcm_sha256"] for r in rows} == {pcm_digest(clips[0][1])}
    stats = summary(rows)
    assert stats["host_p95_ms"] == 100 and stats["critical_total"] == 9
    assert stats["errors"] == stats["exact"] == stats["critical_hits"] == 0
    with pytest.raises(ValueError, match="wrong engine"):
        list(measure({"a": Client("b")}, clips, "writing"))


def test_silence_grid_and_missing_inputs(tmp_path):
    assert [x[0] for x in silence_clips()] == list(range(50, 1501, 10))
    with pytest.raises(FileNotFoundError):
        cached_clips(tmp_path, 5)
    path = tmp_path / "model"
    path.write_bytes(b"pinned")
    entry = {"files": {"model": sha256(path)}}
    verify_weights(entry, tmp_path)
    path.write_bytes(b"unverified")
    with pytest.raises(ValueError, match="checksum mismatch"):
        verify_weights(entry, tmp_path)
