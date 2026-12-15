class Input extends AudioWorkletProcessor {
  constructor() {
    super()
    this.block = new Float32Array(2048)
    this.offset = 0
    this.port.onmessage = () => {
      this.port.postMessage(this.block.slice(0, this.offset))
      this.port.postMessage(null)
    }
  }
  process([channels]) {
    if (!channels.length) return true
    for (let i = 0; i < channels[0].length; i++) {
      for (const channel of channels) this.block[this.offset] += channel[i] / channels.length
      if (++this.offset === this.block.length) {
        this.port.postMessage(this.block, [this.block.buffer])
        this.block = new Float32Array(2048)
        this.offset = 0
      }
    }
    return true
  }
}
registerProcessor('cadence-input', Input)
