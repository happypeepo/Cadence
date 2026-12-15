import pathlib

import gguf
import numpy as np

d = pathlib.Path("target/gguf-q3")
(d / "public").mkdir(exist_ok=True)
src = d / "cohere-transcribe-2.0-nano-Q3_K_M.gguf"
out = d / "public" / "nano-Q3_K_M-text.gguf"
r = gguf.GGUFReader(src)
w = gguf.GGUFWriter(str(out), "cohere_v2")
for k, f in r.fields.items():
    if k.startswith("GGUF.") or k == "general.architecture":
        continue
    val = (
        False
        if k in ("stt.capability.timestamps", "stt.capability.word_timestamps")
        else f.contents()
    )
    w.add_key_value(k, val, *f.types)
keep = [t for t in r.tensors if not t.name.startswith("ts.")]
for t in keep:
    w.add_tensor(t.name, t.data, raw_dtype=t.tensor_type)
w.write_header_to_file()
w.write_kv_data_to_file()
w.write_tensors_to_file()
w.close()
x = gguf.GGUFReader(out)
assert len(x.tensors) == len(keep)
for a, b in zip(x.tensors, keep):
    assert (
        a.name == b.name
        and a.tensor_type == b.tensor_type
        and np.array_equal(a.data, b.data)
    )
print(len(keep), out.stat().st_size)
