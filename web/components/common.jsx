import { useEffect, useState } from 'react'
import mark from '../lib/wordmark.json'

export const repo = 'https://github.com/happypeepo/Cadence'
export const source = (path) => repo + '/blob/main/' + path
export const mb = (bytes) => (bytes / 1e6).toFixed(1) + ' MB'
export const platforms = ['macOS', 'Windows', 'Linux']
export function builds(release) {
  return [/aarch64\.dmg$/i, /Windows-x64\.zip$|setup\.exe$/i, /Linux-x64\.tar.gz$|amd64\.deb$/i].map((re) => {
    const list = release.assets.filter((a) => re.test(a.name))
    return list.find((a) => a.name.includes('Q3')) || list[0]
  })
}
export function download(release, asset) {
  return (
    repo + '/releases/download/' + encodeURIComponent(release.tag_name) + '/' + encodeURIComponent(asset.name)
  )
}
export function usePlatform() {
  const [os, set] = useState(null)
  useEffect(() => {
    const ua = navigator.userAgent
    if (
      /Android|iPhone|iPad|CrOS|Linux (arm|aarch)|Windows.+ARM/i.test(ua) ||
      (/Mac/.test(ua) && navigator.maxTouchPoints > 1)
    )
      return
    set(/Win/.test(ua) ? 1 : /Linux/.test(ua) ? 2 : /Mac/.test(ua) ? 0 : null)
  }, [])
  return os
}
export function Logo() {
  return (
    <svg viewBox="0 0 451 74" aria-hidden="true" className="logo">
      {[7.8, 4.55].map((d, i) => (
        <path
          key={d}
          d={mark.edges}
          transform={'translate(' + d + ' ' + d + ')'}
          fill="none"
          stroke="currentColor"
          opacity={i ? 0.8 : 0.45}
        />
      ))}
      <path d={mark.blocks} fill="currentColor" />
    </svg>
  )
}
const icons = {
  down: 'M12 3v12m-5-5 5 5 5-5M4 15v5h16v-5',
  terminal: 'm4 6 6 6-6 6m9 0h7',
  arrow: 'M4 12h16m-6-6 6 6-6 6',
  sun: 'M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.5 1.5m11 11L19 19M5 19l1.5-1.5m11-11L19 5M17 12a5 5 0 1 1-10 0 5 5 0 1 1 10 0',
  moon: 'M21 13A9 9 0 0 1 11 3a9 9 0 1 0 10 10Z',
  lock: 'M5 10h14v11H5zM8 10V7a4 4 0 1 1 8 0v3m-4 5v2',
  wave: 'M2 10v4m4-9v14m4-17v20m4-15v10m4-13v16m4-10v4',
  mic: 'M9 5a3 3 0 1 1 6 0v7a3 3 0 1 1-6 0zM5 11a7 7 0 0 0 14 0m-7 7v4m-3 0h6',
  copy: 'M8 8h12v13H8zM4 16V3h11',
  play: 'M6 3l14 9-14 9z',
  pause: 'M6 4h3v16H6zm9 0h3v16h-3z',
  menu: 'M3 6h18M3 12h18M3 18h18',
  star: 'm12 2 3 6.6 7 .9-5.2 5.2L18 22l-6-3.5L6 22l1.2-7.3L2 9.5l7-.9Z',
  github:
    'M12 .9a11.3 11.3 0 0 0-3.6 22c.6.1.8-.3.8-.6v-2.2c-3.2.7-3.9-1.4-3.9-1.4-.5-1.3-1.3-1.7-1.3-1.7-1-.7.1-.7.1-.7 1.1.1 1.7 1.2 1.7 1.2 1 1.7 2.6 1.2 3.4.9 0-.7.4-1.2.7-1.5-2.6-.3-5.2-1.3-5.2-5.6 0-1.3.4-2.3 1.2-3.1-.1-.3-.5-1.5.1-3.1 0 0 1-.3 3.2 1.2a11 11 0 0 1 5.8 0C17.2 4.8 18 5 18 5c.6 1.7.2 2.9.1 3.2.8.8 1.2 1.8 1.2 3.1 0 4.3-2.6 5.3-5.2 5.6.5.4.8 1.1.8 2.1v3.3c0 .3.2.7.8.6A11.3 11.3 0 0 0 12 .9Z',
}
export function Icon({ name, size = 18 }) {
  const filled = ['github', 'pause', 'play'].includes(name)
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      aria-hidden="true"
      fill={filled ? 'currentColor' : 'none'}
      stroke={filled ? 'none' : 'currentColor'}
      strokeWidth={name === 'wave' ? 2.6 : 1.8}
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <path d={icons[name]} />
    </svg>
  )
}
export function Copy({ text }) {
  const [state, set] = useState('Copy')
  return (
    <button
      disabled={!text}
      onClick={async () => {
        try {
          await navigator.clipboard.writeText(text)
          set('Copied')
        } catch {
          set('Select text to copy')
        }
        setTimeout(() => set('Copy'), 2000)
      }}
    >
      <Icon name="copy" size={14} />
      {state}
    </button>
  )
}
export function Tabs({ items, value, onChange }) {
  return (
    <div className="tabs">
      {items.map((x) => (
        <button key={x} aria-pressed={value === x} onClick={() => onChange(x)}>
          {x}
        </button>
      ))}
    </div>
  )
}
export function Intro({ label, title, children }) {
  return (
    <div className="intro">
      <div className="kicker">~/ {label}</div>
      <h1>
        {title}
        <span className="cursor" />
      </h1>
      <p>{children}</p>
    </div>
  )
}
