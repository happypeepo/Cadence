"""Model memory footprint, one fresh process per variant: uv run python -m bench.memory [variant ...]

Measures current RSS (not the process peak) before loading and after load plus one warm-up transcription,
and the Metal peak over the same span. Writes results/<variant>/memory.json. Variants come from meta.json.
"""

import json
import subprocess
import sys

from bench.common import RESULTS


def measure(family, model):
    import mlx.core as mx
    import psutil

    from bench.common import load_fleurs
    from bench.run_mlx import transcribe
    from mlx_audio.stt import load

    clip = load_fleurs("en", 1)[0]["audio"]  # every family supports English
    proc = psutil.Process()
    before = proc.memory_info().rss
    mx.reset_peak_memory()
    m = load(model)
    transcribe(m, family, clip, "en")
    return {"rss_model_bytes": proc.memory_info().rss - before, "metal_peak_bytes": mx.get_peak_memory(),
            "metal_active_bytes": mx.get_active_memory()}


def main():
    if len(sys.argv) == 4 and sys.argv[1] == "--child":
        print(json.dumps(measure(sys.argv[2], sys.argv[3])))
        return
    wanted = set(sys.argv[1:])
    for meta_path in sorted(RESULTS.glob("*/meta.json")):
        meta = json.loads(meta_path.read_text())
        if wanted and meta["variant"] not in wanted:
            continue
        out = subprocess.run([sys.executable, "-m", "bench.memory", "--child", meta["family"], meta["model"]],
                             capture_output=True, text=True, check=True)
        result = json.loads(out.stdout.strip().splitlines()[-1])
        (meta_path.parent / "memory.json").write_text(json.dumps(result, indent=2))
        print(meta["variant"], {k: round(v / 2**20) for k, v in result.items()}, "MB", flush=True)


if __name__ == "__main__":
    main()
