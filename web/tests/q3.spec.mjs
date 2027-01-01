import { test, expect } from '@playwright/test'
import { createServer } from 'node:http'
import { openSync, readSync, existsSync, readFileSync } from 'node:fs'

// Full-model tests stream the pinned checkpoint from Q3_MODEL through a local server with range support.
const model = process.env.Q3_MODEL
const asset = JSON.parse(readFileSync('public/runtime/q3/model.json'))
let server, file, change, requests
test.beforeAll(async () => {
  if (!model || !existsSync(model)) return
  file = openSync(model)
  server = createServer((req, res) => {
    res.setHeader('access-control-allow-origin', '*')
    res.setHeader('access-control-allow-headers', 'range')
    if (req.method === 'OPTIONS') return res.end()
    const [, from, to] = req.headers.range.match(/bytes=(\d+)-(\d+)/).map(Number)
    const index = from / asset.chunk
    requests.push(index)
    const body = Buffer.alloc(to - from + 1)
    readSync(file, body, 0, body.length, from)
    if (change(index, body) === 'abort') return res.destroy()
    res.writeHead(206, { 'content-range': `bytes ${from}-${to}/${asset.size}`, 'content-length': body.length })
    res.end(body)
  })
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  asset.url = `http://127.0.0.1:${server.address().port}/model.safetensors`
})
test.afterAll(() => server?.close())
function serveModel(onChunk = () => {}) {
  test.skip(!server, 'Set Q3_MODEL to the nano-q3 model.safetensors')
  change = onChunk
  return (requests = [])
}

const gpu = async (page) => {
  await page.goto('/404.html')
  test.skip(!(await page.evaluate(async () => !!(await navigator.gpu?.requestAdapter()))), 'No WebGPU adapter')
}

test('linear matches a CPU reference', async ({ page }) => {
  test.slow()
  await gpu(page)
  const errors = await page.evaluate(async () => {
    const { createDevice, Kernels } = await import('/runtime/q3/kernels.js')
    const device = await createDevice()
    const k = new Kernels(device)
    let seed = 7
    const random = () => (seed = (seed * 48271) % 2147483647) / 2147483647
    const out = []
    for (const [ins, outs, group] of [
      [768, 2304, 32],
      [768, 768, 64],
      [1024, 16384, 32],
    ])
      for (const rows of [1, 6, 56]) {
        const words = (ins * 3) / 32,
          groups = ins / group
        const weight = new Uint32Array(outs * words).map(() => random() * 2 ** 32)
        // BF16 values are the top half of an FP32.
        const bf16 = (scale) => {
          const f = new Float32Array(outs * groups).map(() => (random() - 0.5) * scale)
          const u = new Uint32Array(f.buffer)
          return Uint16Array.from(u, (v) => v >>> 16)
        }
        const scales = bf16(0.02),
          biases = bf16(0.1)
        const bias = new Float32Array(outs).map(() => random() - 0.5)
        const x = new Float32Array(rows * ins).map(() => random() * 2 - 1)
        const wide = (v) => new Float32Array(Uint32Array.of(v << 16).buffer)[0]
        const want = new Float32Array(rows * outs)
        const row = new Float64Array(ins)
        for (let o = 0; o < outs; o++) {
          for (let i = 0; i < ins; i++) {
            const bit = i * 3,
              w = o * words + (bit >> 5),
              s = bit & 31
            const code = ((weight[w] >>> s) | (s > 29 ? weight[w + 1] << (32 - s) : 0)) & 7
            const g = o * groups + Math.floor(i / group)
            row[i] = code * wide(scales[g]) + wide(biases[g])
          }
          for (let r = 0; r < rows; r++) {
            let sum = bias[o]
            for (let i = 0; i < ins; i++) sum += row[i] * x[r * ins + i]
            want[r * outs + o] = sum
          }
        }
        const up = (data, shape) => k.upload(data, shape)
        const result = k.tensor([rows, outs])
        await k.submit((pass) =>
          k.linear(pass, {
            weight: up(weight, [outs, words]),
            scales: up(scales, [outs, groups]),
            biases: up(biases, [outs, groups]),
            bias: up(bias, [outs]),
            x: up(x, [rows, ins]),
            out: result,
            rows,
          }),
        )
        const got = await k.read(result)
        let diff = 0,
          norm = 0
        for (let i = 0; i < want.length; i++) {
          diff += (want[i] - got[i]) ** 2
          norm += want[i] ** 2
        }
        out.push(Math.sqrt(diff / norm))
      }
    return out
  })
  expect(errors).toHaveLength(9)
  for (const e of errors) expect(e).toBeLessThanOrEqual(1e-4)
})

test('weights load, stay packed and survive chunk boundaries', async ({ page }) => {
  await gpu(page)
  serveModel()
  const file = readFileSync(model ?? '/dev/null')
  const start = Number(file.readBigUInt64LE(0)) + 8
  const header = JSON.parse(file.subarray(8, start))
  delete header.__metadata__
  const crossing = Object.keys(header).find((n) => {
    const [a, b] = header[n].data_offsets.map((v) => v + start)
    return n.endsWith('.weight') && header[n].dtype === 'U32' && Math.floor(a / asset.chunk) !== Math.floor(b / asset.chunk)
  })
  const names = ['model.decoder.embed_tokens.weight', 'model.encoder.layers.0.self_attn.q_proj.scales', crossing]
  const got = await page.evaluate(
    async ({ asset, names }) => {
      const { createDevice, Kernels } = await import('/runtime/q3/kernels.js')
      const { openWeights } = await import('/runtime/q3/weights.js')
      const device = await createDevice()
      const weights = await openWeights(device, asset, () => {})
      const k = new Kernels(device)
      const hash = async (name) => {
        const digest = await crypto.subtle.digest('SHA-256', await k.read(weights.get(name), Uint8Array))
        return Array.from(new Uint8Array(digest), (v) => v.toString(16).padStart(2, '0')).join('')
      }
      const norm = await k.read(weights.get('model.encoder.out_norm.weight'))
      return {
        count: weights.names.length,
        shape: weights.get(names[0]).shape,
        hashes: await Promise.all(names.map(hash)),
        norm: Array.from(norm.subarray(0, 4)),
      }
    },
    { asset, names },
  )
  const { createHash } = await import('node:crypto')
  const bytes = (n) => file.subarray(...header[n].data_offsets.map((v) => v + start))
  expect(got.count).toBe(1550)
  expect(got.shape).toEqual([16384, 96])
  expect(got.hashes).toEqual(names.map((n) => createHash('sha256').update(bytes(n)).digest('hex')))
  const raw = bytes('model.encoder.out_norm.weight')
  const wide = [0, 2, 4, 6].map((i) => new Float32Array(Uint32Array.of(raw.readUInt16LE(i) << 16).buffer)[0])
  expect(got.norm).toEqual(wide)
})

const open = (page) =>
  page.evaluate(async (asset) => {
    const { createDevice } = await import('/runtime/q3/kernels.js')
    const { openWeights } = await import('/runtime/q3/weights.js')
    const device = await createDevice()
    return openWeights(device, asset, () => {}).then(
      (w) => (w.destroy(), 'loaded'),
      (e) => e.message,
    )
  }, asset)

test('download resumes after an interruption', async ({ page }) => {
  await gpu(page)
  let broken = true
  const requests = serveModel((i) => (broken && i === 10 ? 'abort' : undefined))
  expect(await open(page)).toContain('Check your connection')
  broken = false
  requests.length = 0
  expect(await open(page)).toBe('loaded')
  expect(requests).toEqual(Array.from({ length: 16 }, (_, i) => i + 10))
})

test('loads without Cache Storage and says so', async ({ page }) => {
  await gpu(page)
  serveModel()
  const persisted = await page.evaluate(async (asset) => {
    Cache.prototype.put = () => Promise.reject(new DOMException('full', 'QuotaExceededError'))
    const { createDevice } = await import('/runtime/q3/kernels.js')
    const { openWeights } = await import('/runtime/q3/weights.js')
    return (await openWeights(await createDevice(), asset, () => {})).persisted
  }, asset)
  expect(persisted).toBe(false)
})

test('corrupt chunk is rejected and not cached', async ({ page }) => {
  await gpu(page)
  let broken = true
  const requests = serveModel((i, body) => {
    if (broken && i === 3) body[100] ^= 1
  })
  expect(await open(page)).toContain('Integrity check failed')
  broken = false
  requests.length = 0
  expect(await open(page)).toBe('loaded')
  expect(requests).toContain(3)
  expect(requests).not.toContain(2)
})

// Reference outputs from the native engine: see crates/cadence-nano/examples/web_fixtures.rs.
const fixtures = new URL('../../fixtures/web-q3/', import.meta.url)
const clips = ['note', 'code', 'wake', 'de', 'ja', 'long']
// Loads the model in the page as window.q3 = { k, weights, floats }.
async function setup(page) {
  serveModel()
  test.skip(!existsSync(new URL('note.json', fixtures)), 'Generate fixtures/web-q3 first')
  await gpu(page)
  await page.exposeFunction('fixture', (name) => readFileSync(new URL(name, fixtures)).toString('base64'))
  await page.evaluate(async (asset) => {
    const { createDevice, Kernels } = await import('/runtime/q3/kernels.js')
    const { openWeights } = await import('/runtime/q3/weights.js')
    const device = await createDevice()
    window.gpuErrors = []
    device.onuncapturederror = (e) => window.gpuErrors.push(e.error.message)
    const floats = async (name) => new Float32Array(Uint8Array.from(atob(await fixture(name)), (c) => c.charCodeAt()).buffer)
    const distance = (a, b) => {
      if (a.length !== b.length) throw Error(`length ${a.length} != ${b.length}`)
      let sum = 0,
        max = 0
      for (let i = 0; i < a.length; i++) {
        const d = Math.abs(a[i] - b[i])
        sum += d
        if (!(d <= max)) max = d
      }
      return { mean: sum / a.length, max }
    }
    window.q3 = { device, k: new Kernels(device), weights: await openWeights(device, asset, () => {}), floats, distance }
  }, asset)
}

test('encoder matches native', async ({ page }) => {
  await setup(page)
  const got = await page.evaluate(async (clips) => {
    const { Encoder } = await import('/runtime/q3/encoder.js')
    const { device, k, weights, floats, distance } = window.q3
    const encoder = new Encoder(device, k, weights)
    const out = {}
    for (const name of clips) {
      const mel = await floats(name + '.mel')
      const sub = distance(await k.read(encoder.subsample(mel)), await floats(name + '.sub.bin'))
      const layer0 = distance(await k.read(encoder.run(mel, { layers: 1, norm: false })), await floats(name + '.layer0.bin'))
      const encoded = distance(await k.read(encoder.run(mel)), await floats(name + '.encoded.bin'))
      out[name] = { sub, layer0, encoded }
    }
    return { out, errors: window.gpuErrors }
  }, clips)
  expect(got.errors).toEqual([])
  for (const name of clips) {
    expect(got.out[name].sub.mean, name).toBeLessThanOrEqual(1e-3)
    expect(got.out[name].layer0.mean, name).toBeLessThanOrEqual(1e-3)
    expect(got.out[name].encoded.mean, name).toBeLessThanOrEqual(1e-2)
  }
})

test('tiled front end matches untiled', async ({ page }) => {
  await setup(page)
  const got = await page.evaluate(async () => {
    const { Encoder } = await import('/runtime/q3/encoder.js')
    const { device, k, weights, floats, distance } = window.q3
    const mel = await floats('long.mel')
    const tiled = new Encoder(device, k, weights),
      whole = new Encoder(device, k, weights, 400)
    const out = []
    for (const frames of [10, 127, 128, 129, 3100]) {
      const part = mel.slice(0, frames * 128)
      out.push(distance(await k.read(tiled.subsample(part)), await k.read(whole.subsample(part))).max)
    }
    return { out, errors: window.gpuErrors }
  })
  expect(got.errors).toEqual([])
  for (const max of got.out) expect(max).toBeLessThanOrEqual(1e-5)
})

test('tokens match native', async ({ page }) => {
  await setup(page)
  const want = Object.fromEntries(clips.map((n) => [n, JSON.parse(readFileSync(new URL(n + '.json', fixtures)))]))
  const got = await page.evaluate(
    async ({ clips, want }) => {
      const { Encoder } = await import('/runtime/q3/encoder.js')
      const { Decoder } = await import('/runtime/q3/decoder.js')
      const { device, k, weights, floats } = window.q3
      const encoder = new Encoder(device, k, weights),
        decoder = new Decoder(device, k, weights)
      const out = {}
      for (const name of clips)
        out[name] = await decoder.run(encoder.run(await floats(name + '.mel')), want[name].prompt)
      // A budget that is not a multiple of the batch size
      out.short = await decoder.run(encoder.run(await floats('note.mel')), want.note.prompt, 6)
      return { out, errors: window.gpuErrors }
    },
    { clips, want },
  )
  expect(got.errors).toEqual([])
  for (const name of clips) expect(got.out[name], name).toEqual(want[name].tokens)
  expect(got.out.short).toEqual(want.note.tokens.slice(0, 6))
})

test('shortest and longest segments complete', async ({ page }) => {
  await setup(page)
  const got = await page.evaluate(async () => {
    const { Encoder } = await import('/runtime/q3/encoder.js')
    const { Decoder } = await import('/runtime/q3/decoder.js')
    const { device, k, weights } = window.q3
    const encoder = new Encoder(device, k, weights),
      decoder = new Decoder(device, k, weights)
    const lengths = []
    // Long, then short, then long: buffers sized for one segment must serve another.
    for (const frames of [3100, 10, 3100]) {
      const tokens = await decoder.run(encoder.run(new Float32Array(frames * 128)), [13764, 7, 4, 5, 221, 62])
      lengths.push(tokens.length)
    }
    return { lengths, errors: window.gpuErrors }
  })
  expect(got.errors).toEqual([])
  for (const n of got.lengths) expect(n).toBeLessThanOrEqual(506)
})

test('auto language uses unklang', async ({ page }) => {
  await page.goto('/404.html')
  const ids = { '<|startofcontext|>': 7, '<|startoftranscript|>': 4, '<|pnc|>': 5, '<|verbatim|>': 221, '<|en|>': 62, '<|unklang|>': 21 }
  const got = await page.evaluate(async (ids) => {
    const { prompt } = await import('/runtime/q3/decoder.js')
    return [prompt(ids, 'auto', 'verbatim'), prompt(ids, 'en', 'verbatim')]
  }, ids)
  expect(got).toEqual([
    [13764, 7, 4, 5, 221, 21],
    [13764, 7, 4, 5, 221, 62],
  ])
})

// The real playground, with the checkpoint served locally. Chromium only: WebKit reports intercepted 206 replies as 200.
const hosted = JSON.parse(readFileSync('public/runtime/q3/model.json')).url
async function playground(page, browserName) {
  serveModel()
  test.skip(browserName !== 'chromium', 'Needs request interception with range replies')
  await gpu(page)
  await page.context().route(hosted, async (route) => {
    requests.push('hosted')
    const reply = await fetch(asset.url, { headers: { range: route.request().headers().range } })
    await route.fulfill({
      status: 206,
      headers: { 'access-control-allow-origin': '*' },
      body: Buffer.from(await reply.arrayBuffer()),
    })
  })
  await page.goto('/playground/')
  await expect(page.getByLabel('Inference backend')).toHaveValue('webgpu')
}
const status = (page) => page.locator('.model .status')
const load = async (page) => {
  await page.getByRole('button', { name: /Load cached model|Download & load/ }).click()
  await expect(status(page)).toHaveText('Ready', { timeout: 40000 })
}
const transcribe = async (page) => {
  const clear = page.getByRole('button', { name: 'Clear', exact: true })
  if (await clear.isEnabled()) await clear.click()
  await page.locator('input[type=file]').setInputFiles('public/note.wav')
}
const transcript = (page) => page.getByLabel('Transcript', { exact: true })
const sentence = "Let's move the design review to Friday and send the updated notes to the team."

test('download size follows the backend', async ({ page }) => {
  await gpu(page)
  await page.goto('/playground/')
  const model = page.locator('.model')
  await expect(page.getByLabel('Inference backend')).toHaveValue('webgpu')
  await expect(model).toContainText('Q3')
  await expect(model).toContainText('230')
  await page.getByLabel('Inference backend').selectOption('wasm')
  await expect(model).toContainText('Q4')
  await expect(model).toContainText('306')
})

test('playground transcribes with Q3 and recovers from device loss', async ({ page, browserName }) => {
  await playground(page, browserName)
  page.on('worker', (worker) =>
    worker
      .evaluate(() => {
        const request = GPUAdapter.prototype.requestDevice
        GPUAdapter.prototype.requestDevice = async function (...args) {
          return (self.lastDevice = await request.apply(this, args))
        }
      })
      .catch(() => {}),
  )
  await load(page)
  await expect(page.locator('.model')).toContainText(/230\.\d MB cached/)
  await transcribe(page)
  await expect(transcript(page)).toHaveValue(sentence)
  await page.workers()[0].evaluate(() => self.lastDevice.destroy())
  await expect(page.locator('.model [role=alert]')).toContainText('GPU')
  await expect(status(page)).toHaveText('Failed')
  await page.getByRole('button', { name: 'Retry' }).click()
  await expect(status(page)).toHaveText('Ready', { timeout: 40000 })
  await transcribe(page)
  await expect(transcript(page)).toHaveValue(sentence)
})

test('sleeps after five idle minutes and wakes from cache', async ({ page, browserName }) => {
  await page.clock.install()
  await playground(page, browserName)
  await load(page)
  await page.clock.runFor(4 * 60000)
  await expect(status(page)).toHaveText('Ready')
  await page.clock.runFor(61000)
  await expect(status(page)).toHaveText('Sleeping')
  await expect.poll(() => page.workers().length).toBe(0)
  requests.length = 0
  await transcribe(page)
  await expect(transcript(page)).toHaveValue(sentence, { timeout: 20000 })
  await expect(status(page)).toHaveText('Ready')
  expect(requests).toEqual([])
})

test('never sleeps while the microphone is on', async ({ page, browserName }) => {
  await page.clock.install()
  await page.addInitScript(() => {
    navigator.mediaDevices.getUserMedia = async () => {
      const ctx = new AudioContext()
      const out = ctx.createMediaStreamDestination()
      ctx.createConstantSource().connect(out)
      return out.stream
    }
  })
  await playground(page, browserName)
  await load(page)
  await page.getByLabel('Talk mode').selectOption('Wake phrase')
  await page.getByRole('button', { name: 'Listen', exact: true }).click()
  await expect(page.getByText(/listening · mic/)).toBeVisible()
  await page.clock.runFor(10 * 60000)
  await expect(status(page)).toHaveText('Ready')
  await expect(page.getByText(/listening · mic/)).toBeVisible()
})

test('repeated decoding reuses GPU bindings', async ({ page }) => {
  await setup(page)
  const made = await page.evaluate(async () => {
    const { Encoder } = await import('/runtime/q3/encoder.js')
    const { Decoder } = await import('/runtime/q3/decoder.js')
    const { device, k, weights, floats } = window.q3
    const encoder = new Encoder(device, k, weights),
      decoder = new Decoder(device, k, weights)
    const mel = await floats('note.mel')
    let count = 0
    const create = device.createBindGroup.bind(device)
    device.createBindGroup = (d) => (count++, create(d))
    const counts = []
    for (let i = 0; i < 3; i++) {
      count = 0
      await decoder.run(encoder.run(mel), [13764, 7, 4, 5, 221, 62])
      counts.push(count)
    }
    return counts
  })
  expect(made[0]).toBeLessThan(1200)
  expect(made.slice(1)).toEqual([0, 0])
})

test('working buffers are freed between recordings', async ({ page }) => {
  await setup(page)
  const want = JSON.parse(readFileSync(new URL('note.json', fixtures))).tokens
  const got = await page.evaluate(async () => {
    const { Encoder } = await import('/runtime/q3/encoder.js')
    const { Decoder } = await import('/runtime/q3/decoder.js')
    const { device, k, weights, floats } = window.q3
    let bytes = 0
    const create = device.createBuffer.bind(device)
    device.createBuffer = (d) => {
      const buffer = create(d),
        destroy = buffer.destroy.bind(buffer)
      bytes += d.size
      buffer.destroy = () => (destroy(), (bytes -= d.size))
      return buffer
    }
    const encoder = new Encoder(device, k, weights),
      decoder = new Decoder(device, k, weights)
    const idle = bytes
    const mel = await floats('note.mel')
    const run = () => decoder.run(encoder.run(mel), [13764, 7, 4, 5, 221, 62])
    const first = await run()
    const busy = bytes
    encoder.release()
    decoder.release()
    const after = bytes
    return { idle, busy, after, first, second: await run(), errors: window.gpuErrors }
  })
  expect(got.errors).toEqual([])
  expect(got.busy).toBeGreaterThan(got.idle)
  expect(got.after).toBe(got.idle)
  expect(got.idle).toBeLessThan(1e6)
  expect(got.first).toEqual(want)
  expect(got.second).toEqual(want)
})
