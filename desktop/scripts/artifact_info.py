"""Validate packaged files and emit provenance alongside the final distribution bytes."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tomllib
from datetime import datetime, timezone


ROOT = Path(__file__).resolve().parents[2]


def sha256(path):
    if not path.is_file() or path.stat().st_size == 0:
        raise ValueError(f"Missing or empty file: {path}")
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def check_bundle(directory, manifest, platform):
    """Inspect unpacked contents, including all native hosts, before distributing."""
    expected = sha256(manifest)
    expected_ww = sha256(ROOT / "desktop/assets/hey_cadence.onnx")
    if platform == "mac":
        binaries = directory / "Contents/MacOS"
        resources = directory / "Contents/Resources"
        for name in ("cadence-desktop", "cadence-gguf-host", "cadence-apple-host", "cadence-engine-host"):
            sha256(binaries / name)
        sha256(resources / "mlx.metallib")
        if (binaries / "mlx.metallib").exists():
            raise ValueError("mlx.metallib must be in Resources only")
        actual = resources / "models.toml"
        ww = next((p for p in (resources / "assets/hey_cadence.onnx", resources / "hey_cadence.onnx") if p.is_file()), None)
        if ww is None:
            raise ValueError(f"Missing hey_cadence.onnx in {resources}")
    elif platform in ("windows", "linux"):
        def find(name):
            files = [path for path in directory.rglob(name) if path.is_file()]
            if len(files) != 1:
                raise ValueError(f"Expected one {name} in {directory}")
            return files[0]

        ext = ".exe" if platform == "windows" else ""
        for name in ("cadence-desktop", "cadence-gguf-host"):
            sha256(find(name + ext))
        actual = find("models.toml")
        ww = find("hey_cadence.onnx")
    else:
        raise ValueError(f"Unknown platform {platform}")
    if sha256(ww) != expected_ww:
        raise ValueError("Packaged hey_cadence.onnx differs from desktop/assets/hey_cadence.onnx")
    if sha256(actual.with_name("LICENSE")) != sha256(ROOT / "LICENSE"):
        raise ValueError("Packaged license differs from the source")
    if sha256(actual) != expected:
        raise ValueError("Packaged models.toml differs from the source manifest")


def provenance(product, root=ROOT):
    package = "desktop" if product == "desktop" else "crates/cadence-mcp"
    version = tomllib.loads((root / package / "Cargo.toml").read_text())["package"]["version"]
    tag = ("v" if product == "desktop" else "mcp-v") + version
    if os.getenv("GITHUB_REF_TYPE") == "tag" and os.getenv("GITHUB_REF_NAME") != tag:
        raise ValueError(f"Expected the release tag {tag}")
    commit = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()
    dirty = bool(subprocess.check_output(["git", "status", "--porcelain", "--untracked-files=no"], cwd=root))
    if os.getenv("GITHUB_ACTIONS") and (dirty or commit != os.environ["GITHUB_SHA"]):
        raise ValueError("Release checkout does not match the workflow commit")
    rust = subprocess.check_output(["rustc", "-vV"], text=True)
    triple = next(line.split(": ")[1] for line in rust.splitlines() if line.startswith("host: "))
    info = {
        "product": product,
        "version": version,
        "commit": commit,
        "tracked_changes": dirty,
        "target": triple,
        "rustc": rust.splitlines()[0],
        "cargo_lock_sha256": sha256(root / "Cargo.lock"),
        "license_sha256": sha256(root / "LICENSE"),
        "build_id": datetime.now(timezone.utc).strftime("%Y%m%d%H%M%S%f") + "-" + commit[:12],
        "workflow_run": os.getenv("GITHUB_RUN_ID"),
        "workflow_attempt": os.getenv("GITHUB_RUN_ATTEMPT"),
    }
    if triple.endswith("apple-darwin"):
        signed = product == "desktop" and os.getenv("CADENCE_SIGN_IDENTITY") and os.getenv("CADENCE_NOTARY_PROFILE")
        info["signing"] = "developer-id-notarized" if signed else "ad-hoc-preview"
    else:
        info["signing"] = "unsigned-preview"
    if product == "desktop":
        manifest = root / "models.toml"
        info["manifest_sha256"] = sha256(manifest)
        models = tomllib.loads(manifest.read_text())
        for name in ("nano-q3", "nano-q4-gguf"):
            model = models[name]
            if not re.search(r"/resolve/[0-9a-f]{40}$", model["source"]):
                raise ValueError(f"Unpinned model {name}")
            if not model["files"] or any(not re.fullmatch("[0-9a-f]{64}", d) for d in model["files"].values()):
                raise ValueError(f"Invalid model checksums for {name}")
        info["models"] = {name: models[name] for name in ("apple-speech", "nano-q3", "nano-q4-gguf")
                          if name == "nano-q4-gguf" or triple == "aarch64-apple-darwin"}
    return info


def write_metadata(directory, info, files):
    if not files or len(set(files)) != len(files) or any(Path(f).name != f for f in files):
        raise ValueError("Provide unique filenames from the output directory")
    stem = f"cadence-{info['product']}-{info['version']}-{info['target']}"
    meta = directory / (stem + ".build.json")
    hashes = {f: sha256(directory / f) for f in files}
    meta.write_text(json.dumps({**info, "assets": hashes}, indent=2, sort_keys=True) + "\n")
    hashes[meta.name] = sha256(meta)
    (directory / (stem + ".sha256")).write_bytes(
        "".join(f"{digest}  {name}\n" for name, digest in hashes.items()).encode()
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("product", choices=["desktop", "mcp", "check-bundle"])
    parser.add_argument("directory", type=Path)
    parser.add_argument("files", nargs="+")
    args = parser.parse_args()
    if args.product == "check-bundle":
        check_bundle(args.directory, ROOT / "models.toml", args.files[0])
    else:
        write_metadata(args.directory, provenance(args.product), args.files)
