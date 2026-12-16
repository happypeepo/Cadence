// Conformer encoder of Cohere Transcribe Nano, following crates/cadence-nano/src/encoder.rs. Every mel frame
// is real audio, so the padding masks of the batch implementation are not needed.
import { ropeTable, slice } from './kernels.js'

const WIDTH = 768,
  HEADS = 8,
  D = WIDTH / HEADS,
  LAYERS = 24,
  BANDS = 128,
  CHANNELS = 256,
  FLAT = CHANNELS * (BANDS / 8)
const SUBMIT = 4 // layers per submission, so slow GPUs do not hit a watchdog

export class Encoder {
  // `tile` is the number of output frames the convolution front end handles at once.
  constructor(device, kernels, weights, tile = 16) {
    Object.assign(this, { device, k: kernels, weights, tile, frames: 0, buffers: [] })
  }

  linear(pass, name, x, out, rows) {
    const w = (s) => this.weights.get(`model.encoder.${name}.${s}`)
    this.k.linear(pass, { weight: w('weight'), scales: w('scales'), biases: w('biases'),
      bias: this.weights.has(`model.encoder.${name}.bias`) && w('bias'), x, out, rows })
  }

  // Working buffers, shared by all layers and kept until a longer segment needs more.
  reserve(frames) {
    if (frames <= this.frames) return
    this.release()
    this.frames = frames
    const tensor = (...shape) => {
      const t = this.k.tensor(shape)
      this.buffers.push(t.buffer)
      return t
    }
    this.mel = tensor(frames * 8, BANDS)
    this.x = tensor(frames, WIDTH)
    this.normed = tensor(frames, WIDTH)
    this.a = tensor(frames, 3 * WIDTH)
    this.b = tensor(frames, 3 * WIDTH)
    const tile = Math.min(this.tile + 2, frames)
    this.tiles = [
      tensor(tile * 4, BANDS / 2, CHANNELS),
      tensor(tile * 2, BANDS / 4, CHANNELS),
      tensor(tile * 2, BANDS / 4, CHANNELS),
      tensor(tile, BANDS / 8, CHANNELS),
      tensor(tile, FLAT),
    ]
    this.turn = this.k.upload(ropeTable(frames, D), [frames, D])
    this.buffers.push(this.turn.buffer)
  }

  // Mel features [T, 128] -> this.x [T / 8, 768]
  subsample(mel) {
    const total = mel.length / BANDS
    const rows = Math.ceil(total / 8)
    this.reserve(rows)
    this.device.queue.writeBuffer(this.mel.buffer, 0, mel)
    const [c0, c1, c2, c3, flat] = this.tiles
    const w = (i, s) => this.weights.get(`model.encoder.subsampler.layers.${i}.${s}`)
    const layer = (i) => ({ weight: w(i, 'weight'), bias: w(i, 'bias') })
    this.k.submit((pass) => {
      for (let from = 0; from < rows; from += this.tile) {
        // Output t reads mel frames 8t - 7 to 8t + 7. One spare output frame on each side covers that.
        const keep = Math.min(this.tile, rows - from)
        const first = Math.max(from - 1, 0)
        let frames = Math.min((from + keep + 1) * 8, total) - first * 8
        const x = slice(this.mel, first * 8, frames, BANDS)
        this.k.conv(pass, false, { ...layer(0), x, out: c0, frames, bands: BANDS })
        frames = Math.ceil(frames / 2)
        this.k.conv(pass, true, { ...layer(2), x: c0, out: c1, frames, bands: BANDS / 2 })
        frames = Math.ceil(frames / 2)
        this.k.pointwise(pass, { ...layer(3), x: c1, out: c2, rows: (frames * BANDS) / 4 })
        this.k.conv(pass, true, { ...layer(5), x: c2, out: c3, frames, bands: BANDS / 4 })
        frames = Math.ceil(frames / 2)
        this.k.pointwise(pass, { ...layer(6), x: c3, out: flat, rows: (frames * BANDS) / 8, bands: BANDS / 8 })
        this.linear(pass, 'subsampler.linear', slice(flat, from - first, keep, FLAT), slice(this.x, from, keep, WIDTH), keep)
      }
    })
    return slice(this.x, 0, rows, WIDTH)
  }

  feedForward(pass, p, normName, rows) {
    const { k, x, normed, a, b } = this
    k.norm(pass, { weight: this.weights.get(`model.encoder.${normName}.weight`), x, out: normed, rows })
    this.linear(pass, p + '.gate_proj', normed, a, rows)
    this.linear(pass, p + '.up_proj', normed, b, rows)
    k.gate(pass, b, a, rows * 3 * WIDTH)
    this.linear(pass, p + '.down_proj', a, normed, rows)
    k.add(pass, normed, x, rows * WIDTH, 0.5)
  }

  layer(pass, i, rows) {
    const { k, x, normed, a, b, turn } = this
    const p = 'layers.' + i
    const w = (name) => this.weights.get(`model.encoder.${p}.${name}`)
    this.feedForward(pass, p + '.feed_forward1', p + '.norm_feed_forward1', rows)

    k.norm(pass, { weight: w('norm_self_att.weight'), x, out: normed, rows })
    const [q, key, v] = [0, 1, 2].map((n) => slice(a, n * rows, rows, WIDTH))
    // A dispatch cannot read and write parts of one buffer, so attention writes to `normed`.
    const [turnedQ, turnedK] = [0, 1].map((n) => slice(b, n * rows, rows, WIDTH))
    this.linear(pass, p + '.self_attn.q_proj', normed, q, rows)
    this.linear(pass, p + '.self_attn.k_proj', normed, key, rows)
    this.linear(pass, p + '.self_attn.v_proj', normed, v, rows)
    k.rope(pass, { weight: w('self_attn.q_norm.weight'), x: q, out: turnedQ, rows, heads: HEADS, turn })
    k.rope(pass, { weight: w('self_attn.k_norm.weight'), x: key, out: turnedK, rows, heads: HEADS, turn })
    k.attention(pass, { q: turnedQ, k: turnedK, v, out: normed, queries: rows, keys: rows, heads: HEADS, D })
    this.linear(pass, p + '.self_attn.o_proj', normed, a, rows)
    k.add(pass, a, x, rows * WIDTH)

    k.norm(pass, { weight: w('norm_conv.weight'), x, out: normed, rows })
    this.linear(pass, p + '.conv.pointwise_conv1', normed, a, rows)
    k.mix(pass, {
      weight: w('conv.depthwise_conv.weight'),
      bias: w('conv.depthwise_conv.bias'),
      mean: w('conv.norm.running_mean'),
      variance: w('conv.norm.running_var'),
      gain: w('conv.norm.weight'),
      shift: w('conv.norm.bias'),
      x: a,
      out: b,
      rows,
    })
    this.linear(pass, p + '.conv.pointwise_conv2', b, normed, rows)
    k.add(pass, normed, x, rows * WIDTH)

    this.feedForward(pass, p + '.feed_forward2', p + '.norm_feed_forward2', rows)
  }

  // Returns the encoding [T / 8, 768]. It stays valid until the next run. The options exist for parity tests.
  run(mel, { layers = LAYERS, norm = true } = {}) {
    const rows = this.subsample(mel).shape[0]
    for (let from = 0; from < layers; from += SUBMIT)
      this.k.submit((pass) => {
        for (let i = from; i < Math.min(from + SUBMIT, layers); i++) this.layer(pass, i, rows)
      })
    if (!norm) return slice(this.x, 0, rows, WIDTH)
    this.k.submit((pass) =>
      this.k.norm(pass, { weight: this.weights.get('model.encoder.out_norm.weight'), x: this.x, out: this.normed, rows }),
    )
    return slice(this.normed, 0, rows, WIDTH)
  }

  // Frees the working buffers. The next run allocates them again.
  release() {
    for (const b of this.buffers) b.destroy()
    this.buffers = []
    this.frames = 0
  }
}
