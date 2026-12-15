import Seo from '../components/Seo'
import Link from 'next/link'
import { useState, useEffect } from 'react'
import { Icon, repo, source } from '../components/common'
import fallback from '../lib/releases.json'
import snapshotStats from '../lib/stats.json'
import '../styles/site.css'
import '../styles/tools.css'

const links = ['Playground', 'Benchmarks', 'Compare', 'Lab', 'Docs', 'Downloads']
export default function App({ Component, pageProps, router }) {
  const [light, theme] = useState(false),
    [open, menu] = useState(false)
  const [stats, setStats] = useState(snapshotStats),
    [releases, setReleases] = useState(fallback)
  const [fresh, setFresh] = useState(false)
  const active = links.find((l) => router.pathname === '/' + l.toLowerCase())
  useEffect(() => {
    theme(document.documentElement.dataset.theme === 'light')
    if (process.env.NODE_ENV === 'production' && 'serviceWorker' in navigator)
      navigator.serviceWorker.register('/sw.js').catch(() => {})
    if (!navigator.onLine) return
    const api = 'https://api.github.com/repos/happypeepo/Cadence'
    async function update() {
      const get = async (path) => {
        const res = await fetch(api + path, { credentials: 'omit', referrerPolicy: 'no-referrer' })
        if (!res.ok) throw Error('Metadata unavailable')
        return res.json()
      }
      const key = 'cadence.github'
      const apply = ({ list, stats }) => {
        setReleases(list)
        setStats(stats || snapshotStats)
        setFresh(true)
      }
      try {
        const last = JSON.parse(sessionStorage.getItem(key))
        if (last && Date.now() - last.time < 900000) {
          apply(last)
          return
        }
      } catch {}
      const [project, list] = await Promise.all([get('').catch(() => null), get('/releases')])
      if (!list.some((r) => !r.prerelease)) return
      const snapshot = {
        list,
        stats: project ? { stars: project.stargazers_count, forks: project.forks_count } : null,
        time: Date.now(),
      }
      apply(snapshot)
      try {
        sessionStorage.setItem(key, JSON.stringify(snapshot))
      } catch {}
    }
    update().catch(() => {})
  }, [])
  useEffect(() => menu(false), [active])
  function toggle() {
    const next = light ? 'dark' : 'light'
    document.documentElement.dataset.theme = next
    theme(!light)
    try {
      localStorage.theme = next
    } catch {}
  }
  const release = releases.find((r) => !r.prerelease)
  return (
    <>
      <Seo path={router.pathname} />
      <a className="skip" href="#main">
        Skip to content
      </a>
      <header>
        <div className="wrap top">
          <Link href="/" className="brand">
            <Icon name="wave" size={27} />
            Cadence
          </Link>
          <nav className={open ? 'show' : ''}>
            {links.map((l) => (
              <Link key={l} href={'/' + l.toLowerCase() + '/'} aria-current={active === l ? 'page' : undefined}>
                {l}
              </Link>
            ))}
          </nav>
          <div className="actions">
            <a
              href={repo}
              className="git"
              title={
                stats
                  ? stats.stars + ' stars · ' + stats.forks + ' forks' + (fresh ? '' : ' · bundled snapshot')
                  : 'View source'
              }
              aria-label={'GitHub' + (stats ? ' · ' + stats.stars + ' stars' : '')}
            >
              <Icon name="github" size={19} />
              {stats && (
                <>
                  <Icon name="star" size={14} />
                  {stats.stars}
                </>
              )}
            </a>
            <button className="plain" onClick={toggle} aria-label="Toggle theme">
              <Icon name={light ? 'moon' : 'sun'} size={19} />
            </button>
            <button
              className="plain mobile"
              onClick={() => menu(!open)}
              aria-label="Navigation"
              aria-expanded={open}
            >
              <Icon name="menu" />
            </button>
          </div>
        </div>
      </header>
      <main id="main">
        <Component {...pageProps} {...{ release, releases, fresh }} />
      </main>
      <footer>
        <div className="wrap row">
          <span>Cadence · {release.tag_name}</span>
          <Link href="/docs/#privacy">Privacy</Link>
          <a href={source('LICENSE')}>PolyForm Noncommercial</a>
          <a href={repo}>GitHub ↗</a>
          <a href="/llms.txt">llms.txt</a>
          <a href="/notices.txt">Notices</a>
        </div>
      </footer>
    </>
  )
}
