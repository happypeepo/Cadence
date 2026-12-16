import { useEffect, useRef, useState } from 'react'
import Head from 'next/head'
import releases from '../../lib/releases.json'
import { builds, download, usePlatform } from '../../components/common'
import { Metrics, Inspector } from '../../components/Metrics'
import { saveFile } from '../../lib/measure.mjs'
import { facts, languages } from './facts'
import css from './advanced.module.css'

const release = releases.find((r) => !r.prerelease)
export function useDownloads() {
  const os = usePlatform(), [phone, set] = useState(false)
  useEffect(() => set(/Android|iPhone|iPad/i.test(navigator.userAgent) || (/Mac/.test(navigator.userAgent) && navigator.maxTouchPoints > 1)), [])
  const [mac, windows, linux] = builds(release).map((asset, i) => ({ href: download(release, asset), mine: os === i, mb: Math.round(asset.size / 1e6) }))
  // One Mac app, two speech engines. The second fetches its speech files on first use, so the honest size is the total.
  const list = [
    { ...mac, name: 'Mac, with Apple’s speech', note: 'macOS 26 or later. 9 languages', size: mac.mb + ' MB' },
    { ...mac, name: 'Mac, with Cadence’s speech', note: `macOS 13 or later. 14 languages. ${mac.mb} MB app, then ${facts.model.mac} MB of speech files`, size: mac.mb + facts.model.mac + ' MB' },
    { ...windows, name: 'Windows', note: '64-bit PCs. Speech files included. Early build', size: windows.mb + ' MB' },
    { ...linux, name: 'Linux', note: '64-bit PCs. Speech files included. Early build', size: linux.mb + ' MB' },
  ]
  return { list, mine: list.find((d) => d.mine) || null, phone }
}
// Phones can't run the desktop app, so the button there hands the page over to a computer instead.
export function SendLink({ className, children = 'Send this page to my computer' }) {
  const [label, set] = useState(children)
  return (
    <button type="button" className={className} onClick={async () => {
      const url = location.origin + location.pathname
      try {
        if (navigator.share) await navigator.share({ title: 'Cadence', url })
        else {
          await navigator.clipboard.writeText(url)
          set('Link copied')
        }
      } catch (e) {
        if (e.name !== 'AbortError') set('Copy the address above')
      }
    }}>{label}</button>
  )
}
export function CopyText({ text, className, children = 'Copy text', done = 'Copied' }) {
  const [label, set] = useState('')
  return (
    <button type="button" className={className} disabled={!text} aria-live="polite" onClick={async () => {
      try {
        await navigator.clipboard.writeText(text)
        set(done)
      } catch {
        set('Select the text to copy it')
      }
      setTimeout(() => set(''), 1800)
    }}>{label || children}</button>
  )
}
export const SaveText = ({ text, className, children = 'Save as a file' }) => (
  <button type="button" className={className} disabled={!text} onClick={() => saveFile('cadence.txt', text)}>{children}</button>
)
export function OpenFile({ talk, className, children = 'Open a recording' }) {
  return (
    <label className={className} data-off={!talk.usable || talk.busy || undefined}>
      {children}
      <input className={css.file} type="file" accept="audio/*" disabled={!talk.usable || talk.busy} onChange={(e) => {
        const f = e.target.files[0]
        if (f) talk.file(f)
        e.target.value = ''
      }} />
    </label>
  )
}
export const Language = ({ talk, ...rest }) => (
  <select {...rest} aria-label="Language you’ll speak" value={talk.lang} disabled={talk.busy} onChange={(e) => talk.language(e.target.value)}>
    <option value="auto">Any language</option>
    {Object.entries(languages).map(([k, v]) => <option key={k} value={k}>{v}</option>)}
  </select>
)
// One choice from a few. Real radio buttons underneath, so arrow keys work.
export const Choice = ({ name, label, value, options, disabled, onChange }) => (
  <fieldset className={css.choice} disabled={disabled}>
    <legend className="sr">{label}</legend>
    {options.map(([key, text]) => <label key={key}><input type="radio" name={name} checked={value === key} onChange={() => onChange(key)} /><span>{text}</span></label>)}
  </fieldset>
)
export const Start = ({ talk }) => (
  <Choice name="start" label="How to start" value={talk.method} disabled={talk.busy} onChange={talk.control}
    options={[['Toggle', 'Press the button'], ['Hold', 'Hold the space bar'], ['Wake phrase', 'Say “hey cadence”']]} />
)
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
// Closed until someone asks. The measurements sit one level deeper.
export function Advanced({ talk: e, label = 'More options' }) {
  const [open, set] = useState(false), [deep, dig] = useState(false)
  const keep = (key, change) => (v) => { change(v); e.store(key, v) }
  return (
    <details className={css.advanced} onToggle={(ev) => ev.target === ev.currentTarget && set(ev.currentTarget.open)}>
      <summary>{label}</summary>
      {open && (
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
      )}
    </details>
  )
}
export const Title = ({ children, about }) => (
  <Head>
    <title>{children}</title>
    <meta name="description" content={about} />
    <meta name="robots" content="noindex" />
  </Head>
)
