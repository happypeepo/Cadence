// Build a versioned manifest from the actual static Next export, including hashed chunks.
import { readdirSync, readFileSync, writeFileSync } from 'node:fs'
import { sep } from 'node:path'
import { createHash } from 'node:crypto'
const files = readdirSync('out', { recursive: true, withFileTypes: true })
  .filter((f) => f.isFile())
  .map((f) => f.parentPath.split(sep).join('/') + '/' + f.name)
const hash = createHash('sha256')
const runtimeHash = createHash('sha256')
const urls = []
for (const file of files.sort()) {
  if (file.includes('/ort/') || file.includes('/runtime/')) {
    runtimeHash.update(readFileSync(file))
    continue
  }
  if (
    file.startsWith('out/404') ||
    file.endsWith('.map') ||
    file.endsWith('sw.js') ||
    file.endsWith('preview.png')
  )
    continue
  hash.update(readFileSync(file))
  urls.push(file.slice(3).replace(/index\.html$/, ''))
}
writeFileSync(
  'out/sw.js',
  "const shell='cadence-shell-" +
    hash.digest('hex').slice(0, 16) +
    "', runtimeCache='cadence-runtime-" +
    runtimeHash.digest('hex').slice(0, 16) +
    "', urls=" +
    JSON.stringify(urls) +
    ';\n' +
    readFileSync('scripts/service-worker.js', 'utf8'),
)
