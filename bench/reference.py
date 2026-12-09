"""Transcribe FLEURS with the PyTorch reference of Cohere Transcribe 2.0 Nano.

uv run python -m bench.reference --n 50 [--device cpu|mps] [--langs en fr]
Writes results/reference/<lang>.jsonl.
"""

import argparse
import time

from bench.common import LANGS, RESULTS, TRANSCRIPT_MODE, error_rate, load_fleurs, write_jsonl

MODEL = "CohereLabs/cohere-transcribe-2.0-nano"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--n", type=int, default=50)
    ap.add_argument("--device", default="cpu", choices=["cpu", "mps"])
    ap.add_argument("--langs", nargs="*", default=LANGS)
    args = ap.parse_args()

    import torch
    from transformers import AutoProcessor, CohereAsrV2ForConditionalGeneration

    # fp32 on CPU is the parity baseline; fp16 on MPS is faster but looser.
    dtype = torch.float32 if args.device == "cpu" else torch.float16
    processor = AutoProcessor.from_pretrained(MODEL)
    model = CohereAsrV2ForConditionalGeneration.from_pretrained(MODEL, dtype=dtype).to(args.device).eval()

    for lang in args.langs:
        rows = []
        for c in load_fleurs(lang, args.n):
            t = time.perf_counter()
            inputs = processor.apply_transcription_request(c["audio"], language=lang, transcript_mode=TRANSCRIPT_MODE)
            chunk_index = inputs.pop("audio_chunk_index")
            inputs = inputs.to(args.device)
            if "input_features" in inputs:
                inputs["input_features"] = inputs["input_features"].to(dtype)
            with torch.inference_mode():
                out = model.generate(**inputs, do_sample=False, max_new_tokens=1024)
            hyp = processor.decode(out, skip_special_tokens=True, audio_chunk_index=chunk_index)
            hyp = hyp[0] if isinstance(hyp, list) else hyp
            rows.append({"id": c["id"], "lang": lang, "latency": time.perf_counter() - t, "ref": c["ref"], "hyp": hyp.strip()})
        write_jsonl(RESULTS / "reference" / f"{lang}.jsonl", rows)
        print(f"reference {lang}: err={error_rate(rows, lang):.4f} n={len(rows)}", flush=True)


if __name__ == "__main__":
    main()
