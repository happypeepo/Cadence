import { test, expect } from '@playwright/test'
import { createServer } from 'node:http'
import { existsSync, readFileSync } from 'node:fs'
import { extname } from 'node:path'

// Serves the built site as two releases whose workers only report their version.
let server, release, origin
const types = { '.html': 'text/html', '.js': 'text/javascript', '.mjs': 'text/javascript', '.css': 'text/css', '.json': 'application/json', '.wasm': 'application/wasm' }
test.beforeEach(async () => {
  release = 'old'
  server = createServer((req, res) => {
    const path = new URL(req.url, 'http://localhost').pathname
    const file = 'out' + path + (path.endsWith('/') ? 'index.html' : '')
    if (!existsSync(file)) return res.writeHead(404).end()
    let body = readFileSync(file)
    if (path === '/sw.js') body = `// ${release}\n` + String(body).replace("runtimeCache='", `runtimeCache='cadence-runtime-${release}-`)
    if (path === '/runtime/worker.js') body = `postMessage({ error: '${release} runtime' })`
    res.setHeader('content-type', types[extname(file)] || 'application/octet-stream')
    res.setHeader('cache-control', 'no-cache')
    // A slow install keeps the old service worker in charge while the new page is already usable.
    setTimeout(() => res.end(body), release === 'new' && path === '/note.wav' ? 1500 : 0)
  })
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  origin = `http://127.0.0.1:${server.address().port}`
})
test.afterEach(() => {
  server.closeAllConnections()
  server.close()
})

test('loading right after a release uses the new runtime', async ({ page }) => {
  const load = page.getByRole('button', { name: /Load cached model|Download & load/ })
  const alert = page.locator('.model [role=alert]')
  await page.goto(origin + '/playground/')
  await page.waitForFunction(() => navigator.serviceWorker.controller)
  await load.click()
  await expect(alert).toContainText('old runtime')
  release = 'new'
  await page.goto(origin + '/playground/')
  await load.click()
  await expect(alert).toContainText('runtime', { timeout: 15000 })
  await expect(alert).toContainText('new runtime')
})

test('the runtime asks an outdated page to reload', async ({ page }) => {
  await page.goto('/404.html')
  const message = await page.evaluate(async () => {
    const { load } = await import('/runtime/engine.js')
    return load('webgpu', {}).then(() => 'loaded', (e) => e.message)
  })
  expect(message).toContain('Reload the page')
})
