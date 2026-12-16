import Link from 'next/link'
import { useState } from 'react'
import Shell from '../../threshold/Shell'
import { Stream } from '../../threshold/Stream'
import Wall from '../../threshold/Wall'
import { Charts, Dots, Key, Noise, Sources, Table } from '../../threshold/Versus'
import css from '../../threshold/threshold.module.css'
import { facts, methods, sources } from '../../shared/facts'
import { timeline } from '../../shared/chart'
import { useSeen } from '../../shared/motion'

const top = 12 // the tallest blade on the language chart, in mistakes per 100
export default function Numbers() {
  const [at, set] = useState(facts.languages.findIndex((l) => l.code === 'en')), now = facts.languages[at]
  const [view, show] = useState('memory'), g = view === 'memory' ? timeline(3, 1000, 200, 400) : timeline(2, 1000, 200, 100)
  const [ref, seen] = useSeen(0.5)
  return (
    <Shell title="How Cadence performs" about="Speed, memory and accuracy, measured and explained in plain language.">
      <div className={css.numbers}>
        <section className={css.open1}>
          <Wall level={() => 0} groundPhone={0.5} />
          <h1>Measured in the open.</h1>
          <p>Every figure comes from the project’s published tests, on an M4 MacBook Air unless it says otherwise. Other computers will differ.</p>
        </section>
        <section ref={ref} data-seen={seen || undefined}>
          <Stream as="h2" text="A nine-second sentence, then a sliver." />
          <div className={css.sliver} role="img" aria-label={`${facts.speed.audio} seconds of speech takes ${facts.speed.ms} milliseconds to write`}><i /><b style={{ width: `${(facts.speed.ms / (facts.speed.audio * 1000)) * 100}%` }} /></div>
          <div className={css.ends}><span>Someone speaking, {facts.speed.audio.toFixed(1)} seconds</span><span>Cadence writing, {(facts.speed.ms / 1000).toFixed(2)} seconds</span></div>
          <p>Both are drawn to the same scale. Nineteen times in twenty it took {(facts.speed.slow / 1000).toFixed(2)} seconds or less. This leaves out the short moment Cadence waits to be sure you’ve finished.</p>
        </section>
        <section>
          <Stream as="h2" text="It works for a moment, then rests." />
          <div className={css.seg} role="group" aria-label="Measure">
            <button type="button" aria-pressed={view === 'memory'} onClick={() => show('memory')}>Memory</button>
            <button type="button" aria-pressed={view === 'processor'} onClick={() => show('processor')}>Processor</button>
          </div>
          <svg className={css.line} viewBox="0 0 1000 200" preserveAspectRatio="none" role="img" aria-label={view === 'memory' ? `Memory stays between about ${facts.memory.idle} and ${facts.memory.active} MB` : 'Processor use is near zero at rest and about a third of one core while writing'}>
            <defs><linearGradient id="fade" x1="0" x2="0" y1="0" y2="1"><stop stopColor="#ffbe7d" stopOpacity="0.75" /><stop offset="1" stopColor="#ffbe7d" stopOpacity="0.04" /></linearGradient></defs>
            <path d={g.area} fill="url(#fade)" /><path d={g.line} fill="none" stroke="#ffe9d0" strokeWidth="2" vectorEffect="non-scaling-stroke" />
          </svg>
          <div className={css.phases}><span style={{ left: 0 }}>Waiting</span><span style={{ left: g.from / 10 + '%' }}>Writing nonstop</span><span style={{ left: g.to / 10 + '%' }}>Waiting</span></div>
          <p>{view === 'memory' ? `The speech engine holds about ${facts.memory.idle} MB while it waits and ${facts.memory.active} MB while it works. The top of the chart is 400 MB. After five quiet minutes it closes and gives it all back.` : 'At rest, the speech engine uses no measurable processor time. Writing takes about a third of one processor core, and the graphics chip does the rest. The top of the chart is one full core.'}</p>
        </section>
        <section>
          <Stream as="h2" text="Mistakes, by language." />
          <p className={css.tally} aria-live="polite"><b>{now.name}</b> {now.wrong.toFixed(1)} in 100 {['zh', 'ja', 'ko'].includes(now.code) ? 'characters' : 'words'} came out wrong.</p>
          <div className={css.blades} role="group" aria-label="Languages">
            {facts.languages.map((l, i) => <button type="button" key={l.code} aria-pressed={i === at} aria-label={`${l.name}, ${l.wrong.toFixed(1)} in 100 wrong`} onClick={() => set(i)} onPointerEnter={(e) => e.pointerType === 'mouse' && set(i)}><i style={{ height: `${Math.min(100, (l.wrong / top) * 100)}%` }} /><span>{l.name}</span></button>)}
          </div>
          <p>Shorter is better. The full height is {top} mistakes in 100.</p>
        </section>
        <section>
          <Stream as="h2" text="Quiet rooms, meetings and phone calls." />
          <ul className={css.rooms}>{facts.rooms.map((r) => <li key={r.name}><span>{r.name}</span><i><b style={{ width: (r.wrong / top) * 100 + '%' }} /></i><span>{r.wrong.toFixed(1)} wrong</span></li>)}</ul>
          <p>Out of 100 English words. The full width is {top}. Crowded rooms and phone lines are harder, so check those before you send them.</p>
        </section>
        <section id="apps" className={css.wide}>
          <Stream as="h2" text="Cadence and other apps." />
          <Charts />
          <Table />
          <p>Checked on 16 December 2026. A dash means we couldn’t confirm it.</p>
        </section>
        <section className={css.tall}>
          <Stream as="h2" text="Fourteen languages, side by side." />
          <Key />
          <Dots />
          <p>Words wrong in every 100, or characters for Chinese, Japanese and Korean. Further left is better, and the scale ends at 40. Each model heard the same 50 recordings per language. Parakeet doesn’t cover the last five. Cadence ran an earlier, larger version of its model.</p>
        </section>
        <section>
          <Stream as="h2" text="When the room is loud." />
          <Key />
          <Noise />
          <p>Words wrong in every 100, in a small test of 22 to 24 computer-made recordings. Cadence held up best against steady noise. Parakeet did better in quiet, and Whisper did better with people talking nearby.</p>
        </section>
        <section>
          <Stream as="h2" text="In a browser, it depends on yours." />
          <p>One {facts.gpu.audio.toFixed(1)}-second sentence took {(facts.gpu.ms / 1000).toFixed(2)} seconds in a browser that can use the graphics chip, and {(facts.cpu.ms / 1000).toFixed(1)} seconds in one that can’t. The desktop app is measured separately.</p>
          <Link className={css.quiet} href="/threshold/try/">Time it on your device</Link>
        </section>
        <section>
          <Stream as="h2" text="How it was tested." />
          {methods.map(([q, a]) => <details key={q}><summary>{q}</summary><p>{a}</p></details>)}
          <p className={css.sources}>{sources.map(([name, href]) => <a key={name} href={href}>{name}</a>)}</p>
          <Sources />
        </section>
      </div>
    </Shell>
  )
}
