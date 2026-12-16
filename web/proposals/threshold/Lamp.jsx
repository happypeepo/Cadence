import { useEffect, useRef } from 'react'
import { useRouter } from 'next/router'
import { isStill as calm, mix, useStill } from '../shared/motion'
import css from './threshold.module.css'

const click = 'a, button:enabled, summary, label, select, [role="button"]'
// The pointer is a glowing dot. Over anything you can press it opens into a small circle.
export function Lamp() {
  const blade = useRef(), glow = useRef()
  useEffect(() => {
    const b1 = blade.current, g1 = glow.current, root = b1.parentElement, fine = matchMedia('(hover: hover) and (pointer: fine)')
    if (!fine.matches) return
    let x = 0, y = 0, gx = 0, gy = 0, raf = 0, pulled = null
    const let_go = () => { pulled?.style.removeProperty('translate'); pulled = null }
    const tick = () => {
      gx = calm() ? x : mix(gx, x, 0.16)
      gy = calm() ? y : mix(gy, y, 0.16)
      g1.style.transform = `translate(${gx}px, ${gy}px)`
      raf = Math.abs(gx - x) + Math.abs(gy - y) > 0.2 ? requestAnimationFrame(tick) : 0
    }
    const move = (e) => {
      const inside = e.pointerType === 'mouse' && root.contains(e.target), typing = inside && e.target.closest('input:not([type="checkbox"], [type="file"]), textarea')
      root.toggleAttribute('data-lamp', inside && !typing)
      if (!inside) return let_go()
      if (!x && !y) [gx, gy] = [e.clientX, e.clientY]
      x = e.clientX
      y = e.clientY
      b1.style.transform = `translate(${x}px, ${y}px)`
      b1.toggleAttribute('data-open', !!e.target.closest(click))
      b1.toggleAttribute('data-pale', !!e.target.closest('[data-pale], [data-pull]'))
      // The main buttons lean towards the light.
      const b = e.target.closest('[data-pull]')
      if (b !== pulled) let_go()
      if (b && !calm()) {
        pulled = b
        const r = b.getBoundingClientRect()
        b.style.translate = `${(x - r.left - r.width / 2) * 0.12}px ${(y - r.top - r.height / 2) * 0.2}px`
        b.style.setProperty('--px', x - r.left + 'px')
        b.style.setProperty('--py', y - r.top + 'px')
      }
      raf ||= requestAnimationFrame(tick)
    }
    const press = (e) => b1.toggleAttribute('data-press', e.type === 'pointerdown')
    const slid = () => (x || y) && b1.toggleAttribute('data-open', !!document.elementFromPoint(x, y)?.closest(click))
    const leave = () => { root.removeAttribute('data-lamp'); let_go() }
    addEventListener('pointermove', move, { passive: true })
    addEventListener('scroll', slid, { passive: true })
    addEventListener('pointerdown', press)
    addEventListener('pointerup', press)
    document.documentElement.addEventListener('pointerleave', leave)
    return () => {
      cancelAnimationFrame(raf)
      removeEventListener('pointermove', move)
      removeEventListener('scroll', slid)
      removeEventListener('pointerdown', press)
      removeEventListener('pointerup', press)
      document.documentElement.removeEventListener('pointerleave', leave)
    }
  }, [])
  return <><div className={css.glow} ref={glow} aria-hidden="true" /><div className={css.blade} ref={blade} aria-hidden="true"><i /></div></>
}
let shut = false // true while a page change is behind closed doors
// Two concrete doors meet, the page changes behind them, and they part again.
export function Doors() {
  const ref = useRef(), router = useRouter()
  useEffect(() => {
    const [left, right, seam] = ref.current.children, root = ref.current.parentElement
    const slide = (from, to, ease) => {
      const o = { duration: 620, easing: ease, fill: 'both' }
      right.animate([{ transform: `translateX(${from}%)` }, { transform: `translateX(${to}%)` }], o)
      return left.animate([{ transform: `translateX(${-from}%)` }, { transform: `translateX(${-to}%)` }], o).finished
    }
    let alive = true
    if (shut) {
      shut = false
      ref.current.dataset.on = ''
      seam.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 420, fill: 'both' })
      slide(0, 101, 'cubic-bezier(.7,0,.2,1)').then(() => { if (alive) delete ref.current.dataset.on }, () => {})
    }
    const go = async (e) => {
      const a = e.target.closest?.('a[href]')
      if (!a || e.defaultPrevented || e.button || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey || a.target || calm()) return
      const to = new URL(a.href)
      if (to.origin !== location.origin || !to.pathname.startsWith('/threshold') || to.pathname === location.pathname) return
      e.preventDefault()
      e.stopPropagation()
      if (shut) return
      shut = true
      ref.current.dataset.on = ''
      seam.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 620, fill: 'both', easing: 'ease-in' })
      await slide(101, 0, 'cubic-bezier(.6,0,.15,1)').catch(() => {})
      if (!alive) return
      const ok = await router.push(to.pathname + to.hash).catch(() => false)
      if (!ok) location.assign(to)
    }
    root.addEventListener('click', go, true)
    return () => { alive = false; root.removeEventListener('click', go, true) }
  }, [])
  return <div className={css.doors} ref={ref} aria-hidden="true"><i /><i /><b /></div>
}
// Marks headings and sections as they come into view. CSS decides what that looks like.
export function useArrivals(ref) {
  const still = useStill()
  useEffect(() => {
    ref.current.toggleAttribute('data-moving', !still)
    if (still) return
    const all = ref.current.querySelectorAll('main h2, main section, main li, main dl > div'), io = new IntersectionObserver((list) => list.forEach((x) => {
      if (!x.isIntersecting) return
      x.target.setAttribute('data-in', '')
      io.unobserve(x.target)
    }), { rootMargin: '0px 0px -14% 0px' })
    all.forEach((e) => io.observe(e))
    return () => io.disconnect()
  }, [still])
}
