// UI check: `node proposals/check.mjs [slug ...]` while `npm run proposals` is running.
// Overflow and tap targets at three widths, WCAG A and AA, frame time and console errors on every page.
import { chromium } from '@playwright/test'
import AxeBuilder from '@axe-core/playwright'
import assert from 'node:assert/strict'

const base = process.env.PROBE_URL || 'http://localhost:4830'
const slugs = ['threshold']
const wanted = process.argv.slice(2)
const browser = await chromium.launch({ channel: 'chromium' })
const context = await browser.newContext({ viewport: { width: 1440, height: 900 } })
let failed = 0
const check = async (name, run) => {
  try {
    console.log('ok   ' + name + ((await run()) || ''))
  } catch (e) {
    failed++
    console.log('FAIL ' + name + ': ' + e.message.split('\n').slice(0, 6).join(' '))
  }
}
const frames = (page) => page.evaluate(() => new Promise((done) => {
  const gaps = []
  let last = performance.now()
  const tick = (now) => {
    gaps.push(now - last)
    last = now
    gaps.length < 120 ? requestAnimationFrame(tick) : done(gaps.sort((a, b) => a - b))
  }
  requestAnimationFrame(tick)
}))
for (const slug of wanted.length ? wanted : slugs) {
  const page = await context.newPage(), errors = []
  page.on('pageerror', (e) => errors.push(e.message))
  page.on('console', (m) => m.type() === 'error' && errors.push(m.text().slice(0, 200)))
  for (const sub of ['', 'try/', 'numbers/']) {
    await page.goto(`${base}/${slug}/${sub}`)
    await page.waitForTimeout(1500)
    for (const [w, h] of [[1440, 900], [820, 1100], [390, 844]]) {
      await page.setViewportSize({ width: w, height: h })
      await page.waitForTimeout(250)
      await check(`${slug}/${sub} fits ${w}`, async () => assert.ok((await page.evaluate(() => document.documentElement.scrollWidth)) <= w, 'scrolls sideways'))
      await check(`${slug}/${sub} targets ${w}`, async () => {
        const small = await page.evaluate(() => [...document.querySelectorAll('main button, main select, header a, main label:has(input)')].filter((e) => { const r = e.getBoundingClientRect(); return r.width && !e.closest('svg') && r.height < 43 }).map((e) => e.textContent.trim().slice(0, 24) + ' ' + Math.round(e.getBoundingClientRect().height)))
        assert.equal(small.length, 0, small.slice(0, 6).join(', '))
      })
    }
    await page.setViewportSize({ width: 1440, height: 900 })
    await check(`${slug}/${sub} accessibility`, async () => {
      // Walk the page first, so anything revealed on scroll is in its final state.
      await page.evaluate(async () => { for (let y = 0; y < document.body.scrollHeight; y += 500) { scrollTo({ top: y, behavior: 'instant' }); await new Promise((r) => setTimeout(r, 40)) } scrollTo({ top: 0, behavior: 'instant' }) })
      await page.waitForTimeout(1600)
      const { violations } = await new AxeBuilder({ page }).withTags(['wcag2a', 'wcag2aa']).analyze()
      assert.equal(violations.length, 0, violations.map((v) => v.id + ' x' + v.nodes.length + ' ' + v.nodes.slice(0, 3).map((n) => n.target).join(' | ') + ' ' + (v.nodes[0].any[0]?.message || '')).join('; '))
    })
    await check(`${slug}/${sub} frame time`, async () => {
      const g = await frames(page)
      return `: median ${g[60].toFixed(1)} ms, 95th ${g[114].toFixed(1)} ms`
    })
  }
  await check(`${slug} clean console`, async () => assert.deepEqual(errors, []))
  await page.close()
}
await browser.close()
console.log(failed ? failed + ' failed' : 'All passed')
process.exitCode = failed ? 1 : 0
