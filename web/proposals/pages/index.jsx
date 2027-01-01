import Link from 'next/link'
import { useEffect, useRef, useState } from 'react'
import Shell from '../threshold/Shell'
import Wall from '../threshold/Wall'
import Door from '../threshold/Door'
import { Charts, Table } from '../threshold/Versus'
import { Count, Stream } from '../threshold/Stream'
import css from '../threshold/threshold.module.css'
import useSample from '../shared/useSample'
import { clamp } from '../shared/motion'
import { SendLink, useDownloads } from '../shared/parts'
import { facts, hello } from '../shared/facts'
import { faq } from '../shared/faq'

const moments = [
  ['An email', 'Hi Nora, Thursday works well. I’ll bring the drawings, and we can walk the site at ten.', 'Hold two keys, speak, let go. On a Mac, the words land in the message you were writing.'],
  ['A page of notes', 'Coral reefs cover less than one percent of the ocean floor.', 'Keep looking at the lecture. Cadence allows for pauses and stops when your thought is complete.'],
  ['A long question for your AI', 'Compare these two leases for me. I care most about the break clause and who pays for repairs.', 'It’s easier to give the full picture when you can simply say it.'],
  ['A reply with your hands full', 'Running ten minutes late. Start without me, and save me a seat by the window.', 'Turn on “hey cadence” and start without touching the keyboard.'],
]
function Moments() {
  const [name, rename] = useState('Siobhán'), [long, open] = useState(false)
  return (
    <section className={css.day} aria-labelledby="day">
      <Stream as="h2" id="day" text="What will you say first?" />
      <ul tabIndex="0" aria-labelledby="day">
        {moments.map(([title, said, how]) => <li key={title}><h3>{title}</h3><blockquote>{said}</blockquote><p>{how}</p></li>)}
        <li>
          <h3>A name people misspell</h3>
          <blockquote>Please ask <b key={name}>{name || 'shivon'}</b> to send the keys.</blockquote>
          <div><label>When you say “shivon”, write <input value={name} maxLength={14} onChange={(e) => rename(e.target.value)} /></label><p>Add it once and it stays right.</p></div>
        </li>
        <li>
          <h3>The same sign-off, again</h3>
          <blockquote aria-live="polite">{long ? 'With warm regards, Alex Moreau, Studio Moreau, Lisbon' : '“Sign off”'}</blockquote>
          <div><button type="button" className={css.quiet} aria-expanded={long} onClick={() => open(!long)}>{long ? 'Make it short again' : 'Say it'}</button><p>Two spoken words become the whole thing.</p></div>
        </li>
      </ul>
    </section>
  )
}
export default function Threshold() {
  const s = useSample('note'), d = useDownloads(), began = useRef(false)
  useEffect(() => {
    const id = setTimeout(() => { if (!began.current) s.play(true) }, 1400)
    return () => clearTimeout(id)
  }, [])
  const speaking = s.heard
  return (
    <Shell path="/">
      <section className={css.hero}>
        <Wall level={s.level} ground={0.5} groundPhone={0.73} dolly={() => clamp(scrollY / innerHeight) * 0.5} />
        <div className={css.title}>
          <h1 data-away={speaking || undefined}>{['Keyboards', 'are', 'optional.'].map((w, i) => <span key={w}><i style={{ '--i': i }}>{w}</i> </span>)}</h1>
          <p aria-hidden={!speaking} data-on={speaking || undefined}>{s.words.map((w, i) => <span key={i} data-on={i < s.shown || undefined}>{w.word} </span>)}</p>
        </div>
        <div className={css.lead}>
          <p>Cadence is voice dictation that runs on your own computer. There’s no account, and no internet needed once it’s set up.</p>
          <div>
            {d.phone ? <SendLink className={css.primary} /> : <a data-pull className={css.primary} href={d.mine?.href || '#download'}>Download</a>}
            <button type="button" className={css.quiet} onClick={() => { began.current = true; s.toggle() }}>{speaking ? 'Stop' : 'Hear it listen'}</button>
          </div>
          {s.failed && <p role="status">Sound is blocked in this browser.</p>}
        </div>
        <div className={css.facts}>
          <dl>
            <div><dt>{(facts.speed.ms / 1000).toFixed(2)} s</dt><dd>to write down nine seconds of speech</dd></div>
            <div><dt><Count to={facts.memory.idle} /> MB</dt><dd>of memory while it waits, and none after five quiet minutes</dd></div>
            <div><dt>{Math.round(facts.app)} or {Math.round(facts.app + facts.model.mac)} MB</dt><dd>in total on a Mac, with Apple’s speech or with Cadence’s own</dd></div>
            <div><dt><Count to={facts.languages.length} /></dt><dd>languages, tested with real recordings</dd></div>
            <div><dt>$0</dt><dd>for personal use, with no word limit</dd></div>
          </dl>
          <p>Speed and memory measured on an M4 MacBook Air. <Link href="/performance/">See all the numbers</Link></p>
        </div>
      </section>
      <Door><Moments /></Door>
      <section className={css.rivals} aria-labelledby="rivals">
        <Stream as="h2" id="rivals" text="Next to the others." />
        <Charts />
        <Table rows={9} />
        <p>Others do more in places, such as phone apps. Cadence reflects v0.4.0; other apps checked on 16 December 2026. A dash means we couldn’t confirm it. <Link className={css.quiet} href="/performance/#apps">See the full comparison</Link></p>
      </section>
      <div className={css.pair}>
        <section aria-labelledby="private">
          <Stream as="h2" id="private" text="What’s said in here stays in here." />
          <dl>
            <div><dt>Your voice</dt><dd>Becomes text on your own computer and goes no further. Nobody listens in, including us.</dd></div>
            <div><dt>The internet</dt><dd>Needed once, to fetch the speech files. After that, turn the Wi-Fi off.</dd></div>
            <div><dt>Recordings</dt><dd>Only kept if you ask for a history.</dd></div>
          </dl>
        </section>
        <section aria-labelledby="tongues">
          <Stream as="h2" id="tongues" text="Fourteen languages." />
          <ul className={css.tongues}>{facts.languages.map((l) => <li key={l.code}><b lang={l.code}>{hello[l.code]}</b><span>{l.name}</span><span>{l.wrong.toFixed(1)}</span></li>)}</ul>
          <p>The number is how many words in every 100 came out wrong, or characters for Chinese, Japanese and Korean.</p>
        </section>
      </div>
      <section className={css.asks} aria-labelledby="questions">
        <Stream as="h2" id="questions" text="Good questions." />
        <div>{faq.map(([q, a]) => <details key={q}><summary><h3>{q}</h3></summary><p>{a}</p></details>)}</div>
      </section>
      <section className={css.get} id="download" aria-labelledby="get">
        <Wall level={() => 0} ground={0.68} groundPhone={0.76} dolly={() => 0} />
        <div>
          <Stream as="h2" id="get" text="The room is yours." />
          <p>No subscription and no word limit. Free for personal and other noncommercial use.</p>
        </div>
        <div>
          {d.phone && <SendLink className={css.primary} />}
          <ul>{d.list.map((b) => <li key={b.name} data-mine={b.mine || undefined}><a href={b.href}><b>{b.name}</b><span>{b.note}</span><span>{b.size}</span></a></li>)}</ul>
          <p>Both Mac options are the same app, made for Apple silicon. You choose the speech on the app’s home screen, under Speech engine. Apple’s may also ask macOS to fetch a language.</p>
          <p>An early release, most thoroughly tested on the Mac. Your computer may ask you to confirm the first time you open it. On Mac and Linux Wayland, Cadence verifies the text box before inserting and blocks password fields everywhere; otherwise copy your text across.</p>
        </div>
      </section>
    </Shell>
  )
}
