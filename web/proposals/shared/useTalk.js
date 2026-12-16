import { useEffect, useRef } from 'react'
import useEngine from '../../lib/useEngine'
import { engine } from './motion'

const plain = [
  [/blocked|permission/i, 'Your browser is blocking the microphone. Allow it from the icon beside the web address, then try again. You can also open a recording.'],
  [/not found|no.*device/i, 'No microphone found. Plug one in or open a recording.'],
  [/HTTPS|modern browser|WebAssembly enabled/i, 'This browser can’t run Cadence. Try a recent version of Chrome, Edge or Safari.'],
  [/network|fetch|download|offline|connection|HTTP \d|load failed/i, 'The download stopped. Check your connection and try again. Finished parts are kept.'],
  [/64 MB|ten minutes|separated by/i, null], // already plain
  [/decode|unsupported recording/i, 'Cadence can’t read that file. Try a WAV, MP3 or M4A.'],
  [/backlog/i, 'Your device fell behind. Try a shorter recording.'],
]
const friendly = (text) => {
  if (!text) return ''
  const hit = plain.find(([re]) => re.test(text))
  return hit ? hit[1] || text : 'Cadence stopped unexpectedly. Start it again. If that fails, close some other tabs first.'
}
// The production engine, described the way a visitor would describe it.
export default function useTalk() {
  const e = useEngine(), levels = useRef(new Float32Array(105)), tap = useRef()
  // useEngine paints 105 bars through a 2D context. This stand-in catches those heights so each design can draw its own.
  tap.current ||= { getContext: () => ({ clearRect() {}, fillRect: (x, y, w, h) => { levels.current[Math.round(x / 6)] = Math.max(0, (h - 2) / 96) } }) }
  e.canvas.current = tap.current
  const stage = e.loading ? 'preparing'
    : e.status === 'requesting' ? 'asking'
    : e.status === 'listening' ? 'waiting'
    : e.status === 'recording' ? 'listening'
    : e.busy ? 'writing'
    : !e.usable ? 'cold'
    : e.metrics ? 'done' : 'ready'
  const open = ['asking', 'waiting', 'listening'].includes(stage)
  useEffect(() => {
    engine.working = stage === 'writing' || (stage === 'preparing' && e.phase !== 'Downloading')
    if (!open) levels.current.fill(0)
    return () => { engine.working = false }
  }, [stage, open, e.phase])
  const { total, completed, rate } = e.info
  return {
    ...e,
    stage,
    open,
    levels,
    level: () => levels.current[104] || 0,
    problem: friendly(e.error),
    here: e.cached >= e.weights, // already downloaded on an earlier visit
    size: Math.round((e.weights + 16e6) / 1e7) * 10,
    progress: stage === 'preparing' ? (total ? completed / total : 0) : e.usable ? 1 : 0,
    left: e.phase === 'Downloading' && rate > 0 ? Math.ceil((total - completed) / rate) : null,
    wake: e.method === 'Wake phrase',
    setWake: (on) => e.control(on ? 'Wake phrase' : 'Toggle'),
    act: () => (open ? e.stop() : stage === 'cold' ? e.load() : ['ready', 'done'].includes(stage) && e.record()),
  }
}
export const wait = (s) => (s == null ? '' : s < 60 ? `about ${Math.max(5, Math.ceil(s / 5) * 5)} seconds left` : `about ${Math.ceil(s / 60)} minute${s > 60 ? 's' : ''} left`)
