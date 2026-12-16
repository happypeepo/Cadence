import { useState } from 'react'
import samples from '../lib/samples.json'
import { Tabs, mb } from './common'
import { score, saveFile } from '../lib/measure.mjs'

function Race({ e }) {
  const passage = samples[0].text
  const [start, begin] = useState(0),
    [text, type] = useState(''),
    [result, finish] = useState(null)
  const end = () => {
    const ms = performance.now() - start
    finish({ ...score(passage, text, ms), ms })
    begin(0)
  }
  const max = Math.max(1, result?.wpm || 0, e.speed?.wpm || 0)
  return (
    <>
      <h3>Type it, then say it</h3>
      <p>
        Start the timer, type the sentence and finish. Then record the same sentence. Speaking time includes the
        wait for text.
      </p>
      <blockquote>{passage}</blockquote>
      <textarea
        aria-label="Typing challenge"
        disabled={!start}
        value={text}
        onPaste={(ev) => ev.preventDefault()}
        onChange={(ev) => type(ev.target.value)}
      />
      <div className="row">
        <button
          onClick={() => {
            type('')
            finish(null)
            begin(performance.now())
          }}
          disabled={!!start}
        >
          Start typing
        </button>
        <button onClick={end} disabled={!start || !text}>
          Finish typing
        </button>
        <button
          className="primary"
          disabled={!e.usable || (e.busy && e.status !== 'recording')}
          onClick={() => (e.busy ? e.stop() : e.record(passage))}
        >
          {e.busy ? 'Stop' : 'Dictate passage'}
        </button>
      </div>
      {[
        ['Typing', result],
        ['Speaking', e.speed],
      ].map(
        ([label, r]) =>
          r && (
            <div key={label}>
              <p>
                {label} · {r.wpm.toFixed(0)} wpm · {(r.ms / 1000).toFixed(1)} s · {r.edits} word edits
              </p>
              <meter value={r.wpm} max={max} aria-label={label + ' words per minute'} />
            </div>
          ),
      )}
    </>
  )
}
export default function Lab({ e }) {
  const [tab, pick] = useState('Benchmark'),
    [index, clip] = useState(0),
    [noise, snr] = useState(0)
  const sample = samples[index]
  const max = Math.max(...e.reports.map((r) => r.inference), 1)
  return (
    <section className="panel block">
      <Tabs value={tab} onChange={pick} items={['Benchmark', 'Typing race', 'Offline']} />
      {tab === 'Typing race' ? (
        <Race e={e} />
      ) : tab === 'Offline' ? (
        <>
          <h3>Disconnect and dictate</h3>
          <ol>
            <li>Load Nano while online. Keep this tab open.</li>
            <li>Disconnect Wi-Fi or select Offline in DevTools.</li>
            <li>Record a sentence. Check the result and network log below.</li>
          </ol>
          <p className="accent">
            {e.ready ? 'Engine ready' : 'Engine unloaded'} · Browser reports {e.online ? 'online' : 'offline'}
          </p>
          {e.metrics?.offline && <p>Completed offline · {e.metrics.audio.toFixed(1)} s of audio processed</p>}
        </>
      ) : (
        <>
          <h3>Benchmark this device</h3>
          <p>
            Run a fixed English recording with corrections off. Change the noise level, transcript mode or
            backend and repeat. Compare like-for-like runs below.
          </p>
          <div className="row">
            <label>
              Reference{' '}
              <select value={index} onChange={(ev) => clip(+ev.target.value)}>
                {samples.map((s, i) => (
                  <option key={s.name} value={i}>
                    {s.label}
                  </option>
                ))}
              </select>
            </label>
            <label>
              White noise{' '}
              <select value={noise} onChange={(ev) => snr(+ev.target.value)}>
                {[0, 20, 10, 5, -5].map((x) => (
                  <option value={x} key={x}>
                    {x ? x + ' dB SNR' : 'Off'}
                  </option>
                ))}
              </select>
            </label>
          </div>
          <blockquote>{sample.text}</blockquote>
          <div className="row">
            <button
              className="primary"
              disabled={!e.usable || e.busy}
              onClick={() => e.file(null, sample, noise)}
            >
              Run benchmark
            </button>
            <button
              disabled={!e.reports.length}
              onClick={() =>
                saveFile(
                  'cadence-benchmark.json',
                  JSON.stringify({ browser: navigator.userAgent, runs: e.reports }, null, 2),
                )
              }
            >
              Save report
            </button>
          </div>
          {e.reports.map((r, i) => (
            <details key={i} className="run">
              <summary>
                {r.clip} · {r.backend} / {r.mode} · {r.noise ? r.noise + ' dB' : 'clean'} · {r.wer.toFixed(1)}%
                WER · {Math.round(r.inference)} ms
                <meter aria-label="Inference milliseconds" max={max} value={r.inference} />
              </summary>
              <p>{r.text || 'No text returned'}</p>
              <p>
                {r.edits} edits · RTF {r.rtf?.toFixed(3)} · {Math.round(r.initMs)} ms init · {mb(r.weights)}{' '}
                weights · Memory unavailable
              </p>
            </details>
          ))}
          <small>
            Lower WER and inference time are better. One synthetic clip per run, fixed noise seed 42. Case and
            punctuation ignored except internal apostrophes. The first run may include shader compilation.
          </small>
        </>
      )}
    </section>
  )
}
