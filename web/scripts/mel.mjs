// Writes the browser's own log-mel features for every <clip>.f32 (mono 16 kHz) in a directory, as <clip>.mel.
import { readdirSync, readFileSync, writeFileSync } from 'node:fs'
import { initSync, features } from '../public/runtime/cadence.js'
initSync({ module: readFileSync(new URL('../public/runtime/cadence_bg.wasm', import.meta.url)) })
const dir = process.argv[2]
for (const name of readdirSync(dir).filter((n) => n.endsWith('.f32'))) {
  const bytes = new Uint8Array(readFileSync(dir + '/' + name))
  writeFileSync(dir + '/' + name.replace(/f32$/, 'mel'), features(new Float32Array(bytes.buffer)))
}
