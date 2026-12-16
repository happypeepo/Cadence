// WebGPU runs the Q3 checkpoint in ./q3. ONNX Runtime runs on WASM: the turn models, and Nano Q4 without WebGPU.
import * as ort from '/ort/ort.wasm.min.mjs'
import init, { features } from './cadence.js'
import { createDevice, Kernels } from './q3/kernels.js'
import { openWeights } from './q3/weights.js'
import { Encoder } from './q3/encoder.js'
import { Decoder, prompt } from './q3/decoder.js'

const now = () => performance.now()
const send = (data) => postMessage(data)
const cacheName = 'cadence-models'
ort.env.wasm.numThreads = 1
ort.env.wasm.wasmPaths = location.origin + '/ort/'
ort.env.logLevel = 'error'

// `stream`, when given, consumes model.safetensors chunk by chunk instead of keeping it in memory.
async function download(assets, stream) {
  const cache = await self.caches?.open(cacheName).catch(() => null)
  const entries = Object.entries(assets)
  const total = entries.reduce((n, [, a]) => n + a.size, 0)
  let complete = 0,
    transferred = 0,
    elapsed = 0,
    persisted = !!cache
  const buffers = {}
  for (const [name, asset] of entries) {
    const { url, size, sha256 } = asset
    const key = '/weights/' + sha256
    let hit = await cache?.match(key).catch(() => null)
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
    if (asset.chunks) {
      hit = true // until a chunk has to come from the network
      buffers[name] = await stream(asset, buffers, (bytes, cached) => {
        if (!cached && hit) send({ request: url })
        hit &&= cached
        count += bytes
        if (!cached) transferred += bytes
        if (now() - last > 100) {
          progress(cached ? 'Reading cache' : 'Downloading')
          last = now()
        }
      })
      persisted &&= buffers[name].persisted
      if (!hit) elapsed += now() - start
      complete += size
      continue
    }
    const bytes = new Uint8Array(size)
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

const session = (bytes, options = {}) =>
  ort.InferenceSession.create(bytes, {
    executionProviders: ['wasm'],
    graphOptimizationLevel: 'all',
    logSeverityLevel: 3,
    enableCpuMemArena: false, // these models are small; the arena keeps its peak size forever
    ...options,
  })

export async function load(backend, assets) {
  if (backend === 'webgpu' && !assets['model.safetensors']) throw Error('The site was updated. Reload the page.')
  await init()
  const gpu = backend === 'webgpu' && (await createDevice())
  if (gpu) {
    // Either leaves the engine unusable, so end the worker. The page shows the error and can load again.
    const fail = (message) => {
      send({ error: message })
      self.close()
    }
    gpu.lost.then(({ message }) => fail('The GPU was reset or lost. ' + message))
    gpu.onuncapturederror = ({ error }) => fail('GPU error: ' + error.message.split('\n')[0])
  }
  const engine = { backend, release() {} }
  // Takes the files out of `buffers`, so their memory is free before the speech model arrives.
  const openSmall = async (buffers) => {
    const take = (name) => {
      const bytes = buffers[name]
      delete buffers[name]
      return bytes
    }
    engine.vad = await session(take('silero_vad.onnx'))
    engine.turn = await session(take('smart-turn-v3.2-cpu.onnx'))
    const tokenizer = JSON.parse(new TextDecoder().decode(take('tokenizer.json')))
    engine.ids = tokenizer.model.vocab
    engine.vocab = []
    for (const [piece, id] of Object.entries(engine.ids)) engine.vocab[id] = piece
    engine.special = new Set(tokenizer.added_tokens.filter((t) => t.special).map((t) => t.id))
  }
  let smallMs = 0
  const { buffers, transferred, persisted } = await download(assets, async (asset, buffers, progress) => {
    const start = now()
    await openSmall(buffers)
    smallMs = now() - start
    return openWeights(gpu, asset, progress)
  })
  send({ phase: 'Initializing' })
  const start = now()
  if (gpu) {
    const kernels = new Kernels(gpu)
    const weights = buffers['model.safetensors']
    Object.assign(engine, {
      gpu,
      encoder: new Encoder(gpu, kernels, weights),
      decoder: new Decoder(gpu, kernels, weights),
      release() {
        kernels.groups.clear()
        engine.encoder.release()
        engine.decoder.release()
        // Destroyed buffers are only reclaimed once the queue moves on.
        gpu.queue.submit([])
        return gpu.queue.onSubmittedWorkDone()
      },
    })
  } else {
    const open = (name) =>
      session(buffers[name], { externalData: [{ path: name + '.data', data: buffers[name + '.data'] }] })
    engine.encoder = await open('encoder.onnx')
    engine.decoder = await open('decoder.onnx')
    await openSmall(buffers)
  }
  // Compile the shaders now, so the first dictation does not wait for them.
  if (gpu) await engine.decoder.run(engine.encoder.run(new Float32Array(16 * 128)), prompt(engine.ids, 'en', 'verbatim'), 4)
  await engine.release()
  const initMs = smallMs + now() - start
  send({ phase: 'Ready', backend, initMs, persisted, transferred })
  return engine
}

export const tensor = (data, shape) => new ort.Tensor('float32', data, shape)
export const rateTensor = () => new ort.Tensor('int64', BigInt64Array.of(16000n), [])

export async function transcribe(engine, pcm, lang, mode) {
  send({ stage: 'Log-mel features' })
  const start = now()
  const mel = features(pcm)
  const encoding = now()
  send({ stage: 'Encoder' })
  const { tokens, decoding } = await (engine.gpu ? runQ3 : runQ4)(engine, mel, lang, mode)
  return {
    text: detokenize(engine, tokens),
    features: encoding - start,
    encoder: decoding - encoding,
    decoder: now() - decoding,
  }
}

function detokenize({ vocab, special }, tokens) {
  const bytes = [],
    utf8 = new TextEncoder()
  for (const token of tokens) {
    if (special.has(token)) continue
    const piece = vocab[token]
    if (/^<0x[\da-f]{2}>$/i.test(piece)) bytes.push(parseInt(piece.slice(3, 5), 16))
    else bytes.push(...utf8.encode(piece.replaceAll('▁', ' ')))
  }
  return new TextDecoder().decode(Uint8Array.from(bytes)).trim()
}

async function runQ3({ gpu, encoder, decoder, ids }, mel, lang, mode) {
  const encoded = encoder.run(mel)
  await gpu.queue.onSubmittedWorkDone()
  const decoding = now()
  send({ stage: 'Decoder' })
  return { tokens: await decoder.run(encoded, prompt(ids, lang, mode)), decoding }
}

// Cohere Nano Q4 fused decoder interface from Earshot (Apache 2.0, see /notices.txt).
async function runQ4({ encoder, decoder, ids }, mel, lang, mode) {
  const cross = await encoder.run({ features: tensor(mel, [1, mel.length / 128, 128]) }, ['cross_k', 'cross_v'])
  const decoding = now()
  send({ stage: 'Decoder' })
  const cache = {}
  for (const input of decoder.inputMetadata) {
    if (input.name.startsWith('past_'))
      cache[input.name] = tensor(new Float32Array(), [1, input.shape[1], 0, input.shape[3]])
  }
  const start = ['startofcontext', 'startoftranscript', 'pnc', mode]
  if (lang !== 'auto') start.push(lang)
  let next = [13764, ...start.map((x) => ids['<|' + x + '|>'])]
  const tokens = []
  let length = 0
  try {
    while (length < 511) {
      length += next.length
      const out = await decoder.run({
        ...cross,
        ...cache,
        input_ids: new ort.Tensor('int64', BigInt64Array.from(next, BigInt), [1, next.length]),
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
      tokens.push(best)
      next = [best]
    }
  } finally {
    for (const t of Object.values({ ...cache, ...cross })) t.dispose()
  }
  return { tokens, decoding }
}
