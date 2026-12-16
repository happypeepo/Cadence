import { chromium, expect } from '@playwright/test'
import path from 'node:path'

const context = await chromium.launchPersistentContext(process.env.PROBE_PROFILE || '', {
  channel: 'chromium',
  headless: true,
  permissions: ['microphone'],
  args: [
    '--use-fake-device-for-media-stream',
    '--use-fake-ui-for-media-stream',
    '--use-file-for-fake-audio-capture=' + path.resolve('public/note.wav'),
  ],
})
const page = await context.newPage()
const errors = []
page.on('console', (m) => {
  if (m.type() === 'error') console.log(m.text().slice(0, 900))
})
page.on('pageerror', (e) => {
  errors.push(e.message)
  console.error(e.message)
})
page.on('request', (r) => {
  if (r.method() !== 'GET') errors.push(r.method() + ' ' + r.url())
})
const button = (name) => page.getByRole('button', { name, exact: true })
const load = async () => {
  await page.getByRole('button', { name: /Load cached model|Download & load/ }).click()
  await expect(page.locator('.status')).toHaveText('Ready', { timeout: 180000 })
}
try {
  await page.goto((process.env.PROBE_URL || 'http://localhost:4821') + '/lab/')
  await page.evaluate(async () => {
    const registration = await navigator.serviceWorker.ready
    await registration.update()
    if (!navigator.serviceWorker.controller || registration.installing || registration.waiting) {
      await new Promise((resolve) =>
        navigator.serviceWorker.addEventListener('controllerchange', resolve, { once: true }),
      )
    }
  })
  await page.getByLabel('Inference backend').selectOption('webgpu')
  await load()
  await button('Run benchmark').click()
  await expect(page.locator('.run')).toContainText('0% WER', { timeout: 10000 })
  console.log('Lab passed')
  await page.getByRole('link', { name: 'Playground' }).click()
  if ((await page.locator('.status').textContent()) !== 'Ready') await load()
  await page.getByText('Dictionary, snippets & commands').click()
  await page.getByPlaceholder('get hub => GitHub').fill('design review => planning session')
  await page.getByText('Local history ·').click()
  await page.getByLabel(/Save the last/).check()
  if (await button('Clear').isEnabled()) await button('Clear').click()
  await page.locator('input[type=file]').setInputFiles('public/note.wav')
  await expect(page.getByLabel('Transcript', { exact: true })).toHaveValue(/planning session/, {
    timeout: 10000,
  })
  await expect(page.getByText(/Local history · [1-9]/)).toBeVisible()
  console.log('File and dictionary passed')
  if (await button('Clear').isEnabled()) await button('Clear').click()
  await button('Record').click()
  await expect(page.getByText(/recording · mic/)).toBeVisible()
  await page.waitForTimeout(4900)
  await button('Stop').click()
  await expect(page.getByText(/idle · mic/)).toBeVisible({ timeout: 20000 })
  await expect(page.getByLabel('Transcript', { exact: true })).toHaveValue(/planning session/)
  console.log('Mic passed')
  await button('Clear history').click()
  await page.getByLabel(/Save the last/).uncheck()
  await page.getByPlaceholder('get hub => GitHub').fill('')
  await context.setOffline(true)
  for (const backend of ['wasm', 'webgpu']) {
    await page.reload()
    await page.getByLabel('Inference backend').selectOption(backend)
    await load()
    await page.locator('input[type=file]').setInputFiles('public/note.wav')
    await expect(page.getByLabel('Transcript', { exact: true })).toHaveValue(/design review/, { timeout: 10000 })
    console.log('Offline ' + backend + ' passed')
  }
  expect(errors).toEqual([])
} catch (e) {
  console.log((await page.locator('body').innerText()).slice(0, 1200))
  throw e
} finally {
  await context.close()
}
