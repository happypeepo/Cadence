import files from '../public/runtime/assets.json' with { type: 'json' }
import q3 from '../public/runtime/q3/model.json' with { type: 'json' }

// WebGPU runs the Q3 checkpoint. WASM runs the Q4 ONNX files. Both share the tokenizer and turn models.
export function assetsFor(backend) {
  if (backend !== 'webgpu') return files
  const shared = Object.entries(files).filter(([name]) => !/^(en|de)coder\.onnx/.test(name))
  return { ...Object.fromEntries(shared), 'model.safetensors': q3 }
}
export const sizeFor = (backend) => Object.values(assetsFor(backend)).reduce((sum, a) => sum + a.size, 0)

// Bytes of a backend's files present in Cache Storage, given the cached URLs. Q3 is cached in chunks.
export function cachedSize(backend, urls) {
  const has = (hash) => urls.some((url) => url.endsWith(hash))
  return Object.values(assetsFor(backend)).reduce((sum, a) => {
    if (!a.chunks) return sum + (has(a.sha256) ? a.size : 0)
    return a.chunks.reduce((n, hash, i) => n + (has(hash) ? Math.min(a.chunk, a.size - i * a.chunk) : 0), sum)
  }, 0)
}
