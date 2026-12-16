// Run against the static export. Downloads and verifies both browser models.
import { chromium } from 'playwright'
import { writeFileSync } from 'node:fs'
import { assetsFor } from '../lib/assets.mjs'
import { score } from '../lib/measure.mjs'
import samples from '../lib/samples.json' with { type: 'json' }
import { cpus, totalmem, release } from 'node:os'
const context = await chromium.launchPersistentContext(process.env.PROBE_PROFILE || '', {
  channel: 'chromium',
  headless: true,
})
try {
  const page = await context.newPage()
  await page.goto(process.env.PROBE_URL || 'http://localhost:4821/playground/')
  const data = {
    cpu: cpus()[0].model,
    ram: totalmem(),
    os: release(),
    ua: await page.evaluate(() => navigator.userAgent),
    runs: [],
  }
  for (const backend of ['wasm', 'webgpu']) {
    const run = await page.evaluate(async ({ backend, assets }) => {
      const audio = await new OfflineAudioContext(1, 1, 16000).decodeAudioData(
        await (await fetch('/note.wav')).arrayBuffer(),
      )
      const worker = new Worker('/runtime/worker.js', { type: 'module' })
      const clips = []
      let initMs, start
      function next() {
        start = performance.now()
        worker.postMessage({
          type: 'start',
          rate: 16000,
          lang: 'en',
          mode: 'verbatim',
          rules: {},
          start: Date.now(),
        })
        worker.postMessage({ type: 'pcm', audio: audio.getChannelData(0) })
        worker.postMessage({ type: 'stop' })
      }
      return new Promise((resolve, reject) => {
        worker.onerror = (e) => reject(Error(e.message))
        worker.onmessage = ({ data: d }) => {
          if (d.error) reject(Error(d.error))
          if (d.phase === 'Ready') {
            initMs = d.initMs
            next()
          }
          if (d.done) {
            clips.push({ ...d.timing, text: d.transcript, wall: performance.now() - start })
            if (clips.length === 11) {
              worker.terminate()
              resolve({ backend, initMs, clips })
            } else next()
          }
        }
        worker.postMessage({ type: 'load', assets, backend })
      })
    }, { backend, assets: assetsFor(backend) })
    for (const clip of run.clips) clip.wer = score(samples[0].text, clip.text, clip.wall).wer
    data.runs.push(run)
    console.log(backend, run.initMs, run.clips[0])
  }
  writeFileSync('public/browser.json', JSON.stringify(data, null, 2) + '\n')
} finally {
  await context.close()
}
