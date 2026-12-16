import { useRouter } from 'next/router'
import { useState } from 'react'
import useEngine from '../lib/useEngine'
import { saveFile } from '../lib/measure.mjs'
import { Intro, Copy, Icon, mb } from '../components/common'
import Player from '../components/Player'
import { Metrics, Inspector } from '../components/Metrics'
import Lab from '../components/Lab'

const languages = {
  auto: 'Detect language',
  en: 'English',
  ar: 'Arabic',
  de: 'German',
  el: 'Greek',
  es: 'Spanish',
  fr: 'French',
  it: 'Italian',
  ja: 'Japanese',
  ko: 'Korean',
  nl: 'Dutch',
  pl: 'Polish',
  pt: 'Portuguese',
  vi: 'Vietnamese',
  zh: 'Chinese',
}

function Model({ e }) {
  const d = e.info
  return (
    <div className="panel block model">
      <div className="row spread">
        <h3>Cohere Transcribe Nano · {e.backend === 'webgpu' ? 'Q3' : 'Q4'}</h3>
        <span className="status" role="status">
          {e.phase}
        </span>
      </div>
      <p>
        {mb(e.weights)} of model files + 16 MB runtime · {mb(e.cached)} cached weights.{' '}
        {e.gpu === null ? 'Checking hardware…' : e.gpu ? 'WebGPU recommended.' : 'WASM CPU recommended.'} Allow
        extra memory for inference.
      </p>
      <div className="row">
        <select
          aria-label="Inference backend"
          value={e.backend}
          disabled={e.ready || e.sleeping || e.loading}
          onChange={(ev) => e.choose(ev.target.value)}
        >
          <option value="wasm">WASM CPU</option>
          <option value="webgpu" disabled={!e.gpu}>
            WebGPU{e.gpu ? '' : ' · unavailable'}
          </option>
        </select>
        <select
          aria-label="Transcript mode"
          value={e.mode}
          disabled={e.busy}
          onChange={(ev) => e.style(ev.target.value)}
        >
          <option value="verbatim">Verbatim</option>
          <option value="clean">Clean speech</option>
        </select>
        {e.ready || e.sleeping || e.loading ? (
          <button onClick={() => e.release()} disabled={e.busy}>
            {e.loading ? 'Cancel download' : 'Unload model'}
          </button>
        ) : (
          <button className="primary" onClick={e.load}>
            <Icon name="down" size={16} />
            {e.phase === 'Failed' ? 'Retry' : e.cached === e.weights ? 'Load cached model' : 'Download & load'}
          </button>
        )}
        <button onClick={e.remove} disabled={e.busy || e.loading}>
          Delete downloads
        </button>
      </div>
      {e.loading && d.total && (
        <>
          <progress aria-label="Model preparation" max={d.total} value={d.completed} />
          <small>
            {d.name} · {mb(d.completed)} / {mb(d.total)}{' '}
            {d.phase === 'Downloading' && d.rate > 0
              ? ' · ' + mb(d.rate) + '/s · ~' + Math.ceil((d.total - d.completed) / d.rate) + ' s left'
              : ''}
          </small>
        </>
      )}
      {e.sleeping && <p>Memory freed after five idle minutes. Record or open audio to wake it.</p>}
      {e.ready && !d.persisted && <p>Storage unavailable. Model loaded in memory only.</p>}
      {e.error && <p role="alert">{e.error}</p>}
    </div>
  )
}
function Talk({ e }) {
  const hold = e.method === 'Hold'
  const recording = ['listening', 'recording', 'requesting'].includes(e.status)
  const key = (ev) => {
    if (hold && ['Space', 'Enter'].includes(ev.code)) {
      ev.preventDefault()
      if (!ev.repeat) ev.type === 'keydown' ? e.record() : e.stop()
    }
  }
  const touch = (ev) => {
    if (hold) {
      ev.currentTarget.setPointerCapture(ev.pointerId)
      e.record()
    }
  }
  return (
    <section className="panel block">
      <div className="row spread">
        <h3>Dictation</h3>
        <span className={recording ? 'accent' : 'muted'} role="status">
          {e.status} · mic {e.mic}
        </span>
      </div>
      <div className="row selectors">
        <select
          disabled={e.busy}
          value={e.method}
          aria-label="Talk mode"
          onChange={(ev) => e.control(ev.target.value)}
        >
          {['Toggle', 'Hold', 'Wake phrase'].map((x) => (
            <option key={x}>{x}</option>
          ))}
        </select>
        <select
          disabled={e.busy}
          aria-label="Language"
          value={e.lang}
          onChange={(ev) => e.language(ev.target.value)}
        >
          {Object.entries(languages).map(([k, v]) => (
            <option key={k} value={k}>
              {v}
            </option>
          ))}
        </select>
        <select
          disabled={e.busy}
          aria-label="Microphone"
          value={e.device}
          onChange={(ev) => e.select(ev.target.value)}
        >
          <option value="">Default microphone</option>
          {e.devices.map((d, i) => (
            <option value={d.deviceId} key={d.deviceId}>
              {d.label || 'Mic ' + (i + 1)}
            </option>
          ))}
        </select>
      </div>
      <canvas width="630" height="100" ref={e.canvas} aria-label="Microphone waveform" />
      <div className="row">
        <button
          className="primary talk"
          disabled={!e.usable || (e.busy && !recording)}
          onPointerDown={touch}
          onPointerUp={() => hold && e.stop()}
          onPointerCancel={() => hold && e.stop()}
          onKeyDown={key}
          onKeyUp={key}
          onClick={() => {
            if (!hold) recording ? e.stop() : e.record()
          }}
        >
          <Icon name="mic" size={16} />
          {recording ? 'Stop' : hold ? 'Hold to talk' : e.method === 'Toggle' ? 'Record' : 'Listen'}
        </button>
        <label className="btn file">
          Open audio
          <input
            type="file"
            accept="audio/*"
            disabled={!e.usable || e.busy}
            onChange={(ev) => {
              const f = ev.target.files[0]
              if (f) e.file(f)
              ev.target.value = ''
            }}
          />
        </label>
        {e.busy && <button onClick={() => e.release()}>Cancel · Esc</button>}
      </div>
      <p className="small">
        {e.method === 'Wake phrase'
          ? 'Select Listen, say “hey cadence” and pause. Nano checks each spoken turn locally until activated. The mic stays on until Stop.'
          : 'Space works on this page outside controls. Esc cancels and unloads. Hiding this tab ends capture.'}
      </p>
      <textarea
        dir="auto"
        rows="5"
        aria-label="Transcript"
        value={e.text}
        onChange={(ev) => e.edit(ev.target.value)}
        placeholder={e.usable ? 'Speak or open an audio file…' : 'Load the model to dictate, or type here…'}
      />
      <div className="row">
        <Copy text={e.text} />
        <button disabled={!e.text} onClick={() => saveFile('cadence.txt', e.text)}>
          Save .txt
        </button>
        <button disabled={!e.text} onClick={() => e.edit('')}>
          Clear
        </button>
      </div>
    </section>
  )
}
function Settings({ e }) {
  const [filter, search] = useState('')
  return (
    <section className="panel block">
      <details>
        <summary>Dictionary, snippets & commands</summary>
        <p>
          One rule per line. These settings stay in this browser. Snippet triggers match a whole segment. Use{' '}
          {'{{date}}'}, {'{{time}}'} or <code>{'\\n'}</code> for a line break.
        </p>
        <label>
          Replacements
          <textarea
            placeholder="get hub => GitHub"
            value={e.dict}
            onChange={(ev) => {
              e.dictionary(ev.target.value)
              e.store('dictionary', ev.target.value)
            }}
          />
        </label>
        <label>
          Snippets
          <textarea
            placeholder="sign off => Best regards, Alex"
            value={e.snips}
            onChange={(ev) => {
              e.snippets(ev.target.value)
              e.store('snippets', ev.target.value)
            }}
          />
        </label>
        <label>
          <input type="checkbox" checked={e.commands} onChange={(ev) => e.enable(ev.target.checked)} /> English
          commands · “switch to French” or “stop listening”
        </label>
      </details>
      <details>
        <summary>Local history · {e.history.length}</summary>
        <label>
          <input
            type="checkbox"
            checked={e.saving}
            onChange={(ev) => {
              e.save(ev.target.checked)
              e.store('saving', ev.target.checked)
            }}
          />{' '}
          Save the last 100 transcripts on this device
        </label>
        <p>Text only. Turning this off keeps previous entries.</p>
        <div className="row">
          <input
            type="search"
            aria-label="Search history"
            placeholder="Search"
            value={filter}
            onChange={(ev) => search(ev.target.value)}
          />
          <button
            disabled={!e.history.length}
            onClick={() => {
              e.store('history', [])
              e.remember([])
            }}
          >
            Clear history
          </button>
        </div>
        {e.history
          .filter((h) => h.text.toLowerCase().includes(filter.toLowerCase()))
          .map((h) => (
            <p key={h.at}>
              {new Date(h.at).toLocaleString()} · {h.text} <Copy text={h.text} />
            </p>
          ))}
      </details>
    </section>
  )
}
export default function Playground() {
  const e = useEngine()
  const lab = useRouter().pathname === '/lab'
  return (
    <div className="wrap work">
      <Intro title={lab ? 'Cadence Lab' : 'Playground'} label={lab ? 'lab' : 'playground'}>
        {lab
          ? 'Measure transcription on this device. Results stay in this tab.'
          : 'Dictate in this tab or transcribe an audio file. Your audio stays here.'}
      </Intro>
      <Model e={e} />
      <div className="workgrid">
        <div>
          {lab && <Lab e={e} />}
          <Talk e={e} />
          <Settings e={e} />
        </div>
        <div>
          <Metrics e={e} />
          <Inspector e={e} />
        </div>
      </div>
      <div className="demo">
        <h3>Listen without downloading Nano</h3>
        <p>Prerecorded synthetic speech with a reference transcript.</p>
        <Player />
      </div>
    </div>
  )
}
