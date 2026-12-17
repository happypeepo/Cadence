import { useEffect, useState } from 'react'
import Head from 'next/head'
import releases from '../../lib/releases.json'
import { builds, download, usePlatform } from '../../components/common'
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
export const Title = ({ children, about }) => (
  <Head>
    <title>{children}</title>
    <meta name="description" content={about} />
    <meta name="robots" content="noindex" />
  </Head>
)
