// Writes the per-chunk hashes the browser checks while streaming: node scripts/chunks.mjs path/to/model.safetensors
import { readFileSync, writeFileSync } from 'node:fs'
import { createHash } from 'node:crypto'
const sha256 = '26eb9715c85af4138a426fa08010ba0635a18ed835710568f6d6b343d5daa598' // as in models.toml
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex')
const file = readFileSync(process.argv[2])
if (hash(file) !== sha256) throw Error('This is not the pinned Q3 checkpoint')
const chunk = 8 * 1024 * 1024
const chunks = Array.from({ length: Math.ceil(file.length / chunk) }, (_, i) =>
  hash(file.subarray(i * chunk, (i + 1) * chunk)),
)
const url =
  'https://huggingface.co/happypeepo/cohere-transcribe-2.0-nano-3bit/resolve/bdc45fc5e4f804eee15b4202ae0f999e11333f8d/model.safetensors'
writeFileSync(
  'public/runtime/q3/model.json',
  JSON.stringify({ url, size: file.length, sha256, chunk, chunks }, null, 2) + '\n',
)
