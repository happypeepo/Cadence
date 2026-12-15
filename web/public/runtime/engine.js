import * as ort from '/ort/ort.webgpu.min.mjs'
import init, { features } from './cadence.js'

const now = () => performance.now()
const send = (data) => postMessage(data)
const cacheName = 'cadence-models'
ort.env.wasm.numThreads = 1
ort.env.wasm.wasmPaths = location.origin + '/ort/'
ort.env.logLevel = 'error'

async function download(assets) {
  const cache = await self.caches?.open(cacheName).catch(() => null)
  const entries = Object.entries(assets)
  const total = entries.reduce((n, [, a]) => n + a.size, 0)
  let complete = 0,
    transferred = 0,
    elapsed = 0,
    persisted = !!cache
  const buffers = {}
  for (const [name, { url, size, sha256 }] of entries) {
    const key = '/weights/' + sha256
    const hit = await cache?.match(key).catch(() => null)
    const bytes = new Uint8Array(size)
    let count = 0,
      last = 0
    const start = now()
    const progress = (phase) =>
      send({
        phase,
        name,
        total,
        completed: complete + count,
        transferred,
        rate: (transferred * 1000) / (elapsed + (hit ? 0 : now() - start) || 1),
      })
    if (!hit) send({ request: url })
    progress(hit ? 'Reading cache' : 'Downloading')
    const response =
      hit ||
      (await fetch(url, { credentials: 'omit', cache: 'no-store', referrerPolicy: 'no-referrer' }).catch(() => {
        throw Error('Could not download ' + name + '. Check your connection and retry.')
      }))
    if (!response.ok)
      throw Error(name + ' returned HTTP ' + response.status + '. Check your connection and retry.')
    const reader = response.body.getReader()
    while (true) {
      const { value, done } = await reader.read()
      if (done) break
      bytes.set(value, count)
      count += value.length
      if (!hit) transferred += value.length
      if (now() - last > 100) {
        progress(hit ? 'Reading cache' : 'Downloading')
        last = now()
      }
    }
    progress('Verifying SHA-256')
    if (!hit) elapsed += now() - start
    const hash = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))
    if (count !== size || Array.from(hash, (v) => v.toString(16).padStart(2, '0')).join('') !== sha256) {
      await cache?.delete(key)
      throw Error('Integrity check failed for ' + name + '. Retry to fetch a fresh copy.')
    }
    if (!hit && cache) {
      try {
        await cache.put(key, new Response(bytes))
      } catch {
        persisted = false
      }
    }
    buffers[name] = bytes
    complete += size
  }
  return { buffers, transferred, persisted }
}

const session = (bytes, device, options = {}) =>
  ort.InferenceSession.create(bytes, {
    executionProviders: [device],
    graphOptimizationLevel: 'all',
    logSeverityLevel: 3,
    ...options,
  })

export async function load(backend, assets) {
  await init()
  const { buffers, transferred, persisted } = await download(assets)
  send({ phase: 'Initializing' })
  const start = now()
  if (backend === 'webgpu' && !(await navigator.gpu?.requestAdapter()))
    throw Error('No WebGPU adapter. Select WASM CPU and retry.')
  const open = (name, outputs) =>
    session(buffers[name], backend, {
      externalData: [{ path: name + '.data', data: buffers[name + '.data'] }],
      ...(backend === 'webgpu'
        ? { preferredOutputLocation: Object.fromEntries(outputs.map((key) => [key, 'gpu-buffer'])) }
        : {}),
    })
  const encoder = await open('encoder.onnx', ['cross_k', 'cross_v'])
  const decoder = await open(
    'decoder.onnx',
    Array.from({ length: 8 }, (_, i) => ['present_k_' + i, 'present_v_' + i]).flat(),
  )
  const vad = await session(buffers['silero_vad.onnx'], 'wasm')
  const turn = await session(buffers['smart-turn-v3.2-cpu.onnx'], 'wasm')
  const tokenizer = JSON.parse(new TextDecoder().decode(buffers['tokenizer.json']))
  const ids = tokenizer.model.vocab
  const vocab = []
  for (const [piece, id] of Object.entries(ids)) vocab[id] = piece
  const special = new Set(tokenizer.added_tokens.filter((t) => t.special).map((t) => t.id))
  const initMs = now() - start
  send({ phase: 'Ready', backend, initMs, persisted, transferred })
  return { encoder, decoder, vad, turn, ids, vocab, special, backend }
}

export const tensor = (data, shape) => new ort.Tensor('float32', data, shape)
export const rateTensor = () => new ort.Tensor('int64', BigInt64Array.of(16000n), [])

// Cohere Nano Q4 fused decoder interface from Earshot (Apache 2.0, see /notices.txt).
// Keep attention caches on the device and only read the next token's logits.
export async function transcribe(engine, pcm, lang, mode) {
  const { encoder, decoder, ids, vocab, special, backend } = engine
  send({ stage: 'Log-mel features' })
  const start = now()
  const mel = features(pcm)
  const encoded = now()
  send({ stage: 'Encoder' })
  const cross = await encoder.run({ features: tensor(mel, [1, mel.length / 128, 128]) }, ['cross_k', 'cross_v'])
  if (backend === 'webgpu') await (await ort.env.webgpu.device).queue.onSubmittedWorkDone()
  const decoded = now()
  send({ stage: 'Decoder' })
  const cache = {}
  for (const input of decoder.inputMetadata) {
    if (input.name.startsWith('past_'))
      cache[input.name] = tensor(new Float32Array(), [1, input.shape[1], 0, input.shape[3]])
  }
  const prompt = ['startofcontext', 'startoftranscript', 'pnc', mode]
  if (lang !== 'auto') prompt.push(lang)
  let tokens = [13764, ...prompt.map((x) => ids['<|' + x + '|>'])]
  const bytes = [],
    utf8 = new TextEncoder()
  let length = 0
  try {
    while (length < 511) {
      length += tokens.length
      const out = await decoder.run({
        ...cross,
        ...cache,
        input_ids: new ort.Tensor('int64', BigInt64Array.from(tokens, BigInt), [1, tokens.length]),
        seqlens_k: new ort.Tensor('int32', Int32Array.of(length - 1), [1]),
        total_seq_len: new ort.Tensor('int32', Int32Array.of(length), []),
      })
      for (const key in cache) {
        cache[key].dispose()
        cache[key] = out[key.replace('past_', 'present_')]
      }
      const logits = out.logits.data
      let best = 0
      for (let i = 1; i < logits.length; i++) if (logits[i] > logits[best]) best = i
      out.logits.dispose()
      if (best === 3) break
      tokens = [best]
      if (special.has(best)) continue
      const piece = vocab[best]
      if (/^<0x[\da-f]{2}>$/i.test(piece)) bytes.push(parseInt(piece.slice(3, 5), 16))
      else bytes.push(...utf8.encode(piece.replaceAll('▁', ' ')))
    }
  } finally {
    for (const t of Object.values({ ...cache, ...cross })) t.dispose()
  }
  return {
    text: new TextDecoder().decode(Uint8Array.from(bytes)).trim(),
    features: encoded - start,
    encoder: decoded - encoded,
    decoder: now() - decoded,
  }
}
