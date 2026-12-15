"""Build Nano reference GGUF from original BF16 weights, with the pinned desktop front end and tokenizer."""
import hashlib
from pathlib import Path
import runpy
import sys

import gguf
import numpy as np
import torch
from safetensors import safe_open

def check(path, digest):
    with path.open("rb") as f:
        if hashlib.file_digest(f, "sha256").hexdigest() != digest:
            raise ValueError(f"Unexpected source bytes in {path}")

def convert(repo, source, template, output):
    weights = source / "model.safetensors"
    check(weights, "4b59b6cec716eb988ac7e2e519293d42c5ddd6c615f58914849508f6d2bedc14")
    check(template, "96685bb54510d43e6cd7c729d02931a232466721cc4de3cec5d5d4f3438bcf81")
    sys.path.insert(0, str(repo / "scripts"))
    cv = runpy.run_path(str(repo / "scripts/convert-cohere_v2.py"))
    mapping = cv["tensor_map"](cv["read_hparams"](source))
    ref = gguf.GGUFReader(template)
    writer = cv["gguf_writer"](str(output), "cohere_v2")
    for key, field in ref.fields.items():
        if key.startswith("GGUF.") or key == "general.architecture":
            continue
        value = field.contents()
        if key == "general.file_type":
            value = int(gguf.LlamaFileType.MOSTLY_BF16)
        writer.add_key_value(key, value, *field.types)
    torch.set_num_threads(4)
    with safe_open(str(weights), framework="pt") as tensors:
        if len(mapping)+2 != len(ref.tensors):
            raise ValueError("Tensor count mismatch")
        for (src, dst, transform, shape), expected in zip(mapping, ref.tensors):
            t = tensors.get_tensor(src)
            if t.dtype != torch.bfloat16 or tuple(t.shape) != shape or dst != expected.name:
                raise ValueError(src)
            arr = t.float().numpy()
            arr = np.ascontiguousarray(transform(arr) if transform else arr, dtype=np.float32)
            if tuple(arr.shape[::-1]) != tuple(expected.shape):
                raise ValueError(dst)
            data, kind = cv["encode_for_gguf"](arr, cv["storage_type"](dst, arr))
            writer.add_tensor(dst, data, raw_dtype=kind)
    for t in ref.tensors[-2:]:
        if t.name not in ("frontend.mel_filterbank", "frontend.window") or t.tensor_type != gguf.GGMLQuantizationType.F32:
            raise ValueError(t.name)
        writer.add_tensor(t.name,t.data)
    writer.write_header_to_file()
    writer.write_kv_data_to_file()
    writer.write_tensors_to_file()
    writer.close()

if __name__ == "__main__":
    convert(*map(Path,sys.argv[1:]))
