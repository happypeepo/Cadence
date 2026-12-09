"""Reference fixtures for the Rust Nano runtime (docs/plan.md, "Rust runtime for Nano q4").

uv run python -m bench.nano_fixtures [--out fixtures/nano-q4]

Mirrors mlx-audio's cohere_asr_v2 generate() step by step for single-chunk clips (< 35 s) and saves each
stage, so the Rust port can be checked stage by stage:
  weights.json                 name -> [shape, dtype] of every parameter as mlx-audio loads it
  <clip>.safetensors           waveform (normalized), features_f32 (frontend output), features (bf16, encoder input), lengths, encoded, valid, memory (float32), tokens
  clips.json                   per clip: language, prompt token ids, text, reference transcript
"""

import argparse
import json
from pathlib import Path

import mlx.core as mx
from mlx.utils import tree_flatten

from bench.common import ROOT, TRANSCRIPT_MODE, load_fleurs

CLIPS = [("en", 0), ("en", 1), ("de", 0), ("ja", 0), ("ar", 0)]


def stages(model, audio, language):
    waveform = model._frontend._normalize_waveform(mx.array(audio, dtype=mx.float32))
    assert len(waveform) < 35 * model.sample_rate, "fixtures cover single-chunk clips only"
    prompt = model.prompt_tokens(language, TRANSCRIPT_MODE)
    features, lengths = model._frontend([waveform])
    features_f32 = features
    features = features.astype(model.model["encoder"].subsampler.layers[0].weight.dtype)
    encoded, valid, _ = model.encode(features, lengths)
    memory = model.model["decoder"].proj(encoded)
    cache, ids, tokens = model.make_cache(), mx.array([prompt]), []
    for _ in range(1024):
        logits = model.decode(ids, memory, valid, cache)
        token = int(mx.argmax(logits[:, -1], axis=-1).item())
        if token == model.config.eos_token_id:
            break
        tokens.append(token)
        ids = mx.array([[token]])
    text = model._tokenizer.decode(tokens, skip_special_tokens=True).strip()
    arrays = {"waveform": waveform, "features_f32": features_f32, "features": features, "lengths": lengths, "encoded": encoded,
              "valid": valid, "memory": memory, "tokens": mx.array(tokens, dtype=mx.int32)}
    # float32 so any reader can compare without bf16 support; the values are the bf16 ones, widened.
    arrays = {k: (v.astype(mx.float32) if v.dtype in (mx.bfloat16, mx.float16) else v) for k, v in arrays.items()}
    return arrays, [int(t) for t in prompt], text


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", default=str(ROOT / "models" / "nano-q4"))
    ap.add_argument("--out", type=Path, default=ROOT / "fixtures" / "nano-q4")
    a = ap.parse_args()

    from mlx_audio.stt import load
    model = load(a.model)
    a.out.mkdir(parents=True, exist_ok=True)

    weights = {k: [list(v.shape), str(v.dtype).removeprefix("mlx.core.")] for k, v in tree_flatten(model.parameters())}
    (a.out / "weights.json").write_text(json.dumps(weights, indent=1))

    clips = {}
    for lang, i in CLIPS:
        c = load_fleurs(lang, i + 1)[i]
        arrays, prompt, text = stages(model, c["audio"], lang)
        expected = model.generate(c["audio"], language=lang, transcript_mode=TRANSCRIPT_MODE).text.strip()
        assert text == expected, f"fixture path diverged from generate(): {text!r} != {expected!r}"
        name = f"{lang}-{i}"
        mx.save_safetensors(str(a.out / f"{name}.safetensors"), arrays)
        clips[name] = {"language": lang, "fleurs_id": c["id"], "prompt": prompt, "text": text, "reference": c["ref"],
                       "shapes": {k: list(v.shape) for k, v in arrays.items()}}
        print(name, {k: list(v.shape) for k, v in arrays.items()}, repr(text[:60]), flush=True)
    (a.out / "clips.json").write_text(json.dumps(clips, indent=1, ensure_ascii=False))
    print(len(weights), "weights;", len(clips), "clips ->", a.out)


if __name__ == "__main__":
    main()
