// After the build: what search and answer engines read, and the settings Vercel needs to serve out/ as it is.
import { readFileSync, writeFileSync } from 'node:fs'
import config from './next.config.mjs'
import { pages } from './shared/pages.mjs'

const out = new URL('out/', import.meta.url), site = config.env.NEXT_PUBLIC_SITE_URL
const put = (name, data) => writeFileSync(new URL(name, out), data)
put('robots.txt', `User-agent: *\nAllow: /\n\nSitemap: ${site}/sitemap.xml\n`)
put('sitemap.xml', `<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n${Object.keys(pages).map((p) => `  <url><loc>${site}${p}</loc></url>`).join('\n')}\n</urlset>\n`)

// The questions come from the built page, so llms.txt can't drift from what people see.
const data = JSON.parse(readFileSync(new URL('index.html', out), 'utf8').match(/<script type="application\/ld\+json"[^>]*>(.*?)<\/script>/s)[1])
const { mainEntity } = data['@graph'].find((g) => g['@type'] === 'FAQPage')
const repo = data['@graph'].find((g) => g['@type'] === 'SoftwareApplication').sameAs
put('llms.txt', `# Cadence

> ${pages['/'][1]}

## Pages

${Object.entries(pages).map(([p, [title, about]]) => `- [${title}](${site}${p}): ${about}`).join('\n')}

## Questions

${mainEntity.map((q) => `### ${q.name}\n\n${q.acceptedAnswer.text}`).join('\n\n')}

## Project

- [Source code](${repo})
- [Releases and downloads](${repo}/releases)
- [Test results](${repo}/blob/main/results/public_bench.json)
- [License](${repo}/blob/main/LICENSE)
`)

const { headers, ...vercel } = JSON.parse(readFileSync(new URL('../vercel.json', import.meta.url)))
put('vercel.json', JSON.stringify({
  ...vercel, buildCommand: '', installCommand: '', outputDirectory: '.',
  headers: headers.filter((h) => h.source !== '/sw.js'),
  redirects: [['', '/'], ['/numbers', '/performance/'], ['/try', '/try/']].map(([from, to]) => ({ source: '/threshold' + from + '/', destination: to, permanent: true })),
}, null, 2))

// Rust leaves the builder's home folder in the binary. Same length, so nothing moves.
const wasm = new URL('runtime/cadence_bg.wasm', out)
writeFileSync(wasm, Buffer.from(readFileSync(wasm, 'latin1').replace(/\/(Users|home)\/([^/\0]+)\//g, (_, dir, name) => `/${dir}/${'x'.repeat(name.length)}/`), 'latin1'))
