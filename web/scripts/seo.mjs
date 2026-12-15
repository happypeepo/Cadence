import { writeFileSync, readFileSync } from 'node:fs'
import { pages } from '../lib/site.mjs'
import config from '../next.config.mjs'

const base = config.env.NEXT_PUBLIC_SITE_URL
const routes = Object.keys(pages).map((k) => (k === '/' ? '/' : k + '/'))
const llms = readFileSync('public/llms.txt', 'utf8')
writeFileSync('out/llms.txt', llms.replaceAll('](/', '](' + base + '/'))
writeFileSync(
  'out/robots.txt',
  'User-agent: *\nAllow: /\n' + (base ? 'Sitemap: ' + base + '/sitemap.xml\n' : ''),
)
if (base) {
  const urls = routes.map((route) => '  <url><loc>' + base + route + '</loc></url>').join('\n')
  writeFileSync(
    'out/sitemap.xml',
    '<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n' +
      urls +
      '\n</urlset>\n',
  )
}
