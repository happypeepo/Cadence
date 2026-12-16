// Transformer decoder of Cohere Transcribe Nano with greedy decoding, following
// crates/cadence-nano/src/decoder.rs. Tokens stay on the GPU between steps.
import { ropeTable, slice } from './kernels.js'

const WIDTH = 1024,
  HEADS = 8,
  KV_HEADS = 4,
  D = WIDTH / HEADS,
  KV = KV_HEADS * D,
  LAYERS = 4,
  POSITIONS = 512,
  VOCAB = 16384,
  START = 13764,
  END = 3
const BATCH = 4 // steps per submission; tokens after the end are dropped

export const prompt = (ids, lang, mode) => [
  START,
  ...['startofcontext', 'startoftranscript', 'pnc', mode, lang === 'auto' ? 'unklang' : lang].map((t) => ids[`<|${t}|>`]),
]

export class Decoder {
  constructor(device, kernels, weights) {
    Object.assign(this, { device, k: kernels, weights, frames: 0, cross: [], prompted: 0 })
    const k = kernels
    this.turn = k.upload(ropeTable(POSITIONS, D), [POSITIONS, D])
    this.tokens = k.tensor([POSITIONS])
    this.logits = k.tensor([VOCAB])
    this.self = []
    this.staging = device.createBuffer({ size: BATCH * 4, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST })
    this.work = []
  }

  linear(pass, name, x, out, rows, at = 0) {
    const w = (s) => this.weights.get(`model.decoder.${name}.${s}`)
    this.k.linear(pass, { weight: w('weight'), scales: w('scales'), biases: w('biases'), x, out, rows, at })
  }
  normalize(pass, name, x, out, rows) {
    this.k.norm(pass, { weight: this.weights.get(`model.decoder.${name}.weight`), x, out, rows })
  }

  reserve(frames, rows) {
    if (!this.self.length)
      this.self = Array.from({ length: LAYERS }, () => [this.k.tensor([POSITIONS, KV]), this.k.tensor([POSITIONS, KV])])
    if (rows > this.prompted) {
      for (const t of this.work) t.buffer.destroy()
      this.prompted = rows
      this.work = [WIDTH, WIDTH, 3 * WIDTH, 3 * WIDTH].map((w) => this.k.tensor([rows, w]))
    }
    if (frames > this.frames) {
      for (const t of this.cross.flat()) t.buffer.destroy()
      this.frames = frames
      this.cross = Array.from({ length: LAYERS + 1 }, () => [this.k.tensor([frames, WIDTH]), this.k.tensor([frames, WIDTH])])
    }
  }

  // Frees the caches and working buffers. The next run allocates them again.
  release() {
    for (const t of [...this.self.flat(), ...this.cross.flat(), ...this.work]) t.buffer.destroy()
    this.self = []
    this.cross = []
    this.work = []
    this.frames = this.prompted = 0
  }

  // Keys and values of the audio for every layer. The last pair holds the projected memory and a scratch tensor.
  attend(pass, encoded, frames) {
    const [memory, scratch] = this.cross[LAYERS]
    this.linear(pass, 'proj', encoded, memory, frames)
    for (let i = 0; i < LAYERS; i++) {
      const [key, value] = this.cross[i]
      this.linear(pass, `layers.${i}.encoder_attn.k_proj`, memory, scratch, frames)
      this.normalize(pass, `layers.${i}.encoder_attn.k_norm`, scratch, key, frames * HEADS)
      this.linear(pass, `layers.${i}.encoder_attn.v_proj`, memory, value, frames)
    }
  }

  // Reads tokens[at, at + rows) and writes the next token to tokens[at + rows].
  step(pass, at, rows, frames) {
    const { k, turn, tokens } = this
    const [x, normed, a, b] = this.work
    const table = (s) => this.weights.get('model.decoder.embed_tokens.' + s)
    const embedding = { weight: table('weight'), scales: table('scales'), biases: table('biases') }
    k.embed(pass, { ...embedding, tokens, at, out: x, rows })
    for (let i = 0; i < LAYERS; i++) {
      const p = 'layers.' + i
      const w = (name) => this.weights.get(`model.decoder.${p}.${name}.weight`)
      const [keys, values] = this.self[i]
      const turned = { rows, turn, at }
      this.normalize(pass, p + '.input_layernorm', x, normed, rows)
      this.linear(pass, p + '.self_attn.q_proj', normed, a, rows)
      k.rope(pass, { weight: w('self_attn.q_norm'), x: a, out: b, heads: HEADS, ...turned })
      this.linear(pass, p + '.self_attn.k_proj', normed, a, rows)
      k.rope(pass, { weight: w('self_attn.k_norm'), x: a, out: keys, heads: KV_HEADS, to: at, ...turned })
      this.linear(pass, p + '.self_attn.v_proj', normed, values, rows, at)
      k.attention(pass, { q: b, k: keys, v: values, out: normed, queries: rows, keys: at + rows, heads: HEADS,
        kvHeads: KV_HEADS, D, causal: true, past: at })
      this.linear(pass, p + '.self_attn.o_proj', normed, a, rows)
      k.add(pass, a, x, rows * WIDTH)

      this.normalize(pass, p + '.post_attention_layernorm', x, normed, rows)
      this.linear(pass, p + '.encoder_attn.q_proj', normed, a, rows)
      this.normalize(pass, p + '.encoder_attn.q_norm', a, b, rows * HEADS)
      const [key, value] = this.cross[i]
      k.attention(pass, { q: b, k: key, v: value, out: normed, queries: rows, keys: frames, heads: HEADS, D })
      this.linear(pass, p + '.encoder_attn.o_proj', normed, a, rows)
      k.add(pass, a, x, rows * WIDTH)

      this.normalize(pass, p + '.final_layernorm', x, normed, rows)
      this.linear(pass, p + '.mlp.gate_proj', normed, a, rows)
      this.linear(pass, p + '.mlp.up_proj', normed, b, rows)
      k.gate(pass, b, a, rows * 3 * WIDTH)
      this.linear(pass, p + '.mlp.down_proj', a, normed, rows)
      k.add(pass, normed, x, rows * WIDTH)
    }
    this.normalize(pass, 'norm', x, normed, rows)
    k.linear(pass, { ...embedding, x: slice(normed, rows - 1, 1, WIDTH), out: this.logits, rows: 1 })
    k.argmax(pass, { x: this.logits, tokens, at: at + rows })
  }

  // Greedy decode of an encoding [T, 768]; returns token ids without the end token.
  async run(encoded, prompt, limit = 511) {
    const frames = encoded.shape[0]
    this.reserve(frames, prompt.length)
    this.device.queue.writeBuffer(this.tokens.buffer, 0, Uint32Array.from(prompt))
    const out = []
    const budget = Math.min(limit, POSITIONS - prompt.length)
    let at = 0
    while (out.length < budget) {
      const steps = Math.min(BATCH, budget - out.length)
      const first = prompt.length + out.length
      this.k.submit(
        (pass) => {
          if (!at) this.attend(pass, encoded, frames)
          for (let i = 0; i < steps; i++) {
            const rows = at ? 1 : prompt.length
            this.step(pass, at, rows, frames)
            at += rows
          }
        },
        (encoder) => encoder.copyBufferToBuffer(this.tokens.buffer, first * 4, this.staging, 0, steps * 4),
      )
      await this.staging.mapAsync(GPUMapMode.READ)
      const got = Array.from(new Uint32Array(this.staging.getMappedRange(), 0, steps))
      this.staging.unmap()
      const end = got.indexOf(END)
      if (end >= 0) return out.concat(got.slice(0, end))
      out.push(...got)
    }
    return out
  }
}
