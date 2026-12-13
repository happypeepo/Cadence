"""Shared identity and local-only launch path for verified engine measurements."""

import hashlib
import importlib.metadata
import os
import platform
import subprocess
import tempfile
import time
import tomllib
from contextlib import contextmanager
from pathlib import Path

import numpy as np

from bench.common import ROOT, SR
from cadence.host.client import EngineClient
from cadence.host.manager import APPLE_HOST, GGUF_HOST, RUST_HOST, EngineManager

MANIFEST = ROOT / "models.toml"
BINARIES = {"rust": RUST_HOST, "gguf": GGUF_HOST, "apple": APPLE_HOST}


def sha256(path):
    with Path(path).open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def pcm_digest(samples):
    return hashlib.sha256(np.ascontiguousarray(samples, dtype="<f4")).hexdigest()


def model_entry(engine):
    with MANIFEST.open("rb") as f:
        return tomllib.load(f)[engine]


def model_dir(engine):
    relative = model_entry(engine)["model"]
    local = ROOT / relative
    return local if local.exists() else Path.home() / "Library/Application Support/dev.cadence.desktop" / relative


def verify_weights(entry, directory):
    if not entry.get("files"):
        raise ValueError("missing model digests")
    for name, digest in entry["files"].items():
        if sha256(directory / name) != digest:
            raise ValueError(f"model checksum mismatch for {name}")


def environment():
    def git(*args):
        return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()

    return {
        "source_commit": git("rev-parse", "HEAD"),
        "tracked_changes": bool(git("status", "--porcelain", "--untracked-files=no")),
        "manifest_sha256": sha256(MANIFEST),
        "platform": platform.platform(), "machine": platform.machine(),
        "cpu": subprocess.check_output(["sysctl", "-n", "machdep.cpu.brand_string"], text=True).strip()
               if platform.system() == "Darwin" else platform.processor(),
        "normalizer": "whisper-normalizer@" + importlib.metadata.version("whisper-normalizer"),
        "sample_rate": SR, "scope": "host", "timing": "host latency_s, socket roundtrip separately",
        "measured_at": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
    }


@contextmanager
def verified_host(engine, directory=None, hosts=None):
    entry = model_entry(engine)
    binary = BINARIES[entry["runtime"]]
    if hosts:
        binary = hosts / binary.name
        bundled = hosts.parent / "Resources/models.toml"
        if bundled.exists() and sha256(bundled) != sha256(MANIFEST):
            raise ValueError("packaged manifest differs from checkout")
    identity = {"id": engine, "binary_sha256": sha256(binary), "runtime": entry["runtime"]}
    args = [str(binary), "--engine-id", engine, "--license", entry["license"]]
    if entry["runtime"] != "apple":
        directory = directory or model_dir(engine)
        verify_weights(entry, directory)
        identity.update(source=entry["source"], files=entry["files"])
        if entry["runtime"] == "gguf":
            identity["requested_backend"] = os.getenv("CADENCE_GGUF_BACKEND", "auto")
        args += ["--model", str(directory)]
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="cadprobe-") as tmp:
        sock = str(Path(tmp) / "s")
        t = time.perf_counter()
        with subprocess.Popen([*args, "--socket", sock], stdout=subprocess.PIPE, bufsize=0) as proc:
            client = None
            try:
                EngineManager(ready_timeout=120)._wait_ready(proc)
                identity["ready_ms"] = round((time.perf_counter() - t) * 1000, 2)
                client = EngineClient(sock)
                client._sock.settimeout(30)
                info = client.info()
                if info.id != engine or info.family != entry["family"]:
                    raise ValueError(f"host identity mismatch for {engine}")
                if entry["runtime"] != "apple" and Path(info.model).resolve() != directory.resolve():
                    raise ValueError(f"host model path mismatch for {engine}")
                yield client, identity
            finally:
                if client is not None:
                    client.close()
                if proc.poll() is None:
                    proc.terminate()
                    try:
                        proc.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        proc.kill()
