import numpy as np
import pytest

from cadence.asr import (CohereEngine, Hints, RouterEngine, UnsupportedLanguage, build_engine, list_engines,
                         load_manifest)
from cadence.asr.registry import is_local

AUDIO = np.ones(1600, dtype=np.float32)


class FakeModel:
    def __init__(self, text=" hello "):
        self.text, self.calls = text, []

    def generate(self, audio, **kw):
        self.calls.append((audio, kw))
        return type("Out", (), {"text": self.text})()


@pytest.fixture
def fake(monkeypatch):
    """Patch mlx_audio.stt.load; returns the FakeModel every load() will hand out."""
    import sys
    import types

    model = FakeModel()
    stt = types.ModuleType("mlx_audio.stt")
    stt.load = lambda path: model
    monkeypatch.setitem(sys.modules, "mlx_audio", types.ModuleType("mlx_audio"))
    monkeypatch.setitem(sys.modules, "mlx_audio.stt", stt)
    return model


def loaded(engine):
    engine.load()
    return engine


def test_cohere_call_and_hints(fake):
    e = loaded(CohereEngine("c", "m", license="Apache-2.0"))
    t = e.transcribe(AUDIO, language="fr", hints=Hints(transcript_mode="verbatim"))
    assert fake.calls[0][1] == {"language": "fr", "transcript_mode": "verbatim"}
    assert (t.text, t.language, t.engine_id, t.hints_used) == ("hello", "fr", "c", ("transcript_mode",))
    assert t.latency_s >= 0 and e.info.capabilities.auto_language and not e.info.capabilities.hotwords
    e.transcribe(AUDIO, language=None)
    assert fake.calls[1][1] == {"language": "auto", "transcript_mode": "clean"}


def test_cohere_languages():
    assert len(CohereEngine("a", "m").info.capabilities.languages) == 14
    assert CohereEngine("a", "m", languages=["en", "fr"]).info.capabilities.languages == {"en", "fr"}


def test_empty_audio_never_calls_model(fake):
    t = loaded(CohereEngine("e", "m")).transcribe(np.zeros(0, dtype=np.float32), language="en")
    assert t.text == "" and t.engine_id == "e" and fake.calls == []


def test_unsupported_language(fake):
    e = loaded(CohereEngine("e", "m"))
    with pytest.raises(UnsupportedLanguage):
        e.transcribe(AUDIO, language="xx")
    assert fake.calls == []


def test_unload_and_not_loaded(fake):
    e = CohereEngine("c", "m")
    with pytest.raises(RuntimeError):
        e.transcribe(AUDIO, language="en")
    loaded(e).unload()
    with pytest.raises(RuntimeError):
        e.transcribe(AUDIO, language="en")


class Child:
    """Records calls; stands in for any engine inside the router."""

    def __init__(self, id, langs, auto=True, hotwords=False):
        from cadence.asr import Capabilities, EngineInfo, Transcript

        self.info = EngineInfo(id, "fake", id, Capabilities(frozenset(langs), auto, hotwords))
        self.events, self._T = [], Transcript

    def load(self):
        self.events.append("load")

    def unload(self):
        self.events.append("unload")

    def transcribe(self, audio, *, language, hints=None):
        self.events.append(("t", language))
        return self._T("x", language, self.info.id, 0.0)


def test_router_dispatch_fallback_and_capabilities():
    en, multi = Child("en", {"en"}, hotwords=True), Child("multi", {"en", "fr", "de"}, auto=False, hotwords=False)
    r = RouterEngine("r", {"en": en}, multi)
    assert r.transcribe(AUDIO, language="en").engine_id == "en"
    assert r.transcribe(AUDIO, language="fr").engine_id == "multi"
    assert r.info.capabilities.languages == {"en", "fr", "de"}
    assert not r.info.capabilities.hotwords and not r.info.capabilities.auto_language
    assert r.info.family == "router"
    assert r.transcribe(AUDIO, language="xx").language == "xx"  # fake child doesn't validate; real ones raise
    with pytest.raises(UnsupportedLanguage):
        RouterEngine("r", {}, CohereEngine("c", "m")).transcribe(AUDIO, language="xx")


def test_router_language_none_uses_lid_or_fallback():
    en, multi = Child("en", {"en"}), Child("multi", {"fr"}, auto=True)
    seen = []
    lid = lambda a: seen.append(a) or "en"  # noqa: E731
    r = RouterEngine("r", {"en": en}, multi, identify_language=lid)
    assert r.transcribe(AUDIO, language=None).engine_id == "en" and en.events == [("t", "en")] and len(seen) == 1
    r = RouterEngine("r", {"en": en}, multi)  # no LID: fallback gets language=None
    t = r.transcribe(AUDIO, language=None)
    assert t.engine_id == "multi" and multi.events[-1] == ("t", None) and r.info.capabilities.auto_language
    no_auto = RouterEngine("r", {"en": en}, Child("n", {"fr"}, auto=False))
    assert not no_auto.info.capabilities.auto_language


def test_router_empty_audio_skips_lid_and_children():
    en = Child("en", {"en"})
    r = RouterEngine("r", {"en": en}, en, identify_language=lambda a: 1 / 0)
    assert r.transcribe(np.zeros(0, dtype=np.float32), language=None).text == "" and en.events == []


def test_router_loads_and_unloads_distinct_children_once():
    a, b = Child("a", {"en"}), Child("b", {"fr"})
    r = RouterEngine("r", {"en": a, "fr": b, "de": b}, a)
    r.load(), r.unload()
    assert a.events == ["load", "unload"] and b.events == ["load", "unload"]
    assert RouterEngine("r", {"en": a}, a, license="x").info.license == "x"


def write(tmp_path, text):
    p = tmp_path / "models.toml"
    p.write_text(text)
    return p


def test_registry_builds_engines(tmp_path):
    (tmp_path / "models" / "m").mkdir(parents=True)
    p = write(tmp_path, '''
[a]
family = "cohere"
model = "models/m"
license = "Apache-2.0"
languages = ["en", "fr"]
[b]
family = "cohere"
model = "org/english-model"
languages = ["en"]
[r]
family = "router"
routes = { en = "b" }
fallback = "a"
''')
    assert list_engines(p) == ["a", "b", "r"]
    a = build_engine("a", p)
    assert isinstance(a, CohereEngine) and a.info.model == str(tmp_path / "models/m")
    assert a.info.capabilities.languages == {"en", "fr"} and a.info.license == "Apache-2.0"
    r = build_engine("r", p)
    assert isinstance(r, RouterEngine) and r.routes["en"].info.id == "b" and r.fallback.info.id == "a"
    assert is_local("models/x") and is_local("/x") and is_local("./x") and not is_local("org/repo")


@pytest.mark.parametrize("body, msg", [
    ('[a]\nfamily = "bogus"\nmodel = "x/y"', "unknown family"),
    ('[a]\nfamily = "whisper"\nmodel = "x/y"', 'needs runtime = "gguf"'),
    ('[a]\nfamily = "parakeet"\nmodel = "x/y"', 'needs runtime = "gguf"'),
    ('[a]\nmodel = "x/y"', "unknown family"),
    ('[a]\nfamily = "cohere"', "missing `model`"),
    ('[a]\nfamily = "cohere"\nmodel = "x/y"\nruntime = "java"', "runtime 'java' not available"),
    ('[a]\nfamily = "router"\nfallback = "a"', "needs `routes`"),
    ('[a]\nfamily = "router"\nroutes = {en = "zzz"}\nfallback = "a"', "itself|unknown engine"),
    ('[a]\nfamily = "router"\nroutes = {en = "a"}\nfallback = "a"', "references itself"),
])
def test_registry_validation_errors(tmp_path, body, msg):
    with pytest.raises(ValueError, match=msg):
        load_manifest(write(tmp_path, body))


def test_registry_unknown_ref_missing_path_unknown_id_and_cycle(tmp_path):
    with pytest.raises(ValueError, match="unknown engine 'zzz'"):
        load_manifest(write(tmp_path, '[a]\nfamily = "cohere"\nmodel = "x/y"\n[r]\nfamily = "router"\nroutes = {}\nfallback = "zzz"'))
    p = write(tmp_path, '[a]\nfamily = "cohere"\nmodel = "models/nope"')
    with pytest.raises(ValueError, match="does not exist"):
        build_engine("a", p)
    with pytest.raises(ValueError, match="unknown engine 'nope'"):
        build_engine("nope", p)
    p = write(tmp_path, '[r1]\nfamily = "router"\nroutes = {}\nfallback = "r2"\n[r2]\nfamily = "router"\nroutes = {}\nfallback = "r1"')
    with pytest.raises(ValueError, match="cycle"):
        build_engine("r1", p)


def test_repo_manifest_parses_and_builds_without_loading():
    from pathlib import Path

    p = Path(__file__).resolve().parent.parent / "models.toml"
    manifest = load_manifest(p)
    # Apple SpeechAnalyzer (macOS 26 default), MLX, GGUF (Windows/Linux), Python reference,
    # plus opt-in Whisper large-v3-turbo and Parakeet V3 GGUF catalog entries.
    assert list(manifest) == [
        "apple-speech",
        "nano-q3",
        "nano-q4-gguf",
        "nano-q4-python",
        "whisper-large-v3-turbo-gguf",
        "parakeet-v3-gguf",
    ]
    for opt_id in ("whisper-large-v3-turbo-gguf", "parakeet-v3-gguf"):
        opt = manifest[opt_id]
        assert opt["optional"] is True
        assert opt["runtime"] == "gguf"
        assert "/resolve/main" not in opt["source"]
        assert opt["files"] and all(len(sha) == 64 for sha in opt["files"].values())
    for id, e in manifest.items():
        if e["family"] in ("router", "apple", "whisper", "parakeet"):
            continue
        if is_local(e["model"]) and not (p.parent / e["model"]).exists():
            with pytest.raises(ValueError, match="does not exist"):  # weights are not checked in
                build_engine(id, p)
        else:
            assert build_engine(id, p)._model is None


def test_router_shares_one_instance_per_referenced_engine(tmp_path):
    p = write(tmp_path, '''
[a]
family = "cohere"
model = "org/a"
[r]
family = "router"
routes = { en = "a", fr = "a" }
fallback = "a"
''')
    r = build_engine("r", p)
    assert r.routes["en"] is r.routes["fr"] is r.fallback
