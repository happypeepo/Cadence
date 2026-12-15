import { useState } from 'react'
import { source } from './common'
export const avg = (xs) => xs.reduce((a, b) => a + b, 0) / xs.length
export const round = (x, d = 1) => Number(x.toFixed(d))
export function percentile(xs, p = 0.5) {
  const sorted = [...xs].sort((a, b) => a - b),
    k = (xs.length - 1) * p,
    f = k % 1
  return sorted[Math.floor(k)] * (1 - f) + sorted[Math.ceil(k)] * f
}
export function Method({ files = [], children }) {
  return (
    <details className="method">
      <summary>Method & sources</summary>
      {children}
      <div className="row">
        {files.map((f) => (
          <a key={f} href={f.startsWith('/') ? f : source(f)}>
            {f} ↗
          </a>
        ))}
      </div>
    </details>
  )
}
export function Bars({ title, rows, unit = '', higher = false, series = [], precision = 2 }) {
  const usable = rows.filter(([, v]) => v != null && Number.isFinite(Array.isArray(v) ? v[0] : v))
  const max = Math.max(...usable.flatMap((r) => r[1]), 0.001)
  return (
    <section className="panel block graph">
      <h3>{title}</h3>
      <div className="small muted">
        {higher ? '↑ Higher' : '↓ Lower'} is better {unit && '· ' + unit}
      </div>
      {!!series.length && (
        <div className="row legend">
          {series.map((k, i) => (
            <span key={k} className={'key color' + i}>
              {k}
            </span>
          ))}
        </div>
      )}
      {usable.map(([label, values, info]) => (
        <div className="bargroup" key={label} title={info}>
          <span>{label}</span>
          <div>
            {[values].flat().map((v, i) => (
              <div
                key={i}
                className="barrow"
                title={[label, series[i], v + unit, info].filter(Boolean).join(' · ')}
              >
                <div>
                  <i className={'color' + i} style={{ width: (v * 100) / max + '%' }} />
                </div>
                <span aria-label={(series[i] || label) + ' ' + v + ' ' + unit}>
                  {round(v, precision)}
                  {unit}
                </span>
              </div>
            ))}
          </div>
        </div>
      ))}
      {!usable.length && <p>No measured values for this filter.</p>}
    </section>
  )
}
export function Heat({ columns, rows, percent = true }) {
  const [focus, show] = useState(null)
  return (
    <div className="panel block">
      <h3>Language breakdown</h3>
      <p>
        {percent
          ? 'Error % · more green means higher error. WER for words, CER for characters.'
          : 'Exact normalized agreement % · higher is better.'}
      </p>
      <div className="tablebox">
        <table className="heat">
          <thead>
            <tr>
              <th>Language</th>
              {columns.map((k) => (
                <th key={k}>{k}</th>
              ))}
            </tr>
          </thead>
          <tbody>
            {rows.map(([lang, ...cells]) => (
              <tr key={lang}>
                <th>{lang}</th>
                {cells.map((v, i) => {
                  const n = parseFloat(v)
                  const label = lang + ' · ' + columns[i] + ' · ' + v
                  return (
                    <td key={i}>
                      {isNaN(n) ? (
                        '—'
                      ) : (
                        <button
                          style={{
                            background:
                              'color-mix(in srgb,var(--green) ' +
                              Math.min(33, n * (percent ? 2.3 : 0.32)) +
                              '%,var(--panel))',
                          }}
                          onFocus={() => show(label)}
                          onMouseEnter={() => show(label)}
                          onClick={() => show(label)}
                          title={label}
                        >
                          {round(n, 2)}
                        </button>
                      )}
                    </td>
                  )
                })}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <small>{focus || 'Select a value for the recorded result. A dash marks unavailable data.'}</small>
    </div>
  )
}
export function Plot({ title, points, xLabel, yLabel, line = false, frontier = false }) {
  const [index, pick] = useState(0)
  if (!points.length) return null
  const active = points[index] || points[0]
  const xmax = Math.max(1, ...points.map((p) => p[0])) * 1.06,
    ymax = Math.max(0.1, ...points.map((p) => p[1])) * 1.1
  const x = (v) => 56 + (v * 446) / xmax,
    y = (v) => 224 - (v * 190) / ymax
  const label = ([a, b, k]) => k + ' · ' + round(a, 2) + ' ' + xLabel + ' · ' + round(b, 2) + ' ' + yLabel
  let best = Infinity
  const curve = frontier
    ? [...points]
        .sort((a, b) => a[0] - b[0] || a[1] - b[1])
        .filter(([, v]) => {
          if (v >= best) return false
          best = v
          return true
        })
    : points
  return (
    <div className="panel block graph">
      <h3>{title}</h3>
      <div className="small muted">
        {yLabel} {frontier ? '· lower left is better · line = Pareto frontier' : ''}
      </div>
      <svg
        viewBox="0 0 530 265"
        role="img"
        aria-label={title}
        onPointerMove={(ev) => {
          const r = ev.currentTarget.getBoundingClientRect()
          const u = ((ev.clientX - r.left) * 530) / r.width,
            v = ((ev.clientY - r.top) * 265) / r.height
          const dist = points.map(([a, b]) => Math.hypot(x(a) - u, y(b) - v))
          pick(dist.indexOf(Math.min(...dist)))
        }}
      >
        {[0, 1, 2, 3, 4].map((i) => (
          <g key={i}>
            <path d={'M56 ' + y((i * ymax) / 4) + 'H502'} stroke="var(--line)" />
            <text x="48" y={y((i * ymax) / 4) + 4} textAnchor="end">
              {round((i * ymax) / 4)}
            </text>
            <text x={x((i * xmax) / 4)} y="249" textAnchor="middle">
              {round((i * xmax) / 4)}
            </text>
          </g>
        ))}
        {(line || frontier) && (
          <polyline
            stroke="var(--green)"
            strokeWidth="2"
            fill="none"
            points={curve.map(([a, b]) => [x(a), y(b)].join(',')).join(' ')}
          />
        )}
        {points.map(([a, b, k], i) => (
          <circle
            key={i}
            cx={x(a)}
            cy={y(b)}
            r={points.length > 55 ? 1.6 : 5}
            fill={points[i] === active ? 'var(--fg)' : 'var(--green)'}
          >
            <title>{label([a, b, k])}</title>
          </circle>
        ))}
      </svg>
      <div className="axis">{xLabel}</div>
      <input
        type="range"
        aria-label={title + ' observation'}
        min="0"
        max={points.length - 1}
        value={points.indexOf(active)}
        onChange={(e) => pick(+e.target.value)}
      />
      <small>{label(active)}</small>
    </div>
  )
}
