import { useEffect, useRef, useState, useSyncExternalStore } from 'react'

// While the engine is working, the hall drops to a quarter of its frames.
export const engine = { working: false }
export const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x))
export const mix = (a, b, t) => a + (b - a) * t
export const ease = (t) => t * t * (3 - 2 * t)

// Motion follows the computer's setting until someone chooses here. _document sets data-motion before the first paint.
export const isStill = () => document.documentElement.dataset.motion === 'off'
export const setMotion = (on) => {
  try { localStorage.setItem('motion', on ? 'on' : 'off') } catch {}
  document.documentElement.dataset.motion = on ? 'on' : 'off'
  dispatchEvent(new Event('motion'))
}
export const useStill = () => useSyncExternalStore((fn) => { addEventListener('motion', fn); return () => removeEventListener('motion', fn) }, isStill, () => false)

// How far an element has travelled through the window: 0 when its top reaches the bottom, 1 when its end reaches the top.
// With pin, 0 to 1 covers only the part where a sticky child is held.
export function useProgress(onChange, pin = false) {
  const ref = useRef(), fn = useRef(onChange)
  fn.current = onChange
  useEffect(() => {
    let queued = 0
    const read = () => {
      queued = 0
      const r = ref.current?.getBoundingClientRect()
      if (!r) return
      fn.current(clamp(pin ? -r.top / Math.max(1, r.height - innerHeight) : (innerHeight - r.top) / (innerHeight + r.height)), ref.current)
    }
    const on = () => { queued ||= requestAnimationFrame(read) }
    read()
    addEventListener('scroll', on, { passive: true })
    addEventListener('resize', on)
    addEventListener('motion', on)
    return () => {
      cancelAnimationFrame(queued)
      removeEventListener('scroll', on)
      removeEventListener('resize', on)
      removeEventListener('motion', on)
    }
  }, [pin])
  return ref
}
export function useSeen(threshold = 0.35) {
  const ref = useRef(), [seen, set] = useState(false)
  useEffect(() => {
    const io = new IntersectionObserver(([x]) => {
      if (!x.isIntersecting) return
      set(true)
      io.disconnect()
    }, { threshold })
    io.observe(ref.current)
    return () => io.disconnect()
  }, [threshold])
  return [ref, seen]
}
// Turns a notched wheel into a glide. Pinch zoom, sideways scrolling and inner scroll areas keep their own behaviour.
export function useGlide(still) {
  useEffect(() => {
    if (still) return
    let to = 0, at = 0, raf = 0, last = 0
    const stop = () => { cancelAnimationFrame(raf); raf = 0 }
    const step = (now) => {
      at = mix(at, to, 1 - Math.exp(-clamp((now - last) / 1000, 0.001, 0.05) * 8))
      last = now
      if (Math.abs(to - at) < 0.5) at = to
      scrollTo({ top: at, behavior: 'instant' })
      raf = at === to ? 0 : requestAnimationFrame(step)
    }
    const wheel = (e) => {
      if (e.ctrlKey || e.defaultPrevented || Math.abs(e.deltaX) > Math.abs(e.deltaY)) return
      for (let n = e.target; n && n !== document.body; n = n.parentElement) if (n.scrollHeight > n.clientHeight + 1 && /auto|scroll/.test(getComputedStyle(n).overflowY)) return
      e.preventDefault()
      if (!raf) {
        to = at = scrollY
        last = performance.now()
      }
      to = clamp(to + e.deltaY * (e.deltaMode === 1 ? 32 : e.deltaMode === 2 ? innerHeight : 1), 0, document.documentElement.scrollHeight - innerHeight)
      raf ||= requestAnimationFrame(step)
    }
    addEventListener('wheel', wheel, { passive: false })
    addEventListener('pointerdown', stop)
    addEventListener('keydown', stop)
    return () => {
      stop()
      removeEventListener('wheel', wheel)
      removeEventListener('pointerdown', stop)
      removeEventListener('keydown', stop)
    }
  }, [still])
}
