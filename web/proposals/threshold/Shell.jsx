import Link from 'next/link'
import { useRouter } from 'next/router'
import { useEffect, useRef, useState } from 'react'
import { setMotion, useGlide, useStill } from '../shared/motion'
import { Host_Grotesk } from 'next/font/google'
import { Title } from '../shared/parts'
import { facts, repo } from '../shared/facts'
import { Doors, Lamp, useArrivals } from './Lamp'
import css from './threshold.module.css'

const font = Host_Grotesk({ subsets: ['latin', 'latin-ext'], variable: '--font', display: 'swap' })
const links = [['Uses', '/threshold/#day'], ['Compare', '/threshold/#rivals'], ['Privacy', '/threshold/#private'], ['Performance', '/threshold/numbers/'], ['Try it', '/threshold/try/']]
const blob = repo + '/blob/main/'
const columns = [
  ['Product', [['What it’s for', '/threshold/#day'], ['Try it in your browser', '/threshold/try/'], ['Performance', '/threshold/numbers/'], ['Compare apps', '/threshold/numbers/#apps'], ['Languages', '/threshold/#tongues']]],
  ['Help', [['Guide', blob + 'README.md'], ['Report a problem', repo + '/issues'], ['All releases', repo + '/releases'], ['Privacy', '/threshold/#private']]],
  ['Project', [['Source code', repo], ['Contribute', blob + 'CONTRIBUTING.md'], ['Security', blob + 'SECURITY.md'], ['License', blob + 'LICENSE']]],
]
const Links = ({ at }) => links.map(([name, href]) => <Link key={name} href={href} aria-current={at + '/' === href ? 'page' : undefined}>{name}</Link>)
const Mark = () => <svg viewBox="0 0 64 64" aria-hidden="true"><path fill="none" stroke="currentColor" strokeWidth="10" d="M47.5 19.5a20 20 0 1 0 0 25" /></svg>
export default function Shell({ title, about, children }) {
  const root = useRef(), menu = useRef(), { pathname } = useRouter()
  const still = useStill(), [asked, ask] = useState(true)
  useArrivals(root)
  useGlide(still)
  useEffect(() => { try { ask(!!localStorage.getItem('motion')) } catch {} }, [])
  return (
    <div ref={root} className={css.root + ' ' + font.variable}>
      <Title about={about}>{title}</Title>
      <a className="skip" href="#main">Skip to content</a>
      <header className={css.head}>
        <div>
          <Link href="/threshold/" className={css.brand}><Mark />Cadence</Link>
          <nav aria-label="Main"><Links at={pathname} /></nav>
          <Link href="/threshold/#download" data-pale className={css.grab}>Download</Link>
          <button type="button" className={css.burger} popoverTarget="menu">Menu</button>
        </div>
        <nav id="menu" ref={menu} popover="auto" className={css.menu} aria-label="Menu" onClick={(e) => e.target.closest('a') && menu.current.hidePopover()}><Links at={pathname} /></nav>
      </header>
      <main id="main">{children}</main>
      <footer className={css.foot}>
        <div>
          <div>
            <Link href="/threshold/" className={css.brand}><Mark />Cadence</Link>
            <p>Say it, and it’s written. On your own computer, and nowhere else.</p>
            <Link href="/threshold/#download" data-pale className={css.grab}>Download</Link>
          </div>
          {columns.map(([title, links]) => (
            <nav key={title} aria-label={title}>
              <h2>{title}</h2>
              <ul>{links.map(([name, href]) => <li key={name}>{href[0] === '/' ? <Link href={href}>{name}</Link> : <a href={href}>{name}</a>}</li>)}</ul>
            </nav>
          ))}
        </div>
        <div>
          <p>Cadence {facts.version}. Free for personal and other noncommercial use.</p>
          <button type="button" onClick={() => setMotion(still)}>{still ? 'Turn animation on' : 'Turn animation off'}</button>
        </div>
      </footer>
      {still && !asked && (
        <aside data-pale className={css.ask} aria-label="Animation">
          <p>Animation is off, to match your computer.</p>
          <button type="button" onClick={() => setMotion(true)}>Turn it on</button>
          <button type="button" onClick={() => { setMotion(false); ask(true) }}>Keep it off</button>
        </aside>
      )}
      <Doors />
      <Lamp />
    </div>
  )
}
