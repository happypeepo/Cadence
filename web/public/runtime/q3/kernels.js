// WebGPU kernels for Cohere Transcribe Nano with 3-bit weights. Weights stay packed in GPU memory:
// shaders unpack a few codes into registers and never write a dequantized copy.
// A tensor is { buffer, offset, size, shape }. Data is FP32 unless noted. The last binding is always the output.

export async function createDevice() {
  const adapter = await navigator.gpu?.requestAdapter({ powerPreference: 'high-performance' })
  if (!adapter) throw Error('No WebGPU adapter. Select WASM CPU and retry.')
  return adapter.requestDevice()
}

// MLX packs codes as a little-endian bit stream: 32 three-bit codes in 3 words, four runs of 8 codes in 24 bits.
const quantized = /* wgsl */ `
fn wide(word: u32, i: u32) -> f32 { return bitcast<f32>((word >> ((i & 1) * 16)) << 16); } // BF16
fn low(run: u32) -> vec4f { return vec4f((vec4u(run) >> vec4u(0, 3, 6, 9)) & vec4u(7)); }
fn high(run: u32) -> vec4f { return vec4f((vec4u(run) >> vec4u(12, 15, 18, 21)) & vec4u(7)); }
`
const range = (n, f) => Array.from({ length: n }, (_, i) => f(i)).join('\n')

// y = x * W^T + bias. Each invocation computes one output feature for ROWS input rows, so unpacking is shared.
const linear = (ROWS, bias) => /* wgsl */ `
struct P { rows: u32, inputs: u32, outputs: u32, words: u32, groups: u32, at: u32 }
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<storage, read> weight: array<u32>;
@group(0) @binding(2) var<storage, read> scales: array<u32>;
@group(0) @binding(3) var<storage, read> biases: array<u32>;
@group(0) @binding(4) var<storage, read> x: array<vec4f>;
${bias ? '@group(0) @binding(5) var<storage, read> bias: array<f32>;' : ''}
@group(0) @binding(${bias ? 6 : 5}) var<storage, read_write> y: array<f32>;
${quantized}
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3u) {
  let o = id.x;
  if (o >= p.outputs) { return; }
  let first = id.y * ${ROWS};
  let stride = p.inputs / 4;
  ${range(ROWS, (r) => `let r${r} = min(first + ${r}, p.rows - 1) * stride; var s${r} = 0.0;`)}
  let blocks = p.words / 3;
  let per = blocks / p.groups;
  for (var b = 0u; b < blocks; b++) {
    let g = o * p.groups + b / per;
    let scale = wide(scales[g / 2], g);
    let shift = vec4f(wide(biases[g / 2], g));
    let w = o * p.words + b * 3;
    let a0 = weight[w]; let a1 = weight[w + 1]; let a2 = weight[w + 2];
    let runs = vec4u(a0, (a0 >> 24) | (a1 << 8), (a1 >> 16) | (a2 << 16), a2 >> 8);
    for (var i = 0u; i < 4; i++) {
      let v = low(runs[i]) * scale + shift;
      let u = high(runs[i]) * scale + shift;
      let c = b * 8 + i * 2;
      ${range(ROWS, (r) => `s${r} += dot(v, x[r${r} + c]) + dot(u, x[r${r} + c + 1]);`)}
    }
  }
  let extra = ${bias ? 'bias[o]' : '0.0'};
  ${range(ROWS, (r) => `if (first + ${r} < p.rows) { y[(p.at + first + ${r}) * p.outputs + o] = s${r} + extra; }`)}
}`

// Dense FP32 matrix for the convolution front end: [time * F, C] -> [time, C, F] with SiLU.
const ROWS = 8
const pointwise = () => /* wgsl */ `
struct P { rows: u32, channels: u32, bands: u32 }
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<storage, read> weight: array<vec4f>;
@group(0) @binding(2) var<storage, read> bias: array<f32>;
@group(0) @binding(3) var<storage, read> x: array<vec4f>;
@group(0) @binding(4) var<storage, read_write> y: array<f32>;
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3u) {
  let c = id.x;
  let first = id.y * ${ROWS};
  let n = p.channels / 4;
  ${range(ROWS, (r) => `let r${r} = min(first + ${r}, p.rows - 1) * n; var s${r} = bias[c];`)}
  for (var i = 0u; i < n; i++) {
    let w = weight[c * n + i];
    ${range(ROWS, (r) => `s${r} += dot(w, x[r${r} + i]);`)}
  }
  ${range(
    ROWS,
    (r) => `if (first + ${r} < p.rows) {
    let row = first + ${r};
    let v = s${r} / (1 + exp(-s${r}));
    if (p.bands == 0) { y[row * p.channels + c] = v; }
    else { y[(row / p.bands) * p.bands * p.channels + c * p.bands + row % p.bands] = v; }
  }`,
  )}
}`

// 3x3 convolution with stride 2 and zero padding, [T, F, inputs] -> [T / 2, F / 2, C], one input channel per output.
const conv = (depthwise) => /* wgsl */ `
struct P { frames: u32, bands: u32, channels: u32 }
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<storage, read> weight: array<f32>;
@group(0) @binding(2) var<storage, read> bias: array<f32>;
@group(0) @binding(3) var<storage, read> x: array<f32>;
@group(0) @binding(4) var<storage, read_write> y: array<f32>;
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3u) {
  let c = id.x;
  let f = id.y;
  let t = id.z;
  var s = bias[c];
  for (var i = 0u; i < 3; i++) {
    let row = 2 * t + i - 1; // wraps below zero, so one comparison covers both ends
    if (row >= p.frames) { continue; }
    for (var j = 0u; j < 3; j++) {
      let band = 2 * f + j - 1;
      if (band >= p.bands) { continue; }
      s += weight[(c * 3 + i) * 3 + j] * x[${depthwise ? '(row * p.bands + band) * p.channels + c' : 'row * p.bands + band'}];
    }
  }
  y[(t * (p.bands / 2) + f) * p.channels + c] = ${depthwise ? 's' : 's / (1 + exp(-s))'};
}`

const EPS = '2.44140625e-10'
// RMS normalization of rows of D values. With ROPE, rows are attention heads that also get their position rotated in.
const norm = (D, rope) => /* wgsl */ `
struct P { rows: u32, heads: u32, at: u32, to: u32 }
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<storage, read> weight: array<vec4f>;
@group(0) @binding(2) var<storage, read> x: array<vec4f>;
${rope ? '@group(0) @binding(3) var<storage, read> turn: array<vec4f>; // per position: cosines, then sines' : ''}
@group(0) @binding(${rope ? 4 : 3}) var<storage, read_write> y: array<vec4f>;
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3u) {
  if (id.x >= p.rows) { return; }
  let at = id.x * ${D / 4};
  var sum = 0.0;
  for (var i = 0u; i < ${D / 4}; i++) { sum += dot(x[at + i], x[at + i]); }
  let scale = inverseSqrt(sum / ${D} + ${EPS});
  ${
    rope
      ? `let pos = (p.at + id.x / p.heads) * ${D / 4};
  let to = p.to * p.heads * ${D / 4} + at;
  for (var i = 0u; i < ${D / 8}; i++) {
    let a = x[at + i] * weight[i] * scale;
    let b = x[at + i + ${D / 8}] * weight[i + ${D / 8}] * scale;
    let c = turn[pos + i];
    let s = turn[pos + i + ${D / 8}];
    y[to + i] = a * c - b * s;
    y[to + i + ${D / 8}] = a * s + b * c;
  }`
      : `for (var i = 0u; i < ${D / 4}; i++) { y[at + i] = x[at + i] * weight[i] * scale; }`
  }
}`

// Scaled dot-product attention. One workgroup handles one query of one head: its invocations split the keys,
// then the output features, so a lone decoder query still runs in parallel. Scores stay in workgroup memory.
// A causal query at row t sees keys up to t + past.
export const MAX_KEYS = 512
const attention = (D, causal) => /* wgsl */ `
struct P { queries: u32, keys: u32, heads: u32, kvHeads: u32, past: u32 }
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<storage, read> q: array<vec4f>;
@group(0) @binding(2) var<storage, read> k: array<vec4f>;
@group(0) @binding(3) var<storage, read> v: array<vec4f>;
@group(0) @binding(4) var<storage, read_write> y: array<vec4f>;
const N = ${D / 4}u;
const SIZE = ${D / 2}u; // two invocations per output vector, each summing half of the keys
var<workgroup> score: array<f32, ${MAX_KEYS}>;
var<workgroup> top: array<f32, SIZE>;
var<workgroup> half: array<vec4f, SIZE>;
var<workgroup> total: array<f32, SIZE>;
@compute @workgroup_size(SIZE)
fn main(@builtin(workgroup_id) group: vec3u, @builtin(local_invocation_index) id: u32) {
  let at = (group.y * p.heads + group.x) * N;
  let head = group.x * p.kvHeads / p.heads;
  let keys = ${causal ? 'min(p.keys, group.y + p.past + 1)' : 'p.keys'};
  var m = -1e30;
  for (var t = id; t < keys; t += SIZE) {
    let row = (t * p.kvHeads + head) * N;
    var s = 0.0;
    for (var i = 0u; i < N; i++) { s += dot(q[at + i], k[row + i]); }
    s *= ${D ** -0.5};
    score[t] = s;
    m = max(m, s);
  }
  top[id] = m;
  workgroupBarrier();
  for (var i = 0u; i < SIZE; i++) { m = max(m, top[i]); }
  let i = id % N;
  var sum = vec4f();
  var weight = 0.0;
  for (var t = id / N; t < keys; t += 2) {
    let w = exp(score[t] - m);
    weight += w;
    sum += w * v[(t * p.kvHeads + head) * N + i];
  }
  half[id] = sum;
  total[id] = weight;
  workgroupBarrier();
  if (id < N) { y[at + i] = (half[id] + half[id + N]) / (total[id] + total[id + N]); }
}`

// Token ids at tokens[from...] -> their embeddings, unpacked from the quantized table.
const embed = () => /* wgsl */ `
struct P { rows: u32, width: u32, words: u32, groups: u32, at: u32 }
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<storage, read> weight: array<u32>;
@group(0) @binding(2) var<storage, read> scales: array<u32>;
@group(0) @binding(3) var<storage, read> biases: array<u32>;
@group(0) @binding(4) var<storage, read> tokens: array<u32>;
@group(0) @binding(5) var<storage, read_write> y: array<vec4f>;
${quantized}
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3u) {
  let c = id.x;
  if (c >= p.width / 4) { return; }
  let token = tokens[p.at + id.y];
  let bit = c * 12;
  let word = token * p.words + bit / 32;
  let shift = bit % 32;
  var run = weight[word] >> shift;
  if (shift > 20) { run |= weight[word + 1] << (32 - shift); }
  let g = token * p.groups + c * 4 * p.groups / p.width;
  y[id.y * (p.width / 4) + c] = low(run) * wide(scales[g / 2], g) + wide(biases[g / 2], g);
}`

// tokens[at] = index of the largest logit, the first one on ties.
const argmax = () => /* wgsl */ `
struct P { size: u32, at: u32 }
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<storage, read> x: array<f32>;
@group(0) @binding(2) var<storage, read_write> tokens: array<u32>;
var<workgroup> best: array<u32, 64>;
@compute @workgroup_size(64)
fn main(@builtin(local_invocation_index) id: u32) {
  let n = p.size / 64;
  var top = id * n;
  for (var i = top + 1; i < (id + 1) * n; i++) { if (x[i] > x[top]) { top = i; } }
  best[id] = top;
  workgroupBarrier();
  if (id == 0) {
    for (var i = 1u; i < 64; i++) { if (x[best[i]] > x[top]) { top = best[i]; } }
    tokens[p.at] = top;
  }
}`

const elementwise = (body) => /* wgsl */ `
struct P { size: u32 }
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<storage, read> x: array<vec4f>;
@group(0) @binding(2) var<storage, read_write> y: array<vec4f>;
@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) id: vec3u, @builtin(num_workgroups) n: vec3u) {
  let i = id.y * n.x * 256 + id.x;
  if (i < p.size) { y[i] = ${body}; }
}`

// The conformer convolution after its first projection: GLU, depthwise convolution over time, batch norm, SiLU.
const mix = (KERNEL) => /* wgsl */ `
struct P { frames: u32, width: u32 }
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<storage, read> weight: array<f32>;
@group(0) @binding(2) var<storage, read> bias: array<f32>;
@group(0) @binding(3) var<storage, read> mean: array<f32>;
@group(0) @binding(4) var<storage, read> variance: array<f32>;
@group(0) @binding(5) var<storage, read> gain: array<f32>;
@group(0) @binding(6) var<storage, read> shift: array<f32>;
@group(0) @binding(7) var<storage, read> x: array<f32>;
@group(0) @binding(8) var<storage, read_write> y: array<f32>;
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3u) {
  let c = id.x;
  let t = id.y;
  if (c >= p.width) { return; }
  var s = bias[c];
  for (var i = 0u; i < ${KERNEL}; i++) {
    let row = t + i - ${KERNEL >> 1};
    if (row >= p.frames) { continue; }
    let at = row * 2 * p.width + c;
    s += weight[c * ${KERNEL} + i] * x[at] / (1 + exp(-x[at + p.width]));
  }
  s = (s - mean[c]) * inverseSqrt(variance[c] + 1e-5) * gain[c] + shift[c];
  y[t * p.width + c] = s / (1 + exp(-s));
}`

const SLOT = 256 // minUniformBufferOffsetAlignment

export class Kernels {
  constructor(device) {
    this.device = device
    this.pipelines = new Map()
    this.groups = new Map() // reused bind groups
    this.ids = new WeakMap() // buffer -> number, for their keys
    this.params = new ArrayBuffer(4096 * SLOT)
    this.uniforms = device.createBuffer({
      size: this.params.byteLength,
      usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST,
    })
    this.used = 0
  }

  tensor(shape) {
    const size = shape.reduce((a, b) => a * b, 4)
    const buffer = this.device.createBuffer({
      size,
      usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC | GPUBufferUsage.COPY_DST,
    })
    return { buffer, offset: 0, size, shape }
  }

  upload(data, shape) {
    const t = this.tensor([Math.ceil(data.byteLength / 4)])
    const whole = data.byteLength % 4 ? new Uint8Array(t.size) : data
    if (whole !== data) whole.set(new Uint8Array(data.buffer, data.byteOffset, data.byteLength))
    this.device.queue.writeBuffer(t.buffer, 0, whole)
    return { ...t, shape }
  }

  async read(t, Type = Float32Array) {
    const copy = this.device.createBuffer({ size: t.size, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST })
    const encoder = this.device.createCommandEncoder()
    encoder.copyBufferToBuffer(t.buffer, t.offset, copy, 0, t.size)
    this.device.queue.submit([encoder.finish()])
    await copy.mapAsync(GPUMapMode.READ)
    const data = new Type(copy.getMappedRange().slice(0))
    copy.destroy()
    return data
  }

  // Records and submits one compute pass. Uniform slots are written before the commands that read them.
  // `copy`, when given, adds buffer copies after the pass.
  submit(record, copy) {
    const encoder = this.device.createCommandEncoder()
    const pass = encoder.beginComputePass()
    this.used = 0
    record(pass)
    pass.end()
    copy?.(encoder)
    this.device.queue.writeBuffer(this.uniforms, 0, this.params, 0, this.used * SLOT)
    this.device.queue.submit([encoder.finish()])
  }

  id(buffer) {
    if (!this.ids.has(buffer)) this.ids.set(buffer, (this.lastId = (this.lastId ?? 0) + 1))
    return this.ids.get(buffer)
  }

  run(pass, key, code, params, tensors, x, y = 1, z = 1) {
    let entry = this.pipelines.get(key)
    if (!entry) {
      const layout = this.device.createBindGroupLayout({
        entries: [
          { binding: 0, visibility: GPUShaderStage.COMPUTE, buffer: { type: 'uniform', hasDynamicOffset: true } },
          ...tensors.map((_, i) => ({
            binding: i + 1,
            visibility: GPUShaderStage.COMPUTE,
            buffer: { type: i === tensors.length - 1 ? 'storage' : 'read-only-storage' },
          })),
        ],
      })
      const pipeline = this.device.createComputePipeline({
        layout: this.device.createPipelineLayout({ bindGroupLayouts: [layout] }),
        compute: { module: this.device.createShaderModule({ code: code() }) },
      })
      this.pipelines.set(key, (entry = { layout, pipeline }))
    }
    const name = key + tensors.map((t) => `|${this.id(t.buffer)}:${t.offset}:${t.size}`).join('')
    let group = this.groups.get(name)
    if (!group) {
      if (this.groups.size >= 8192) this.groups.clear() // segments of many different lengths
      group = this.device.createBindGroup({
        layout: entry.layout,
        entries: [{ buffer: this.uniforms, offset: 0, size: 64 }, ...tensors].map((t, binding) => ({
          binding,
          resource: { buffer: t.buffer, offset: t.offset, size: t.size },
        })),
      })
      this.groups.set(name, group)
    }
    const offset = this.used++ * SLOT
    new Uint32Array(this.params, offset, params.length).set(params)
    pass.setPipeline(entry.pipeline)
    pass.setBindGroup(0, group, [offset])
    pass.dispatchWorkgroups(x, y, z)
  }

  // `at` is the first output row.
  linear(pass, { weight, scales, biases, bias, x, out, rows, at = 0 }) {
    const [outputs, words] = weight.shape
    const step = rows < ROWS / 2 ? 1 : ROWS
    this.run(
      pass,
      'linear' + step + !!bias,
      () => linear(step, bias),
      [rows, (words * 32) / 3, outputs, words, scales.shape[1], at],
      [weight, scales, biases, x, ...(bias ? [bias] : []), out],
      Math.ceil(outputs / 64),
      Math.ceil(rows / step),
    )
  }

  conv(pass, depthwise, { weight, bias, x, out, frames, bands }) {
    const channels = weight.shape[0]
    this.run(pass, 'conv' + depthwise, () => conv(depthwise), [frames, bands, channels], [weight, bias, x, out],
      channels / 64, bands / 2, Math.ceil(frames / 2))
  }

  // bands > 0 also moves each frame's channels in front of its bands.
  pointwise(pass, { weight, bias, x, out, rows, bands = 0 }) {
    const channels = weight.shape[0]
    this.run(pass, 'pointwise', pointwise, [rows, channels, bands], [weight, bias, x, out],
      channels / 64, Math.ceil(rows / ROWS))
  }

  norm(pass, { weight, x, out, rows }) {
    const D = weight.shape[0]
    this.run(pass, 'norm' + D, () => norm(D, false), [rows], [weight, x, out], Math.ceil(rows / 64))
  }

  // Queries or keys: [T, heads, D], normalized and rotated for positions `at` onward, written to rows `to` onward.
  rope(pass, { weight, x, out, rows, heads, turn, at = 0, to = 0 }) {
    const D = weight.shape[0]
    this.run(pass, 'rope' + D, () => norm(D, true), [rows * heads, heads, at, to], [weight, x, turn, out],
      Math.ceil((rows * heads) / 64))
  }

  attention(pass, { q, k, v, out, queries, keys, heads, kvHeads = heads, D, causal = false, past = 0 }) {
    if (keys > MAX_KEYS) throw Error('Audio segment is too long')
    this.run(pass, 'attention' + D + causal, () => attention(D, causal), [queries, keys, heads, kvHeads, past],
      [q, k, v, out], heads, queries)
  }

  // y += x * scale, or y = silu(y) * x
  elementwise(pass, body, x, y, size) {
    const groups = Math.ceil(size / 4 / 256)
    const rows = Math.ceil(groups / 65535)
    this.run(pass, body, () => elementwise(body), [size / 4], [x, y], Math.ceil(groups / rows), rows)
  }
  add(pass, x, y, size, scale = 1) {
    this.elementwise(pass, scale === 1 ? 'y[i] + x[i]' : `y[i] + x[i] * ${scale}`, x, y, size)
  }
  gate(pass, x, y, size) {
    this.elementwise(pass, 'y[i] / (1 + exp(-y[i])) * x[i]', x, y, size)
  }

  embed(pass, { weight, scales, biases, tokens, at, out, rows }) {
    const words = weight.shape[1]
    const width = (words * 32) / 3
    this.run(pass, 'embed', embed, [rows, width, words, scales.shape[1], at], [weight, scales, biases, tokens, out],
      Math.ceil(width / 256), rows)
  }

  argmax(pass, { x, tokens, at }) {
    this.run(pass, 'argmax', argmax, [x.size / 4, at], [x, tokens], 1)
  }

  mix(pass, { weight, bias, mean, variance, gain, shift, x, out, rows }) {
    const [width, kernel] = weight.shape
    this.run(pass, 'mix' + kernel, () => mix(kernel), [rows, width],
      [weight, bias, mean, variance, gain, shift, x, out], Math.ceil(width / 64), rows)
  }
}

// `rows` rows of a [*, width] FP32 tensor, starting at `from`. The byte offset must stay a multiple of 256.
export const slice = (t, from, rows, width) => ({
  buffer: t.buffer,
  offset: t.offset + from * width * 4,
  size: rows * width * 4,
  shape: [rows, width],
})

// Cosines then sines for each position, as MLX's non-traditional RoPE pairs i with i + D / 2.
export function ropeTable(positions, D) {
  const half = D / 2
  const table = new Float32Array(positions * D)
  for (let t = 0; t < positions; t++)
    for (let i = 0; i < half; i++) {
      const angle = t * 10000 ** (-i / half)
      table[t * D + i] = Math.cos(angle)
      table[t * D + half + i] = Math.sin(angle)
    }
  return table
}
