import { rmSync, mkdirSync, copyFileSync } from 'node:fs'
rmSync('public/ort', { recursive: true, force: true })
mkdirSync('public/ort', { recursive: true })
for (const file of ['ort.wasm.min.mjs', 'ort-wasm-simd-threaded.mjs', 'ort-wasm-simd-threaded.wasm']) {
  copyFileSync('node_modules/onnxruntime-web/dist/' + file, 'public/ort/' + file)
}
