import { Fragment, useEffect, useRef, useState } from 'react'
import { clamp, ease, isStill, useSeen, useStill } from '../shared/motion'
import css from './threshold.module.css'

const split = (text) => text.split(' ').map((w, i) => <Fragment key={i}><span>{w}</span>{' '}</Fragment>)
// Words arrive one after another as the line scrolls into view, and stay once they have arrived.
export function Stream({ as: Tag = 'p', text, ...rest }) {
  const ref = useRef(), still = useStill()
  useEffect(() => {
    const el = ref.current, words = [...el.querySelectorAll('span')]
    if (still) return words.forEach((w) => w.removeAttribute('style'))
    let best = 0, queued = 0
    const draw = () => {
      queued = 0
      const r = el.getBoundingClientRect(), p = clamp((innerHeight * 0.97 - r.top) / (innerHeight * 0.36 + r.height * 0.5))
      if (p <= best && best) return
      best = Math.max(best, p, 0.0001)
      words.forEach((w, i) => {
        const t = ease(clamp((best * 1.3 - (i / words.length)) / 0.3))
        w.style.opacity = 0.08 + 0.92 * t
        w.style.transform = t === 1 ? '' : `translate3d(${(1 - t) * 0.5}em, ${(1 - t) * 0.35}em, 0)`
      })
    }
    const on = () => { queued ||= requestAnimationFrame(draw) }
    draw()
    addEventListener('scroll', on, { passive: true })
    addEventListener('resize', on)
    return () => {
      cancelAnimationFrame(queued)
      removeEventListener('scroll', on)
      removeEventListener('resize', on)
    }
  }, [still, text])
  return <Tag ref={ref} data-stream="" {...rest}>{split(text)}</Tag>
}
export function Count({ to }) {
  const [ref, seen] = useSeen(0.8), [n, set] = useState(to)
  useEffect(() => {
    if (!isStill() && !seen) set(0)
    if (!seen || isStill()) return set(isStill() ? to : 0)
    let raf, start = performance.now()
    const tick = (now) => {
      const t = clamp((now - start) / 1500)
      set(Math.round(to * (1 - (1 - t) ** 4)))
      if (t < 1) raf = requestAnimationFrame(tick)
    }
    raf = requestAnimationFrame(tick)
    return () => cancelAnimationFrame(raf)
  }, [seen, to])
  return <><span className="sr">{to}</span><span ref={ref} aria-hidden="true" className={css.count}>{n}</span></>
}
