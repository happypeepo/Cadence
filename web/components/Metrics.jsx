import { useEffect, useState } from 'react'
import { mb } from './common'
import { weights } from '../lib/useEngine'

const ms = (x) => (x == null ? '—' : x.toFixed(1) + ' ms')
export function Metrics({ e }) {
  const t = e.metrics
  const timing = t && [
    ['Audio + gates', t.processing],
    ['Features', t.features],
    ['Encoder', t.encoder],
    ['Decoder', t.decoder],
    ['Text', t.post],
  ]
  const sum = timing?.reduce((n, [, v]) => n + v, 0)
  const labels = [
    ['Backend', e.ready ? (e.backend === 'wasm' ? 'WASM · CPU' : 'WebGPU') : t?.backend || '—'],
    ['Model files', mb(weights)],
    ['Network read', e.info.transferred != null ? mb(e.info.transferred) : '—'],
    ['Initialization', ms(e.info.initMs ?? t?.initMs)],
    ['Audio', t ? t.audio.toFixed(2) + ' s' : '—'],
    ['Inference', ms(t?.inference)],
    ['Start → done', ms(t?.ms)],
    ['Speech → text', ms(t?.end)],
    ['Real-time factor', t?.rtf ? t.rtf.toFixed(3) : '—'],
    ['Speed', t?.rtf ? (1 / t.rtf).toFixed(2) + '×' : '—'],
    ['Audio uploaded', '0 B'],
    ['Working memory', 'Unavailable'],
  ]
  return (
    <section className="panel block">
      <h3>Live pipeline</h3>
      <p className="accent">{e.events[0]?.stage || 'Waiting for audio'}</p>
      <div className="flow">
        {['Capture', '16 kHz', 'Silero', 'Smart Turn', 'Nano', 'Text'].map((x, i) => (
          <span
            key={x}
            className={
              [
                e.status === 'recording',
                e.live.frames,
                e.live.active,
                e.live.turn != null,
                e.status === 'transcribing',
                t?.segments,
              ][i]
                ? 'accent'
                : ''
            }
          >
            {x}
          </span>
        ))}
      </div>
      <div className="row muted small">
        <span>{e.live.frames || 0} frames</span>
        <span>Speech {e.live.vad == null ? '—' : (e.live.vad * 100).toFixed(0) + '%'}</span>
        <span>Turn {e.live.turn == null ? '—' : (e.live.turn * 100).toFixed(0) + '%'}</span>
      </div>
      {timing && (
        <>
          <div className="stack">
            {timing.map(([k, v], i) => (
              <i
                key={k}
                title={k + ' · ' + ms(v)}
                style={{ width: (100 * v) / sum + '%', opacity: 1 - i * 0.15 }}
              />
            ))}
          </div>
          <div className="row small">
            {timing.map(([k, v]) => (
              <span key={k}>
                {k} · {ms(v)}
              </span>
            ))}
          </div>
        </>
      )}
      <dl className="stats">
        {labels.map(([key, v]) => (
          <div key={key}>
            <dt>{key}</dt>
            <dd>{v}</dd>
          </div>
        ))}
      </dl>
      <details>
        <summary>How timing works</summary>
        <p>
          Worker wall times. Inference covers encoder and decoder. RTF divides inference time by audio duration.
          Its reciprocal gives speed. Start to done includes capture or file decode and queuing. Speech to text
          uses the last contributing microphone segment’s final Silero-positive frame as an estimated speech
          end. Frames last 32 ms. Audio and gates include resampling, segmentation, Silero and Smart Turn.
          Browser memory is unavailable. The worker has no audio upload path.
        </p>
      </details>
      <details>
        <summary>Event log ({e.events.length})</summary>
        {!e.events.length && <p>Run a clip to see pipeline events.</p>}
        {e.events.map((v, i) => (
          <div className="event" key={i}>
            +{v.at} ms · {v.stage}
          </div>
        ))}
      </details>
    </section>
  )
}
export function Inspector({ e }) {
  const [resources, set] = useState([])
  const [offline, check] = useState(false)
  useEffect(() => {
    const inspect = () => {
      set(
        performance
          .getEntriesByType('resource')
          .slice(-60)
          .reverse()
          .map((r) => ({ name: r.name.split('?')[0], size: r.transferSize })),
      )
    }
    inspect()
    const observer = new PerformanceObserver(inspect)
    observer.observe({ entryTypes: ['resource'] })
    navigator.serviceWorker?.getRegistration().then((r) => check(!!r?.active))
    return () => observer.disconnect()
  }, [e.ready])
  return (
    <details className="panel block">
      <summary>Privacy inspector · {e.online ? 'online' : 'offline'} · 0 B of audio sent</summary>
      <p>
        Your browser requests the site, GitHub release and star data, and the model files you choose. Audio is
        processed in this tab. This list combines worker model requests with recent Resource Timing entries.
        Zero transfer can mean cached or hidden by the origin.
      </p>
      <p>
        Offline shell {offline ? 'registered' : 'unconfirmed'} · model cache {mb(e.cached)} · microphone
        permission {e.mic}
      </p>
      <div className="scroll">
        {e.network.map((url, i) => (
          <div key={i}>Model GET · {url}</div>
        ))}
        {resources.map((r, i) => (
          <div key={i}>
            {r.size} B · {r.name}
          </div>
        ))}
      </div>
      <p>
        Open browser developer tools, select Network, clear the log and record. Inspect each request body or
        switch to Offline. Clear history and delete downloads here, or remove the site’s data in browser
        settings.
      </p>
    </details>
  )
}
