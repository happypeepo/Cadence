import { load, transcribe, tensor, rateTensor } from './engine.js'
import { Stream, process as apply, join, turn_features } from './cadence.js'

const now = () => performance.timeOrigin + performance.now()
const append = (a, b) => {
  const out = new Float32Array(a.length + b.length)
  out.set(a)
  out.set(b, a.length)
  return out
}
let engine, recording
class Recording {
  constructor(data) {
    this.options = data
    this.input = new Stream(data.rate)
    this.reset()
    this.waiting = data.wake
    this.timing = {
      audio: 0,
      features: 0,
      encoder: 0,
      decoder: 0,
      post: 0,
      processing: 0,
      segments: 0,
      frames: 0,
    }
    this.text = ''
    this.state = tensor(new Float32Array(256), [2, 1, 128])
    this.context = new Float32Array(64)
    this.sr = rateTensor()
    this.lastSpeech = null
    this.tail = new Float32Array()
  }
  reset() {
    this.gate?.free()
    this.gate = new Stream(16000)
    this.buffer ??= new Float32Array(31 * 16000)
    this.pcm = this.buffer.subarray(0, 0)
    this.offset = 0
    this.speech = false
  }
  async segment(end, reason) {
    const pcm = this.pcm.slice(0, end)
    this.buffer.copyWithin(0, end, this.pcm.length)
    this.pcm = this.buffer.subarray(0, this.pcm.length - pcm.length)
    this.offset += pcm.length
    if (pcm.length < 1600 || !pcm.some((x) => x !== 0) || (this.waiting && !this.speech)) return
    const { mode, rules, commands } = this.options
    postMessage({ stage: reason })
    const r = await transcribe(engine, pcm, this.waiting ? 'en' : this.options.lang, mode)
    const t = this.timing
    for (const k of ['features', 'encoder', 'decoder']) t[k] += r[k]
    t.segments++
    postMessage({ stage: 'Post-processing' })
    const start = now()
    let text = r.text
    if (this.waiting) {
      const phrase = /^hey[ ,]+cadence\b[\s,.:!?-]*/i
      if (!phrase.test(text)) {
        postMessage({ stage: 'Listening for “hey cadence”' })
        return
      }
      this.waiting = false
      postMessage({ activated: true, stage: 'Wake phrase detected' })
      text = text.replace(phrase, '')
    }
    if (!text) return
    const date = new Date()
    const local = new Date(date.getTime() - date.getTimezoneOffset() * 60000).toISOString()
    const result = JSON.parse(
      apply(text, JSON.stringify(rules), local.slice(0, 10), local.slice(11, 16), commands),
    )
    if (result.language) this.options.lang = result.language
    if (result.text) this.text = join(this.text, result.text, this.options.lang)
    t.post += now() - start
    postMessage({ segment: result, stage: 'Transcript ready', timing: t, lastSpeech: this.lastSpeech })
  }
  async chunk(samples, final = false) {
    const start = now()
    const block = final ? this.input.finish() : this.input.resample(samples)
    const t = this.timing
    t.audio += block.length / 16000
    const audio = append(this.tail, block)
    this.tail = audio.slice(audio.length - (audio.length % 512))
    t.processing += now() - start
    let lastProb = 0
    for (let i = 0; i + 512 <= audio.length; i += 512) {
      const then = now()
      const frame = audio.subarray(i, i + 512)
      const result = await engine.vad.run({
        input: tensor(append(this.context, frame), [1, 576]),
        state: this.state,
        sr: this.sr,
      })
      this.state.dispose()
      this.state = result.stateN
      this.context.set(frame.subarray(448))
      lastProb = result.output.data[0]
      result.output.dispose()
      t.frames++
      const event = this.gate.frame(lastProb)
      if (lastProb >= 0.5) this.lastSpeech = this.options.start + t.frames * 32
      if (event === 'speech') this.speech = true
      const cuts = this.gate.cuts(frame)
      this.buffer.set(frame, this.pcm.length)
      this.pcm = this.buffer.subarray(0, this.pcm.length + frame.length)
      let boundary = false
      if (event === 'check') {
        postMessage({ stage: 'Smart Turn' })
        const end = Math.max(0, this.pcm.length - 5600)
        const mel = turn_features(this.pcm.subarray(Math.max(0, end - 128000), end))
        const { logits } = await engine.turn.run({ input_features: tensor(mel, [1, 80, 800]) })
        boundary = this.gate.complete(logits.data[0])
        postMessage({ turn: logits.data[0] })
        logits.dispose()
      }
      t.processing += now() - then
      if ((boundary || event === 'end') && this.options.live) {
        await this.segment(this.pcm.length, boundary ? 'Smart Turn boundary' : 'Silence timeout')
        this.reset()
      } else if (cuts.length) {
        await this.segment(cuts[0] - this.offset, 'Pause / length boundary')
      }
    }
    if (audio.length >= 512) postMessage({ frames: t.frames, vad: lastProb, active: this.speech })
    if (final) {
      this.pcm = append(this.pcm, this.tail)
      await this.segment(this.pcm.length, 'Final segment')
      this.gate.free()
      this.state.dispose()
      this.sr.dispose()
      postMessage({ done: true, timing: t, transcript: this.text, lastSpeech: this.lastSpeech })
    }
  }
}

let queue = Promise.resolve()
onmessage = ({ data }) => {
  queue = queue
    .then(async () => {
      if (data.type === 'load') engine = await load(data.backend, data.assets)
      if (data.type === 'start') recording = new Recording(data)
      if (data.type === 'pcm') {
        if (data.channels?.length) {
          for (const channel of data.channels) {
            for (let i = 0; i < data.audio.length; i++) data.audio[i] += channel[i]
          }
          for (let i = 0; i < data.audio.length; i++) data.audio[i] /= data.channels.length + 1
        }
        if (data.noise) {
          let seed = 42,
            energy = 0
          for (const x of data.audio) energy += x * x
          const scale = Math.sqrt((3 * energy) / data.audio.length) * 10 ** (-data.noise / 20)
          for (let i = 0; i < data.audio.length; i++) {
            seed = (1664525 * seed + 1013904223) >>> 0
            data.audio[i] += (seed / 2147483648 - 1) * scale
          }
        }
        // Process even a long file in bounded blocks.
        for (let i = 0; i < data.audio.length; i += 32768)
          await recording.chunk(data.audio.subarray(i, i + 32768))
      }
      if (data.type === 'stop') {
        await recording.chunk(null, true)
        recording = null
        engine.release()
      }
    })
    .catch((error) => {
      postMessage({ error: String(error?.message || error), trace: error?.stack })
      self.close()
    })
}
