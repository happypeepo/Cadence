import { test, expect } from '@playwright/test'
import AxeBuilder from '@axe-core/playwright'

test('static pages fit and load without weights or errors', async ({ page, browserName }) => {
  const errors = [],
    heavy = []
  page.on('pageerror', (e) => errors.push(e.message))
  page.on('request', (r) => {
    if (/huggingface|\.wasm|ort\.webgpu/.test(r.url())) heavy.push(r.url())
  })
  for (const path of ['/', '/playground/', '/lab/', '/benchmarks/', '/compare/', '/downloads/', '/docs/']) {
    await page.goto(path)
    await expect(page.locator('h1')).toBeVisible()
    for (const width of [1366, 768, 375]) {
      await page.setViewportSize({ width, height: 840 })
      expect(await page.evaluate(() => document.body.scrollWidth), path).toBeLessThanOrEqual(width)
    }
    if (browserName === 'chromium') {
      const results = await new AxeBuilder({ page }).withTags(['wcag2a', 'wcag2aa', 'wcag21aa']).analyze()
      expect
        .soft(
          results.violations.map((v) => [v.id, v.nodes.slice(0, 3).map((n) => n.target)]),
          path,
        )
        .toEqual([])
    }
  }
  expect(errors).toEqual([])
  expect(heavy).toEqual([])
})

test('player, navigation and benchmark controls', async ({ page }) => {
  const errors = []
  page.on('pageerror', (e) => errors.push(e.message))
  await page.goto('/')
  await page.getByRole('button', { name: 'Play sample' }).click()
  await expect(page.getByRole('button', { name: 'Pause sample' })).toBeVisible()
  await page.getByRole('button', { name: 'Pause sample' }).click()
  await page.getByLabel('Sample', { exact: true }).selectOption('code')
  await expect(page.locator('.prompt')).toContainText('pull request')
  await page.getByRole('link', { name: 'Benchmarks' }).click()
  for (const name of ['Languages', 'Models', 'Browser', 'Runtime', 'Pipeline', 'Compare', 'English']) {
    await page.getByRole('button', { name, exact: true }).click()
    await expect(page.locator('main .panel').first()).toBeVisible()
    if (name === 'Languages') {
      for (const label of ['Quantization', 'Reference parity', 'Matched models'])
        await page.getByLabel('Study').selectOption(label)
    }
  }
  expect(errors).toEqual([])
})

test('permission-free keyboard path and release snapshot', async ({ page }) => {
  await page.route('https://api.github.com/**', (r) => r.abort())
  await page.goto('/downloads/')
  await expect(page.locator('main')).toContainText('Bundled release snapshot')
  await expect(page.getByRole('link', { name: /^(macOS|Windows|Linux) · / })).toHaveCount(3)
  await page.goto('/playground/')
  await page.getByLabel('Transcript', { exact: true }).fill('offline note')
  await page.getByRole('button', { name: 'Clear', exact: true }).click()
  await expect(page.getByLabel('Transcript', { exact: true })).toHaveValue('')
  await page.getByText('Dictionary, snippets & commands').click()
  await page.getByPlaceholder('get hub => GitHub').fill('cad dents => Cadence')
  await page.reload()
  await expect(page.getByPlaceholder('get hub => GitHub')).toHaveValue('cad dents => Cadence')
})

test('desktop downloads, crawlable comparison and machine-readable metadata', async ({ page, request }) => {
  await page.route('https://api.github.com/**', (r) => r.abort())
  await page.goto('/')
  for (const [name, suffix] of [
    ['macOS', 'aarch64.dmg'],
    ['Windows', 'setup.exe'],
    ['Linux', 'amd64.deb'],
  ]) {
    const link = page.getByRole('link', { name: 'Download for ' + name })
    await expect(link).toBeVisible()
    expect((await link.getAttribute('href')).endsWith(suffix)).toBeTruthy()
  }
  const graph = JSON.parse(await page.locator('script[type="application/ld+json"]').textContent())['@graph']
  expect(graph.find((t) => t['@type'] === 'FAQPage').mainEntity.length).toEqual(
    await page.locator('.faq details').count(),
  )
  expect(await (await request.get('/llms.txt')).text()).toContain('/compare/')
  expect(await (await request.get('/sitemap.xml')).text()).toContain('/compare/</loc>')
  const html = await (await request.get('/compare/')).text()
  for (const product of ['Wispr Flow', 'Superwhisper', 'Handy', 'BetterWispr']) expect(html).toContain(product)
})
