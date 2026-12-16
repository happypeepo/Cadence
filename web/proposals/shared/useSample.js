import { useEffect, useMemo, useRef, useState } from 'react'
import samples from '../../lib/samples.json'
import { isStill } from './motion'
export { samples }

// Word i appears once the voice has spent its share of the recording's energy, so text tracks speech and not the pauses.
function timings(s) {
  const words = s.text.split(' ')
  const energy = s.levels.map((l) => (l > 6 ? l : 0)), total = energy.reduce((a, b) => a + b, 0)
  const letters = words.reduce((n, w) => n + w.length + 1, 0)
  let sum = 0, at = 0, spent = 0
  return words.map((word) => {
    const start = (spent / letters) * total
    spent += word.length + 1
    while (at < energy.length && sum + energy[at] <= start) sum += energy[at++]
    return { word, at: (at / s.levels.length) * s.duration }
  })
}
// A real recording. play() is heard, play(true) runs the same recording silently for a page's opening moment.
export default function useSample(name = 'note') {
  const sample = samples.find((s) => s.name === name), words = useMemo(() => timings(sample), [sample])
  const [playing, set] = useState(false), [shown, show] = useState(0), [failed, fail] = useState(false)
  const time = useRef(0), audio = useRef(), raf = useRef()
  function stop() {
    cancelAnimationFrame(raf.current)
    audio.current?.pause()
    audio.current = null
    set(false)
  }
  function play(silent) {
    stop()
    fail(false)
    // With reduced motion, the silent opening goes straight to its last frame.
    if (silent && isStill()) {
      time.current = sample.duration
      return show(words.length)
    }
    time.current = 0
    show(0)
    set(silent ? 'silent' : 'heard')
    let start = performance.now()
    const a = silent ? null : (audio.current = new Audio('/' + name + '.wav'))
    const tick = (now) => {
      time.current = a ? a.currentTime : (now - start) / 1000
      show(words.filter((w) => w.at <= time.current).length)
      if (time.current >= sample.duration - 0.02 || a?.ended) {
        time.current = sample.duration
        show(words.length)
        audio.current = null
        return set(false)
      }
      raf.current = requestAnimationFrame(tick)
    }
    if (a) a.play().then(() => { if (audio.current === a) raf.current = requestAnimationFrame(tick) }).catch((e) => {
      if (audio.current !== a) return
      stop()
      show(words.length)
      if (e.name !== 'AbortError') fail(true)
    })
    else raf.current = requestAnimationFrame(tick)
  }
  useEffect(() => stop, [name])
  const at = (seconds) => (sample.levels[Math.floor((seconds / sample.duration) * sample.levels.length)] || 0) / 100
  return {
    sample, words, shown, playing, failed, time, play, stop, at,
    heard: playing === 'heard',
    toggle: () => (playing === 'heard' ? stop() : play()),
    level: () => (playing ? at(time.current) : 0),
    text: words.slice(0, shown).map((w) => w.word).join(' '),
  }
}
