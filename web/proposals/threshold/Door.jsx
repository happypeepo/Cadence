import { clamp, ease, isStill, useProgress } from '../shared/motion'
import css from './threshold.module.css'

// The section itself is behind the door: a blade of light widens as it scrolls into view and uncovers what's inside.
export default function Door({ children }) {
  const ref = useProgress((_, el) => {
    const half = el.clientWidth / 2, t = isStill() ? 1 : ease(clamp((innerHeight * 0.92 - el.getBoundingClientRect().top) / (innerHeight * 0.72)))
    const w = 2 + t ** 1.6 * (half + 6)
    el.style.setProperty('--w', w + 'px')
    el.style.setProperty('--flare', clamp(1 - w / (half * 0.16)))
  })
  return <div className={css.door} ref={ref}><div className={css.beyond}>{children}<i aria-hidden="true" /></div><b aria-hidden="true" /><b aria-hidden="true" /></div>
}
