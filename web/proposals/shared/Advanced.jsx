import { useRef, useState } from 'react'
import { Metrics, Inspector } from '../../components/Metrics'
import { Choice } from './parts'
import css from './advanced.module.css'

const Row = ({ title, about, children, as: Tag = 'div' }) => <Tag className={css.row}><span><b>{title}</b>{about && <small>{about}</small>}</span>{children}</Tag>
const Switch = ({ title, about, ...rest }) => <Row as="label" title={title} about={about}><input type="checkbox" role="switch" {...rest} /></Row>
// The engine keeps these as lines of "heard => written". People get two boxes per line instead.
function Pairs({ title, about, value, onChange, from, to, hint, add }) {
  const [rows, set] = useState(() => [...value.split('\n').filter((l) => l.trim()).map((l) => { const i = l.indexOf('=>'); return i < 0 ? [l.trim(), ''] : [l.slice(0, i).trim(), l.slice(i + 2).trim()] }), ['', '']])
  const list = useRef()
  const change = (next) => { set(next); onChange(next.filter(([a, b]) => a.trim() && b.trim()).map(([a, b]) => `${a.trim()} => ${b.trim()}`).join('\n')) }
  const edit = (row, side, text) => change(rows.map((r, i) => (i === row ? r.map((v, n) => (n === side ? text.replaceAll('=>', '') : v)) : r)))
  return (
    <section className={css.pairs}>
      <h3>{title}</h3>
      <p>{about}</p>
      <ul ref={list}>
        {rows.map((r, i) => (
          <li key={i}>
            <input aria-label={`${from}, line ${i + 1}`} placeholder={i ? from : hint[0]} value={r[0]} onChange={(e) => edit(i, 0, e.target.value)} />
            <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M5 12h14m-5-5 5 5-5 5" /></svg>
            <input aria-label={`${to}, line ${i + 1}`} placeholder={i ? to : hint[1]} value={r[1]} onChange={(e) => edit(i, 1, e.target.value)} />
            <button type="button" aria-label={`Remove line ${i + 1}`} disabled={rows.length === 1 && !r[0] && !r[1]} onClick={() => { change(rows.length > 1 ? rows.filter((_, n) => n !== i) : [['', '']]); requestAnimationFrame(() => list.current?.querySelector('input')?.focus()) }}><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M7 7l10 10M17 7 7 17" /></svg></button>
          </li>
        ))}
      </ul>
      <button type="button" className={css.add} onClick={() => { set([...rows, ['', '']]); requestAnimationFrame(() => list.current?.querySelector('li:last-child input')?.focus()) }}>{add}</button>
    </section>
  )
}
// Fetched when someone opens it. The measurements sit one level deeper.
export default function Advanced({ talk: e }) {
  const [deep, dig] = useState(false)
  const keep = (key, change) => (v) => { change(v); e.store(key, v) }
  return (
    <div className={css.body}>
      <div className={css.card}>
        <Row title="Writing style" about="Keep every word, or aim for tidier sentences.">
          <Choice name="style" label="Writing style" value={e.mode} disabled={e.busy} onChange={e.style} options={[['verbatim', 'Word for word'], ['clean', 'Cleaned up']]} />
        </Row>
        <Switch title="Spoken commands" about="Say “switch to French” or “stop listening”." checked={e.commands} onChange={(ev) => e.enable(ev.target.checked)} />
        <Switch title="Keep my last 100 texts" about="Only in this browser." checked={e.saving} onChange={(ev) => { e.save(ev.target.checked); e.store('saving', ev.target.checked) }} />
        {e.history.length > 0 && (
          <details className={css.saved}>
            <summary>Saved texts ({e.history.length})</summary>
            <ul>{e.history.map((h) => <li key={h.at}><small>{new Date(h.at).toLocaleString()}</small>{h.text}</li>)}</ul>
            <button type="button" onClick={() => { e.store('history', []); e.remember([]) }}>Clear saved texts</button>
          </details>
        )}
      </div>
      <div className={css.two}>
        <Pairs title="Fix a spelling" about="For names and words Cadence gets wrong." value={e.dict} onChange={keep('dictionary', e.dictionary)} from="Heard" to="Write" hint={['get hub', 'GitHub']} add="Add a spelling" />
        <Pairs title="Make a shortcut" about="Say a few words and get the whole thing." value={e.snips} onChange={keep('snippets', e.snippets)} from="Say" to="Write" hint={['sign off', 'Best regards, Alex']} add="Add a shortcut" />
      </div>
      <div className={css.card}>
        <Row as="label" title="Microphone">
          <select value={e.device} disabled={e.busy} onChange={(ev) => e.select(ev.target.value)}>
            <option value="">Default microphone</option>
            {e.devices.map((d, i) => <option key={d.deviceId} value={d.deviceId}>{d.label || 'Microphone ' + (i + 1)}</option>)}
          </select>
        </Row>
        <Row as="label" title="Runs on" about={e.usable ? 'Close Cadence below to change this.' : e.gpu === false ? 'This browser can’t use the graphics chip.' : 'The graphics chip is much faster.'}>
          <select value={e.backend} disabled={e.usable || e.loading} onChange={(ev) => e.choose(ev.target.value)}>
            <option value="webgpu" disabled={!e.gpu}>Graphics chip</option>
            <option value="wasm">Processor</option>
          </select>
        </Row>
        <Row title="Storage" about={e.cached > 0 ? `${Math.round(e.cached / 1e6)} MB kept in this browser.` : 'Nothing downloaded yet.'}>
          <span className={css.buttons}>
            {(e.usable || e.loading) && <button type="button" disabled={e.busy} onClick={() => e.release()}>Close Cadence</button>}
            <button type="button" disabled={e.busy || e.loading || !e.cached} onClick={e.remove}>Delete the download</button>
          </span>
        </Row>
      </div>
      <details className={css.card + ' ' + css.deep} onToggle={(ev) => ev.target === ev.currentTarget && dig(ev.currentTarget.open)}>
        <summary><span><b>Technical details</b><small>Timings, events and what your browser has sent.</small></span></summary>
        {deep && <div><Metrics e={e} /><Inspector e={e} /></div>}
      </details>
    </div>
  )
}
