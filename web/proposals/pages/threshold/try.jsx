import { useEffect, useRef, useState } from 'react'
import dynamic from 'next/dynamic'
import Shell from '../../threshold/Shell'
import Wall from '../../threshold/Wall'
import css from '../../threshold/threshold.module.css'
import extra from '../../shared/advanced.module.css'
import useTalk, { wait } from '../../shared/useTalk'
import useSample, { samples } from '../../shared/useSample'
import { CopyText, Language, OpenFile, SaveText, Start } from '../../shared/parts'

const Advanced = dynamic(() => import('../../shared/Advanced'))
const icons = {
  down: <path d="M12 4v11m-5-4.5 5 5 5-5M5 20h14" />,
  mic: <><rect x="9" y="3" width="6" height="11" rx="3" /><path d="M5.5 11.5a6.5 6.5 0 0 0 13 0M12 18v3" /></>,
  stop: <rect x="6.5" y="6.5" width="11" height="11" fill="currentColor" />,
  close: <path d="M6 6l12 12M18 6 6 18" />,
  write: <path d="M5 12h.01M12 12h.01M19 12h.01" strokeWidth="3.5" />,
}
export default function Try() {
  const t = useTalk(), [name, pick] = useState('note'), [put, away] = useState(false), [deep, unfold] = useState(false), s = useSample(name), go = useRef(false), press = useRef()
  const live = ['waiting', 'listening'].includes(t.stage), showing = !t.text && !t.open && t.stage !== 'preparing' && !put && (s.playing || s.shown > 0)
  useEffect(() => {
    if (!go.current) return
    go.current = false
    s.play()
  }, [name])
  // The button glows with the voice.
  useEffect(() => {
    if (!live) return void press.current?.style.removeProperty('--loud')
    let raf
    const tick = () => { press.current?.style.setProperty('--loud', t.level().toFixed(2)); raf = requestAnimationFrame(tick) }
    tick()
    return () => cancelAnimationFrame(raf)
  }, [live])
  const example = (n) => {
    away(false)
    if (n === name) return s.toggle()
    go.current = true
    pick(n)
  }
  const [button, icon, line, more] = {
    cold: t.here ? ['Open', 'mic', 'Ready when you are.', 'Cadence is already on this device. Opening it takes a moment.']
      : ['Set up', 'down', 'Set it up once, then just talk.', `This fetches about ${t.size} MB so your voice never has to leave this device. Your browser keeps it for next time.`],
    preparing: ['Cancel', 'close', t.progress < 1 ? `Setting up, ${Math.round(t.progress * 100)}%` : 'Nearly ready.', t.left ? `${wait(t.left)[0].toUpperCase() + wait(t.left).slice(1)}. The microphone is off.` : 'Starting up. The microphone is off.'],
    asking: ['Cancel', 'close', 'Allow the microphone.', 'Your browser is asking. The sound stays in this tab.'],
    waiting: ['Stop', 'stop', 'Say “hey cadence”, then talk.', 'The microphone is on. Everything it hears stays in this tab.'],
    listening: ['Finish', 'stop', 'Listening.', 'Talk normally. Your words appear below each time you pause.'],
    writing: ['Writing', 'write', 'Writing it down.', 'This happens on your device.'],
    ready: ['Speak', 'mic', 'Press Speak and say anything.', t.method === 'Hold' ? 'Hold the space bar while you talk, and let go when you’re done.' : 'Or tap the space bar. Not sure what to say? Describe what you had for breakfast.'],
    done: ['Speak', 'mic', t.text ? 'There it is.' : 'I didn’t catch that.', t.text ? 'Change any word you like, copy it, or press Speak to add more.' : 'Press Speak and try again, a little closer to the microphone.'],
  }[t.stage]
  return (
    <Shell title="Try Cadence in your browser" about="Speak and watch your words appear. Everything happens on your device.">
      <section className={css.studio}>
        <Wall ground={0.3} level={() => (s.playing ? s.level() : t.level())} idle={() => !live && !s.playing} dolly={() => (live || s.playing ? 0.3 : 0)}
          rise={() => (t.stage === 'cold' ? (s.playing ? 1 : 0.75) : t.stage === 'preparing' ? 0.15 + 0.85 * t.progress : 1)} />
        <button ref={press} type="button" data-pale className={css.mic} data-live={live || undefined} data-ask={(['cold', 'ready'].includes(t.stage) && !s.playing) || undefined} disabled={t.stage === 'writing'} onClick={() => { s.stop(); t.stage === 'preparing' ? t.release() : t.act() }}>
          <span>
            <svg viewBox="0 0 24 24" aria-hidden="true">{icons[icon]}</svg>
            {t.stage === 'preparing' && <svg className={css.ring} viewBox="0 0 126 126" aria-hidden="true"><circle cx="63" cy="63" r="60" /><circle cx="63" cy="63" r="60" pathLength="1" strokeDasharray="1" strokeDashoffset={1 - t.progress} /></svg>}
          </span>
          <span>{button}</span>
        </button>
        <h1 key={t.stage} className={css.turn}>{showing ? 'This is a recording.' : line}</h1>
        <p>{showing ? 'Its text was prepared in advance, to show you how it feels.' : more}</p>
        <p className="sr" role="status">{t.stage === 'preparing' ? 'Setting up.' : line}</p>
        {t.gpu === false && t.stage === 'cold' && <p>This browser runs Cadence more slowly. A short sentence may take a few seconds.</p>}
        {t.problem && <p role="alert" className={css.alert}>{t.problem}</p>}
        <div className={css.sheet} data-live={live || s.playing || undefined}>
          {showing ? <blockquote aria-label={s.sample.text}>{s.words.slice(0, s.shown).map((w, i) => <span key={name + i} aria-hidden="true">{w.word} </span>)}</blockquote>
            : <textarea dir="auto" aria-label="Your text" placeholder="Your words will appear here." value={t.text} onChange={(e) => t.edit(e.target.value)} />}
          <div>
            <Language talk={t} />
            <span><button type="button" disabled={!t.text && !showing} onClick={() => { s.stop(); away(true); t.edit('') }}>Clear</button><SaveText text={t.text} /><CopyText text={t.text} className={css.copy} /></span>
          </div>
        </div>
        {!t.text && !t.open && t.stage !== 'preparing' && (
          <div className={css.tryout}><span>Hear an example</span>{samples.map((x) => <button type="button" key={x.name} aria-pressed={s.heard && name === x.name} onClick={() => example(x.name)}><svg viewBox="0 0 24 24" aria-hidden="true">{s.heard && name === x.name ? <rect x="7" y="7" width="10" height="10" rx="2" /> : <path d="M9 6.5v11l9-5.5z" />}</svg>{s.heard && name === x.name ? 'Stop' : { note: 'A quick update', code: 'A work request', wake: 'Saying “hey cadence”' }[x.name]}</button>)}</div>
        )}
        <div className={css.hands}>
          <div><span>Start talking</span><Start talk={t} />{t.usable && <OpenFile talk={t} className={css.open}>Use a recording instead</OpenFile>}</div>
          <details className={extra.advanced} onToggle={(e) => e.target === e.currentTarget && unfold(e.currentTarget.open)}><summary>More options</summary>{deep && <Advanced talk={t} />}</details>
        </div>
      </section>
    </Shell>
  )
}
