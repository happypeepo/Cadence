import { mkdirSync, copyFileSync } from 'node:fs'
mkdirSync('public/ort', { recursive: true })
for (const file of [
  'ort.webgpu.min.mjs',
  'ort-wasm-simd-threaded.asyncify.mjs',
  'ort-wasm-simd-threaded.asyncify.wasm',
]) {
  copyFileSync('node_modules/onnxruntime-web/dist/' + file, 'public/ort/' + file)
}
