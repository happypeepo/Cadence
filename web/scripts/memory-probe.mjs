// Incremental renderer + GPU process memory and latency of one backend, against the static export (macOS only).
// PROBE_URL=http://localhost:4821 node scripts/memory-probe.mjs <webgpu|wasm>
import { chromium } from 'playwright'
import { spawn } from 'node:child_process'
import { createInterface } from 'node:readline'

import { assetsFor } from '../lib/assets.mjs'

const backend = process.argv[2]
const runs = 11
// phys_footprint is what Activity Monitor calls Memory. It includes Metal buffers.
const sampler = `
import ctypes, sys, time
class U(ctypes.Structure):
    _fields_ = [("uuid", ctypes.c_uint8 * 16)] + [(f, ctypes.c_uint64) for f in ("a b c d e f g foot i j".split())]
lib = ctypes.CDLL("/usr/lib/libSystem.B.dylib")
def foot(pid):
    u = U()
    return u.foot if lib.proc_pid_rusage(pid, 0, ctypes.byref(u)) == 0 else 0
while True:
    print(sum(foot(int(p)) for p in sys.argv[1:]), flush=True)
    time.sleep(0.1)
`
const median = (v) => v.toSorted((a, b) => a - b)[Math.floor(v.length / 2)]
const context = await chromium.launchPersistentContext(process.env.PROBE_PROFILE || '', {
  channel: 'chromium',
  headless: true,
})
let child
try {
  const page = await context.newPage()
  await page.goto((process.env.PROBE_URL || 'http://localhost:4821') + '/playground/')
  // An adapter request starts the GPU process, so its fixed cost lands in the baseline.
  await page.evaluate(() => navigator.gpu?.requestAdapter().then((a) => a?.requestDevice()).then((d) => d?.destroy()))
  await page.waitForTimeout(15000) // Chromium's GPU process needs time to settle after starting
  const cdp = await context.browser().newBrowserCDPSession()
  const { processInfo } = await cdp.send('SystemInfo.getProcessInfo')
  const pids = processInfo.filter((p) => ['renderer', 'GPU'].includes(p.type)).map((p) => String(p.id))
  let samples = []
  child = spawn('python3', ['-c', sampler, ...pids])
  createInterface({ input: child.stdout }).on('line', (line) => samples.push(Number(line)))
  const window = async (work) => {
    samples = []
    const result = await work()
    await page.waitForTimeout(300)
    return { result, samples }
  }
  const base = median((await window(() => page.waitForTimeout(2000))).samples)
  const mb = (bytes) => Math.round((bytes - base) / 1e6)
  const load = await window(() =>
    page.evaluate(async ({ backend, assets }) => {
      const worker = (window.probe = new Worker('/runtime/worker.js', { type: 'module' }))
      return new Promise((resolve, reject) => {
        worker.onerror = (e) => reject(Error(e.message))
        worker.onmessage = ({ data: d }) => {
          if (d.error) reject(Error(d.error))
          if (d.phase === 'Ready') resolve(d.initMs)
        }
        worker.postMessage({ type: 'load', assets, backend })
      })
    }, { backend, assets: assetsFor(backend) }),
  )
  const out = { backend, baseMB: Math.round(base / 1e6), initMs: load.result, loadPeakMB: mb(Math.max(...load.samples)) }
  for (const seconds of [4.5, 30]) {
    const work = await window(() =>
      page.evaluate(
        async ({ seconds, runs }) => {
          const pcm = async (name) =>
            (
              await new OfflineAudioContext(1, 1, 16000).decodeAudioData(
                await (await fetch('/' + name + '.wav')).arrayBuffer(),
              )
            ).getChannelData(0)
          const clips = seconds < 10 ? [await pcm('note')] : await Promise.all(['note', 'code', 'wake'].map(pcm))
          const audio = new Float32Array(seconds < 10 ? clips[0].length : seconds * 16000)
          for (let at = 0, i = 0; at < audio.length; i++) {
            const part = clips[i % clips.length].subarray(0, audio.length - at)
            audio.set(part, at)
            at += part.length
          }
          const all = []
          for (let i = 0; i < runs; i++) {
            all.push(
              await new Promise((resolve, reject) => {
                window.probe.onmessage = ({ data: d }) => {
                  if (d.error) reject(Error(d.error))
                  if (d.done) resolve({ ...d.timing, text: d.transcript })
                }
                window.probe.postMessage({
                  type: 'start', rate: 16000, lang: 'en', mode: 'verbatim', rules: {}, start: Date.now(),
                })
                const copy = audio.slice()
                window.probe.postMessage({ type: 'pcm', audio: copy }, [copy.buffer]) // moved, as the app does
                window.probe.postMessage({ type: 'stop' })
              }),
            )
          }
          return all
        },
        { seconds, runs },
      ),
    )
    const warm = work.result.slice(1)
    out[seconds + 's'] = {
      transcribePeakMB: mb(Math.max(...work.samples)),
      encoderMs: median(warm.map((r) => r.encoder)),
      decoderMs: median(warm.map((r) => r.decoder)),
      segments: warm[0].segments,
      text: warm[0].text.slice(0, 90),
    }
  }
  // Allocators return freed pages with a delay, so report memory right after work and once settled.
  out.after3sMB = mb(median((await window(() => page.waitForTimeout(3000))).samples))
  await page.waitForTimeout(25000)
  out.steadyMB = mb(median((await window(() => page.waitForTimeout(3000))).samples))
  console.log(JSON.stringify(out, null, 2))
} finally {
  child?.kill()
  await context.close()
}
