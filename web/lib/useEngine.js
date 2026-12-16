import { useState, useEffect, useRef } from 'react'
import { assetsFor, sizeFor, cachedSize } from './assets.mjs'
import { read, score } from './measure.mjs'

const now = () => performance.timeOrigin + performance.now()
const IDLE = 5 * 60000
// After a release, the old service worker answers with the old runtime until the new one takes over.
async function siteUpdate() {
  const registration = await navigator.serviceWorker?.getRegistration()
  await registration?.update()
  const next = registration?.installing || registration?.waiting
  if (!next) return
  await new Promise((resolve) => {
    const check = () => ['activated', 'redundant'].includes(next.state) && resolve()
    next.addEventListener('statechange', check)
    check()
  })
}
const stopTracks = (s) => s?.getTracks().forEach((track) => track.stop())
function rules(value, snippet) {
  return value
    .split('\n')
    .filter((s) => s.trim())
    .map((line) => {
      const i = line.indexOf('=>'),
        key = line.slice(0, i).trim(),
        val = line.slice(i + 2).trim()
      if (i < 1 || !key || !val) throw Error('Enter a trigger and expansion separated by => on each line.')
      return snippet ? { trigger: key, body: val.replaceAll('\\n', '\n') } : { from: [key], to: val }
    })
}
export default function useEngine() {
  const worker = useRef(),
    run = useRef(),
    capture = useRef(),
    canvas = useRef(),
    loaded = useRef(),
    pending = useRef()
  const [phase, setPhase] = useState('Not loaded'),
    [backend, choose] = useState('wasm'),
    [gpu, setGPU] = useState(null)
  const [status, setStatus] = useState('idle'),
    [lang, language] = useState('auto'),
    [mode, style] = useState('verbatim')
  const [info, setInfo] = useState({}),
    [error, fail] = useState(''),
    [cached, cache] = useState([])
  const [text, edit] = useState(''),
    [reports, report] = useState([]),
    [metrics, measure] = useState(null)
  const [events, log] = useState([]),
    [live, signal] = useState({}),
    [network, requests] = useState([])
  const [devices, inputs] = useState([]),
    [device, select] = useState(''),
    [mic, permission] = useState('Not requested')
  const [dict, dictionary] = useState(''),
    [snips, snippets] = useState(''),
    [commands, enable] = useState(false)
  const [history, remember] = useState([]),
    [saving, save] = useState(false),
    [online, connect] = useState(true)
  const [method, control] = useState('Toggle'),
    [speed, rate] = useState(null)
  const busy = status !== 'idle',
    ready = phase === 'Ready',
    sleeping = phase === 'Sleeping',
    loading = !ready && !sleeping && !['Not loaded', 'Failed'].includes(phase),
    usable = ready || sleeping || busy, // a sleeping engine wakes on use
    weights = sizeFor(backend)
  async function updateCache() {
    try {
      const keys = await (await caches.open('cadence-models')).keys()
      cache(keys.map((k) => k.url))
    } catch {
      cache([])
    }
  }
  async function list() {
    try {
      inputs(
        (await navigator.mediaDevices.enumerateDevices()).filter((d) => d.kind === 'audioinput' && d.deviceId),
      )
    } catch {}
  }
  function close() {
    const c = capture.current
    if (!c) return
    capture.current = null
    cancelAnimationFrame(c.draw)
    stopTracks(c.stream)
    c.ctx?.close().catch(() => {})
  }
  function release(message = '') {
    pending.current = null
    worker.current?.terminate()
    worker.current = null
    close()
    run.current = null
    setStatus('idle')
    setPhase(message ? 'Failed' : 'Not loaded')
    fail(message)
    setInfo({})
    signal({})
    updateCache()
  }
  useEffect(() => {
    let active = true
    navigator.gpu
      ?.requestAdapter()
      .then((a) => {
        if (active) {
          setGPU(!!a)
          if (a && !worker.current) choose('webgpu')
        }
      })
      .catch(() => setGPU(false))
    if (!navigator.gpu) setGPU(false)
    const net = () => connect(navigator.onLine)
    const leave = () => {
      if (capture.current) release()
    }
    const visibility = () => {
      if (document.hidden) leave()
    }
    addEventListener('pagehide', leave)
    document.addEventListener('visibilitychange', visibility)
    addEventListener('online', net)
    addEventListener('offline', net)
    navigator.mediaDevices?.addEventListener('devicechange', list)
    navigator.permissions
      ?.query({ name: 'microphone' })
      .then((p) => {
        if (active) permission(p.state)
      })
      .catch(() => {})
    net()
    list()
    updateCache()
    dictionary(read('dictionary', ''))
    snippets(read('snippets', ''))
    remember(read('history', []))
    save(read('saving', false))
    return () => {
      active = false
      pending.current = null
      worker.current?.terminate()
      worker.current = null
      close()
      removeEventListener('pagehide', leave)
      document.removeEventListener('visibilitychange', visibility)
      removeEventListener('online', net)
      removeEventListener('offline', net)
      navigator.mediaDevices?.removeEventListener('devicechange', list)
    }
  }, [])
  function store(key, value) {
    try {
      localStorage.setItem('cadence.' + key, JSON.stringify(value))
    } catch {
      fail('Browser storage unavailable. Changes are temporary.')
    }
  }
  function event(stage) {
    const at = Math.round(now() - run.current.start)
    log((old) => [{ stage, at }, ...old].slice(0, 45))
  }
  function receive({ data: d }) {
    if (d.error) return release(d.error + ' Try WASM CPU, close other tabs or reload the model.')
    if (d.request) requests((old) => [...old, d.request])
    if (d.phase) {
      setPhase(d.phase)
      if (d.phase === 'Ready') {
        loaded.current = d
        updateCache()
      }
      setInfo(d)
    }
    const r = run.current
    if (!r) return
    if (d.stage) event(d.stage)
    if (d.frames !== undefined) {
      if (d.active !== r.active) event(d.active ? 'Speech detected' : 'Listening')
      r.active = d.active
      signal((old) => ({ ...old, ...d }))
      if (r.live && r.sent / r.rate - d.frames * 0.032 > 60)
        return release('Audio backlog exceeded one minute. Try a shorter session.')
    }
    if (d.turn != null) signal((old) => ({ ...old, turn: d.turn }))
    if (d.activated && capture.current && !capture.current.stopping) setStatus('recording')
    if (d.segment) {
      if (d.segment.language) language(d.segment.language)
      if (d.segment.stop) stop()
      if (d.segment.text) {
        r.available = now()
        r.speech = d.lastSpeech
        edit(
          (prev) =>
            prev +
            [prev && !/\s$/.test(prev) && !['ja', 'zh'].includes(r.lang) ? ' ' : '', d.segment.text].join(''),
        )
      }
    }
    if (!d.done) return
    const ms = now() - r.start,
      t = d.timing,
      inference = t.encoder + t.decoder
    const value = {
      ...t,
      offline: r.offline && !navigator.onLine,
      ms,
      inference,
      initMs: loaded.current.initMs,
      backend: loaded.current.backend,
      transfer: loaded.current.transferred,
      weights,
      mode: r.mode,
      source: r.source,
      end: r.live && r.speech ? Math.max(0, r.available - r.speech) : null,
      rtf: inference && t.audio ? inference / 1000 / t.audio : null,
    }
    measure(value)
    if (r.sample) {
      report((prev) =>
        [
          {
            ...value,
            ...score(r.sample.text, d.transcript, ms),
            text: d.transcript,
            clip: r.sample.name,
            noise: r.noise,
          },
          ...prev,
        ].slice(0, 50),
      )
    }
    if (r.challenge) rate({ ...score(r.challenge, d.transcript, ms), ms, text: d.transcript })
    if (r.saving && read('saving', false) && d.transcript && !r.sample) {
      const list = [{ at: Date.now(), text: d.transcript }, ...read('history', [])].slice(0, 100)
      remember(list)
      store('history', list)
    }
    event(d.transcript ? 'Finished' : 'Finished · no text')
    setStatus('idle')
    run.current = null
  }
  async function load() {
    if (!isSecureContext || !window.Worker || !window.WebAssembly || !crypto.subtle)
      return fail('Use a modern browser over HTTPS or localhost with WebAssembly enabled.')
    release()
    setPhase('Loading runtime')
    const id = (pending.current = {})
    // Offline or on a stalled connection, continue with the runtime at hand.
    await Promise.race([siteUpdate().catch(() => {}), new Promise((resolve) => setTimeout(resolve, 10000))])
    if (id === pending.current) spawn()
  }
  // The worker handles messages in order, so a run may start while it is still loading.
  function spawn() {
    try {
      setPhase('Loading runtime')
      fetch('/runtime/mic.js').catch(() => {})
      const w = (worker.current = new Worker('/runtime/worker.js', { type: 'module' }))
      w.onerror = (e) => {
        if (w === worker.current)
          release(e.message || 'Worker unavailable. Reload online or try a different browser.')
      }
      w.onmessage = (ev) => {
        if (w === worker.current) receive(ev)
      }
      w.postMessage({ type: 'load', backend, assets: assetsFor(backend) })
    } catch (e) {
      release(e.message)
    }
  }
  function begin(source, options = {}) {
    if (!usable || run.current) return
    const standard = options.sample || options.challenge
    const r = {
      source,
      offline: !navigator.onLine,
      ...options,
      lang: standard ? 'en' : lang,
      mode,
      commands: !standard && commands,
      saving,
      rules: standard ? {} : { replacements: rules(dict, false), snippets: rules(snips, true) },
      sent: 0,
      start: now(),
    }
    run.current = r
    if (sleeping) spawn()
    fail('')
    signal({})
    log([])
    measure(null)
    event(source)
    return r
  }
  function start(r, sampleRate) {
    r.rate = sampleRate
    worker.current.postMessage({ ...r, type: 'start' })
    event(sampleRate + ' Hz → 16 kHz mono')
  }
  function send(audio, noise) {
    run.current.sent += audio.length
    worker.current.postMessage({ type: 'pcm', audio, noise }, [audio.buffer])
  }
  async function file(file, sample, noise = 0) {
    let r
    try {
      r = begin(sample ? sample.label : 'Audio file', { sample, noise })
      if (!r) return
      setStatus('decoding')
      if (file?.size > 64e6) throw Error('Choose a file under 64 MB.')
      const buffer = await (file || (await fetch('/' + sample.name + '.wav'))).arrayBuffer()
      if (run.current !== r) return
      const decoded = await new OfflineAudioContext(1, 1, 16000).decodeAudioData(buffer)
      if (run.current !== r) return
      if (decoded.duration > 600) throw Error('Choose a clip under ten minutes.')
      start(r, decoded.sampleRate)
      setStatus('transcribing')
      const channels = Array.from({ length: decoded.numberOfChannels }, (_, i) =>
        decoded.getChannelData(i).slice(),
      )
      worker.current.postMessage(
        { type: 'pcm', audio: channels[0], channels: channels.slice(1), noise },
        channels.map((c) => c.buffer),
      )
      worker.current.postMessage({ type: 'stop' })
    } catch (e) {
      if (r && r !== run.current) return
      run.current = null
      setStatus('idle')
      fail(e.message || 'Unsupported recording. Try WAV.')
    }
  }
  function draw(c) {
    const level = new Uint8Array(128)
    const points = Array(105).fill(0)
    function render() {
      const ctx = canvas.current?.getContext('2d')
      c.analyser.getByteTimeDomainData(level)
      points.shift()
      points.push(Math.max(...level.map((x) => Math.abs(x - 128))))
      if (ctx) {
        ctx.fillStyle = getComputedStyle(document.body).getPropertyValue('--green')
        ctx.clearRect(0, 0, 630, 100)
        points.forEach((p, i) => {
          const h = Math.min(98, 2 + p * 2)
          ctx.fillRect(i * 6, (100 - h) / 2, 4, h)
        })
      }
      c.draw = requestAnimationFrame(render)
    }
    render()
  }
  async function record(challenge) {
    let r
    try {
      if (!navigator.mediaDevices?.getUserMedia || !window.AudioWorkletNode)
        throw Error('Microphone capture requires HTTPS and AudioWorklet support. Try an audio file.')
      const wake = method === 'Wake phrase' && !challenge
      r = begin('Microphone', { wake, challenge, live: true })
      if (!r) return
      setStatus('requesting')
      const c = (capture.current = { ctx: new AudioContext() })
      await c.ctx.resume()
      if (c !== capture.current) return
      const stream = await navigator.mediaDevices.getUserMedia({
        audio: device ? { deviceId: { exact: device } } : true,
      })
      if (c !== capture.current) {
        stopTracks(stream)
        return
      }
      c.stream = stream
      permission('granted')
      list()
      await c.ctx.audioWorklet.addModule('/runtime/mic.js')
      if (c !== capture.current) return
      const input = c.ctx.createMediaStreamSource(stream)
      c.analyser = c.ctx.createAnalyser()
      c.node = new AudioWorkletNode(c.ctx, 'cadence-input', { numberOfOutputs: 0 })
      input.connect(c.analyser)
      input.connect(c.node)
      stream.getAudioTracks()[0].onended = () => stop()
      r.start = now()
      start(r, c.ctx.sampleRate)
      c.node.port.onmessage = ({ data }) => {
        if (capture.current !== c) return
        if (data === null) {
          close()
          worker.current?.postMessage({ type: 'stop' })
        } else send(data)
      }
      draw(c)
      setStatus(wake ? 'listening' : 'recording')
    } catch (e) {
      if (r && r !== run.current) return
      close()
      run.current = null
      setStatus('idle')
      if (e.name === 'NotAllowedError') permission('denied')
      fail(
        e.name === 'NotAllowedError'
          ? 'Microphone blocked. Allow it in site settings, then retry or upload audio.'
          : e.message,
      )
    }
  }
  function stop() {
    const c = capture.current
    if (!c || c.stopping) return
    if (!c.node) {
      close()
      run.current = null
      setStatus('idle')
      return
    }
    c.stopping = true
    setStatus('transcribing')
    stopTracks(c.stream)
    c.node.port.postMessage('flush')
    setTimeout(() => {
      if (capture.current === c) release('Audio capture stopped responding. Load the cached model and retry.')
    }, 3000)
  }
  useEffect(() => {
    function key(e) {
      if (e.key === 'Escape' && busy) {
        release()
        return
      }
      if (
        e.code !== 'Space' ||
        e.altKey ||
        e.metaKey ||
        e.ctrlKey ||
        e.target.closest?.('input,textarea,button,select,summary,a,[contenteditable]')
      )
        return
      if (!usable) return
      e.preventDefault()
      if (e.repeat) return
      if (e.type === 'keydown') {
        if (!busy) record()
        else if (method !== 'Hold') stop()
      } else if (method === 'Hold') stop()
    }
    const blur = () => {
      if (method === 'Hold') stop()
    }
    addEventListener('keydown', key)
    addEventListener('keyup', key)
    addEventListener('blur', blur)
    return () => {
      removeEventListener('keydown', key)
      removeEventListener('keyup', key)
      removeEventListener('blur', blur)
    }
  })
  // Ending the worker frees all GPU and WASM memory. Waking reads the cache, so skip this without one.
  useEffect(() => {
    if (!ready || busy || !info.persisted) return
    const timer = setTimeout(() => {
      worker.current?.terminate()
      worker.current = null
      setPhase('Sleeping')
    }, IDLE)
    return () => clearTimeout(timer)
  }, [ready, busy, info.persisted])
  async function remove() {
    release()
    try {
      await caches.delete('cadence-models')
      for (const key of await caches.keys()) if (key.startsWith('cadence-runtime')) await caches.delete(key)
      await updateCache()
    } catch {
      fail('Clear this origin in your browser storage settings.')
    }
  }
  return {
    phase,
    backend,
    choose,
    gpu,
    status,
    lang,
    language,
    mode,
    style,
    info,
    error,
    cached: cachedSize(backend, cached),
    weights,
    text,
    edit,
    reports,
    metrics,
    events,
    live,
    network,
    devices,
    device,
    select,
    mic,
    dict,
    dictionary,
    snips,
    snippets,
    commands,
    enable,
    history,
    remember,
    saving,
    save,
    online,
    method,
    control,
    speed,
    busy,
    ready,
    sleeping,
    usable,
    loading,
    store,
    load,
    record,
    stop,
    release,
    remove,
    file,
    canvas,
  }
}
