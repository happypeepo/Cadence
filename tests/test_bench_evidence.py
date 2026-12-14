import json
from types import SimpleNamespace
from contextlib import contextmanager

import numpy as np
import pytest

from bench import public_bench as bench
from bench.evidence import model_entry
from bench.render_charts import generate, validate


@pytest.fixture
def measured(tmp_path, monkeypatch):
    import datasets

    class Split(list):
        def cast_column(self, *args):
            return self

    class Host:
        def transcribe(self, audio, language, hints):
            return SimpleNamespace(engine_id=bench.ENGINE, text="hello there", latency_s=0.125)

    @contextmanager
    def fake_host(engine, directory, hosts):
        yield Host(), dict(model_entry(engine), id=engine, binary_sha256="c" * 64)

    source = tmp_path / "run.json"
    monkeypatch.setattr(bench, "verified_host", fake_host)
    split = Split([dict(raw_transcription="hello world", text="hello world", audio={})])
    monkeypatch.setattr(datasets, "load_dataset", lambda *a, **kw: split)
    monkeypatch.setattr(bench, "decode_audio", lambda x: (np.zeros(32000, np.float32), 2.0))
    bench.run_benchmarks(1, tmp_path, source)
    return source


def test_verified_chart_regeneration(measured, tmp_path):
    out = tmp_path / "charts"
    generate(measured, out)
    generate(measured, out, check=True)
    path = out / "public-bench-light.svg"
    svg = path.read_text()
    assert "50.00%" in svg and "125.0 ms" in svg and "nano-q3" in svg
    assert "Wispr" not in svg
    path.write_text(svg.replace("125.0", "25.0"))
    with pytest.raises(ValueError, match="stale"):
        generate(measured, out, check=True)
    with pytest.raises(FileNotFoundError):
        generate(tmp_path / "missing", out)


@pytest.mark.parametrize("field", ["scope", "binary", "weights", "missing", "count", "summary", "engine"])
def test_evidence_rejects_drift(measured, field):
    data = json.loads(measured.read_text())
    ds = data["datasets"]["ami"]
    if field == "scope":
        data["scope"] = "stand-in"
    elif field == "binary":
        del data["engine"]["binary_sha256"]
    elif field == "weights":
        data["engine"]["files"]["model.safetensors"] = "0" * 64
    elif field == "missing":
        del data["datasets"]["ami"]
    elif field == "count":
        ds["n"] += 1
    elif field == "summary":
        ds["median_latency_ms"] = 1.0
    else:
        ds["clips"][0]["engine"] = "nano-q4"
    with pytest.raises(ValueError):
        validate(data)
