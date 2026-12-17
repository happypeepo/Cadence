import { apps, charts, links, noise, perLanguage, table } from '../shared/rivals'
import css from './threshold.module.css'

const makers = [['cadence', 'Cadence'], ['whisper', 'Whisper Turbo'], ['parakeet', 'Parakeet V3']]
export function Bars({ rows, show, title }) {
  const top = Math.max(...rows.map((r) => r[1]))
  return <ul className={css.bars} aria-label={title}>{rows.map(([name, v], i) => <li key={name} data-us={i === 0 || undefined}><span>{name}</span><i><b key={title} style={{ width: (v / top) * 100 + '%' }} /></i><strong>{show(v)}</strong></li>)}</ul>
}
export const Charts = () => (
  <div className={css.charts} tabIndex="0" role="region" aria-label="Size, wait and cost">{charts.map((c) => <section key={c.title}><h3>{c.title}</h3>{c.matched && <><h4>Same Mac, same 450 recordings</h4><Bars {...c} rows={c.matched} title={c.title + ', same recordings'} /><h4>Separate published tests</h4></>}<Bars {...c} /><p>{c.note}</p></section>)}</div>
)
export function Table({ only = apps.length, rows = table.length }) {
  return (
    <div className={css.grid} tabIndex="0" role="region" aria-label="Cadence and other apps">
      <table>
        <caption className="sr">Cadence compared with other voice dictation apps</caption>
        <thead><tr><td />{apps.slice(0, only).map((a) => <th scope="col" key={a}>{a}</th>)}</tr></thead>
        <tbody>{table.slice(0, rows).map(([name, ...cells]) => <tr key={name}><th scope="row">{name}</th>{cells.slice(0, only).map((c, i) => <td key={i}>{c}</td>)}</tr>)}</tbody>
      </table>
    </div>
  )
}
export const Key = () => <p className={css.key}>{makers.map(([k, n]) => <span key={k} data-who={k}>{n}</span>)}</p>
// One dot per speech model. The line between them is the gap.
export function Dots() {
  const top = 40
  return (
    <ul className={css.dots}>
      {perLanguage.map((r) => {
        const all = makers.map(([k]) => r[k]).filter((v) => v != null), low = Math.min(...all), high = Math.max(...all)
        return (
          <li key={r.name}>
            <span>{r.name}</span>
            <i role="img" aria-label={makers.filter(([k]) => r[k] != null).map(([k, n]) => `${n} ${r[k].toFixed(1)}`).join(', ') + ' wrong in 100'}>
              <u style={{ left: (low / top) * 100 + '%', width: ((high - low) / top) * 100 + '%' }} />
              {[...makers].reverse().map(([k]) => r[k] != null && <b key={k} data-who={k} style={{ left: (r[k] / top) * 100 + '%' }} />)}
            </i>
            <strong>{r.cadence.toFixed(1)}</strong>
          </li>
        )
      })}
    </ul>
  )
}
export const Noise = () => (
  <div className={css.noise}>
    {noise.map((n) => <div key={n.name}><h3>{n.name}</h3><ul>{makers.map(([k, name]) => <li key={k} data-who={k}><i style={{ width: n[k] + '%' }} /><span><span className="sr">{name} </span>{Math.round(n[k])}</span></li>)}</ul></div>)}
  </div>
)
export const Sources = () => <p className={css.sources}>{links.map(([name, href]) => <a key={name} href={href}>{name}</a>)}</p>
