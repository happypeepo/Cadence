// Streams model.safetensors into one GPU buffer. Every chunk is verified before it is cached or used.
// Quantized tensors (U32 codes, BF16 scales and biases) are copied as stored. The small remaining BF16
// tensors, 1.6 MB in all, are expanded to FP32.

const ALIGN = 256 // minStorageBufferOffsetAlignment
const UPLOAD = 2 ** 21 // bytes handed to the GPU process before waiting for it to free its copies
const hex = (digest) => Array.from(new Uint8Array(digest), (v) => v.toString(16).padStart(2, '0')).join('')
export const chunkKey = (sha256) => '/weights/' + sha256

// Reads a body into `holder.view` and returns its length. Byte streams fill the buffer directly. That moves it,
// so the caller's view is replaced in `holder`.
async function fill(holder, body, progress) {
  let reader,
    direct = true
  try {
    reader = body.getReader({ mode: 'byob' })
  } catch {
    reader = body.getReader()
    direct = false
  }
  const size = holder.view.length
  let count = 0
  while (count < size) {
    const { value, done } = await reader.read(direct ? new Uint8Array(holder.view.buffer, count, size - count) : undefined)
    if (direct && value) holder.view = new Uint8Array(value.buffer, 0, size)
    if (done) break
    const length = Math.min(value.length, size - count)
    if (!direct) holder.view.set(value.subarray(0, length), count)
    count += length
    progress(length)
  }
  return count
}

async function readChunk(asset, index, buffer, progress) {
  const cache = await self.caches?.open('cadence-models').catch(() => null)
  const key = chunkKey(asset.chunks[index])
  const from = index * asset.chunk
  const size = Math.min(asset.chunk, asset.size - from)
  const holder = { view: new Uint8Array(buffer, 0, size) }
  const hit = await cache?.match(key).catch(() => null)
  const offline = () => Error('Could not download the speech model. Check your connection and retry.')
  let response = hit
  if (!hit) {
    response = await fetch(asset.url, {
      headers: { Range: `bytes=${from}-${from + size - 1}` },
      credentials: 'omit',
      cache: 'no-store',
      referrerPolicy: 'no-referrer',
    }).catch(() => {
      throw offline()
    })
    if (response.status !== 206)
      throw Error('The speech model returned HTTP ' + response.status + '. Check your connection and retry.')
  }
  const count = await fill(holder, response.body, (n) => progress(n, !!hit)).catch(() => {
    throw offline()
  })
  const bytes = holder.view
  if (count !== size || hex(await crypto.subtle.digest('SHA-256', bytes)) !== asset.chunks[index]) {
    await cache?.delete(key)
    throw Error('Integrity check failed for the speech model. Retry to fetch a fresh copy.')
  }
  let persisted = !!hit
  if (!hit && cache) persisted = await cache.put(key, new Response(bytes)).then(() => true, () => false)
  return { bytes, persisted, cached: !!hit }
}

// Yields verified chunks in order. A chunk is valid until the next. Downloads read one ahead into a second
// buffer; cached chunks are fast enough to read one at a time, which keeps the loading peak down.
async function* chunks(asset, progress) {
  const buffers = []
  const read = (i, slot) => {
    const job = readChunk(asset, i, (buffers[slot] ??= new ArrayBuffer(asset.chunk)), progress)
    job.catch(() => {}) // reported when awaited
    return job
  }
  let ahead
  for (let i = 0, slot = 0; i < asset.chunks.length; i++) {
    const chunk = await (ahead ?? read(i, slot))
    buffers[slot] = chunk.bytes.buffer // reading may have moved it
    ahead = null
    if (!chunk.cached && i + 1 < asset.chunks.length) {
      slot = 1 - slot
      ahead = read(i + 1, slot)
    }
    yield chunk
  }
}

// onProgress(bytes, cached) is called as data arrives.
export async function openWeights(device, asset, onProgress) {
  const tensors = new Map()
  let buffer, list, partial, start
  let at = 0, // file offset of the current chunk
    current = 0, // first tensor that is not uploaded yet
    persisted = true
  const layout = (bytes) => {
    const length = Number(new DataView(bytes.buffer).getBigUint64(0, true))
    start = 8 + length
    const { __metadata__, ...header } = JSON.parse(new TextDecoder().decode(bytes.subarray(8, start)))
    let offset = 0
    list = Object.entries(header)
      .map(([name, { dtype, shape, data_offsets: [from, to] }]) => ({ name, dtype, shape, from, to }))
      .sort((a, b) => a.from - b.from)
    for (const t of list) {
      t.expand = t.dtype === 'BF16' && !/\.(scales|biases)$/.test(t.name)
      const size = (t.to - t.from) * (t.expand ? 2 : 1)
      tensors.set(t.name, { offset, size, shape: t.shape })
      offset += Math.ceil(size / ALIGN) * ALIGN
    }
    buffer = device.createBuffer({
      size: offset,
      usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST | GPUBufferUsage.COPY_SRC,
    })
    for (const t of tensors.values()) t.buffer = buffer
  }
  let pending = 0
  const write = async (t, bytes) => {
    if (t.expand) {
      const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
      bytes = Uint32Array.from({ length: bytes.byteLength / 2 }, (_, i) => view.getUint16(i * 2, true) << 16)
    }
    device.queue.writeBuffer(buffer, tensors.get(t.name).offset, bytes)
    pending += bytes.byteLength
    if (pending < UPLOAD) return
    pending = 0
    device.queue.submit([])
    await device.queue.onSubmittedWorkDone()
  }
  device.pushErrorScope('out-of-memory')
  try {
    for await (const chunk of chunks(asset, onProgress)) {
      const { bytes } = chunk
      persisted &&= chunk.persisted
      if (!list) layout(bytes)
      const end = at + bytes.length
      for (; current < list.length; current++) {
        const t = list[current]
        const from = start + t.from,
          to = start + t.to
        if (from >= end) break
        if (from >= at && to <= end) {
          await write(t, bytes.subarray(from - at, to - at))
          continue
        }
        partial ??= new Uint8Array(to - from)
        partial.set(bytes.subarray(Math.max(from - at, 0), Math.min(to, end) - at), Math.max(at - from, 0))
        if (to > end) break
        await write(t, partial)
        partial = null
      }
      at = end
    }
  } catch (e) {
    device.popErrorScope().catch(() => {})
    buffer?.destroy()
    throw e
  }
  if (await device.popErrorScope()) {
    buffer.destroy()
    throw Error('Not enough GPU memory for the speech model. Close other tabs or select WASM CPU.')
  }
  return {
    persisted,
    names: list.map((t) => t.name),
    has: (name) => tensors.has(name),
    get(name) {
      const t = tensors.get(name)
      if (!t) throw Error('Missing weight ' + name)
      return t
    },
    destroy: () => buffer.destroy(),
  }
}
