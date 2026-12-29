"""models.toml -> engines."""

from __future__ import annotations

import tomllib
from pathlib import Path

from cadence.asr.adapters import CohereEngine
from cadence.asr.base import ASREngine
from cadence.asr.router import RouterEngine

FAMILIES = {"cohere": CohereEngine}
GGUF_ONLY_FAMILIES = ("whisper", "parakeet")
# shortcut: no sha256 verification of model files; add it (a `sha256` manifest field) before shipping weights.


def is_local(model: str) -> bool:
    return model.startswith(("models/", "/", "."))


def load_manifest(path="models.toml") -> dict[str, dict]:
    with open(path, "rb") as f:
        manifest = tomllib.load(f)
    for id, e in manifest.items():
        family = e.get("family")
        if family == "router":
            if not isinstance(e.get("routes"), dict) or not e.get("fallback"):
                raise ValueError(f"{id}: router needs `routes` and `fallback`")
            for ref in [*e["routes"].values(), e["fallback"]]:
                if ref == id:
                    raise ValueError(f"{id}: router references itself")
                if ref not in manifest:
                    raise ValueError(f"{id}: router references unknown engine {ref!r}")
        elif family == "apple":  # Apple SpeechAnalyzer: host only (apple/, cadence-apple-host), no Python engine
            if e.get("runtime") != "apple":
                raise ValueError(f"{id}: family 'apple' needs runtime = \"apple\"")
        elif family in GGUF_ONLY_FAMILIES:  # host only (crates/cadence-gguf), no Python engine
            if not e.get("model"):
                raise ValueError(f"{id}: missing `model`")
            if e.get("runtime") != "gguf":
                raise ValueError(f"{id}: family {family!r} needs runtime = \"gguf\"")
        elif family in FAMILIES:
            if not e.get("model"):
                raise ValueError(f"{id}: missing `model`")
            runtime = e.get("runtime", "python")
            if runtime not in ("python", "rust", "gguf") or (runtime != "python" and family != "cohere"):
                raise ValueError(f"{id}: runtime {runtime!r} not available for family {family!r}")
        else:
            raise ValueError(
                f"{id}: unknown family {family!r} (expected one of {[*FAMILIES, *GGUF_ONLY_FAMILIES, 'apple', 'router']})"
            )
    return manifest


def list_engines(manifest_path="models.toml") -> list[str]:
    return list(load_manifest(manifest_path))


def build_engine(id: str, manifest_path="models.toml") -> ASREngine:
    manifest_path = Path(manifest_path)
    return _build(id, load_manifest(manifest_path), manifest_path.parent, (), {})


def _build(id, manifest, root, chain, built) -> ASREngine:
    # `built` memoizes per build: an engine referenced twice in a router must load its model once.
    if id in built:
        return built[id]
    if id not in manifest:
        raise ValueError(f"unknown engine {id!r}; available: {list(manifest)}")
    if id in chain:
        raise ValueError(f"router cycle: {' -> '.join([*chain, id])}")
    e = manifest[id]
    if e["family"] == "router":
        sub = lambda ref: _build(ref, manifest, root, (*chain, id), built)  # noqa: E731
        built[id] = RouterEngine(id, {lang: sub(ref) for lang, ref in e["routes"].items()}, sub(e["fallback"]),
                            license=e.get("license", ""))
        return built[id]
    if is_local(e["model"]) and not (root / e["model"]).exists():
        raise ValueError(f"{id}: model path {e['model']!r} does not exist")
    model = str(root / e["model"]) if is_local(e["model"]) else e["model"]
    built[id] = FAMILIES[e["family"]](id, model, e.get("languages"), e.get("license", ""))
    return built[id]
