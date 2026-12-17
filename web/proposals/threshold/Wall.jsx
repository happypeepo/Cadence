import { useEffect, useRef, useState } from 'react'
import { clamp, engine, isStill, mix } from '../shared/motion'
import css from './threshold.module.css'

const N = 33, MID = 16, MAX = 1.1e6
const VERT = 'attribute vec2 p; void main(){ gl_Position = vec4(p, 0., 1.); }'
// A frontal concrete wall with 33 tall slots standing on a polished floor. Each slot is a line light: it lights the
// concrete around it and the floor mirrors it, blurring with distance.
const FRAG = `precision highp float;
uniform vec2 res; uniform float tall[${N}]; uniform float lit[${N}]; uniform float ground, gap, look, seed, time, zoom, held; uniform vec2 hand;
float hash(vec2 p){ p = fract(p * vec2(123.34, 456.21)); p += dot(p, p + 45.32); return fract(p.x * p.y); }
float noise(vec2 p){ vec2 i = floor(p), f = fract(p); f = f*f*(3.-2.*f);
  return mix(mix(hash(i), hash(i+vec2(1,0)), f.x), mix(hash(i+vec2(0,1)), hash(i+vec2(1,1)), f.x), f.y); }
float fbm(vec2 p){ float v = 0., a = .5; for (int i = 0; i < 5; i++) { v += a * noise(p); p = p * 2.03 + 7.1; a *= .5; } return v; }
void main(){
  vec2 uv = gl_FragCoord.xy / res.y; float aspect = res.x / res.y;
  vec2 q = vec2(uv.x - aspect * .5, uv.y); q = vec2(q.x, q.y - ground - .12) / zoom + vec2(0., ground + .12);
  bool floorSide = q.y < ground;
  float down = max(0., ground - q.y);
  vec3 warm = vec3(1., .66, .36), hot = vec3(1., .91, .78), col;
  float glow = 0., core = 0., slot = 0., mirror = 0., pool = 0.;
  float rough = floorSide ? fbm(vec2(q.x * 26. + sin(time * .5 + down * 30.) * .35, down * 110. - time * .9)) - .5 : 0.;
  for (int i = 0; i < ${N}; i++) {
    float k = float(i) - ${MID}.; float x = k * gap + look * .01 * k * .1; float w = abs(k) < .5 ? .0042 : .0026;
    float dx = abs(q.x - x), top = ground + tall[i], a = lit[i];
    if (!floorSide) {
      float dy = max(0., q.y - top), d = length(vec2(max(0., dx - w), dy));
      glow += a * (.00022 / (d * d + .00035) + .016 / (d + .09)) * (.35 + tall[i]);
      float edge = 1. - smoothstep(w - .0012, w + .0006, dx);
      core = max(core, a * edge * (1. - smoothstep(top - .05, top + .004, q.y)));
      slot = max(slot, edge * step(q.y, ground + .62));
    } else {
      float wide = w + down * .075 + .002, bent = dx + rough * down * .2;
      float seen = 1. - smoothstep(tall[i] * .55 - .06, tall[i] * .55 + .05, down);
      mirror += a * exp(-bent * bent / (wide * wide)) * (w / wide) * seen * 3.2;
      pool += a * .05 * tall[i] / (dx * dx * 2.2 + down * down * 5. + .06);
    }
  }
  if (!floorSide) {
    float stone = .62 + .5 * (fbm(q * vec2(5., 4.) + 3.) - .5) + .16 * (fbm(q * 34.) - .5);
    stone += .12 * (fbm(vec2(q.x * 38., q.y * 1.6)) - .5);                       // marks left by the formwork
    vec2 panel = vec2(gap * 4., .31), c = abs(fract(vec2(q.x / panel.x + .5, (q.y - ground) / panel.y)) - .5);
    float seam = max(smoothstep(.4965, .4995, c.x), smoothstep(.4955, .499, c.y));
    vec2 t = (abs(c - vec2(.32, .34))) * panel; float tie = 1. - smoothstep(.0035, .005, length(t));
    stone *= 1. - .5 * seam - .55 * tie;
    // A lamp in the visitor's hand, and haze drifting through all of the light.
    vec2 toHand = q - hand; float lamp = held * (.020 / (dot(toHand, toHand) + .022));
    float haze = fbm(vec2(q.x * 2.2 - time * .09, q.y * 1.7 - time * .05));
    glow *= .66 + .85 * haze; glow += lamp * .62;
    col = stone * warm * glow * .62 + stone * vec3(.016, .019, .026) * (.6 + q.y);
    col *= 1. - .5 * slot; col *= mix(1., .55, smoothstep(.72, 1., q.y));
    col = mix(col, hot * 1.5, clamp(core * 1.25, 0., 1.));
    col *= .55 + .45 * smoothstep(0., .02, q.y - ground) + core;
    col += warm * glow * max(0., haze - .42) * .12;
    for (int m = 0; m < 3; m++) {                                               // dust, seen only where light catches it
      float s = 11. + float(m) * 8.; vec2 g = q * s + vec2(sin(time * .13 + float(m)) * .8, -time * (.2 + .05 * float(m)));
      vec2 id = floor(g), o = vec2(hash(id + 3.1), hash(id + 9.7)) * .7 + .15;
      float big = .025 + .05 * hash(id + 5.5), near = length(fract(g) - o);
      col += hot * glow * .42 * step(.5, hash(id)) * (1. - smoothstep(big * .3, big, near)) * (.5 + .5 * sin(time * .8 + 40. * hash(id + 1.)));
    }
  } else {
    float tex = .7 + .6 * (fbm(vec2(q.x / (down + .14) * 1.4, 1. / (down + .14) * 1.4) * 2.) - .5);
    float persp = q.x / (down + .2); float joint = smoothstep(.492, .498, abs(fract(persp * .62) - .5)) * .4;
    col = warm * pool * tex * .13 * (1. - joint) + mix(warm, hot, .45) * mirror * (.75 + .5 * rough);
    vec2 f = vec2(q.x - hand.x, down - .06); col += warm * held * tex * .010 / (dot(f, f) + .05);
    col += vec3(.010, .011, .014) * tex;
    col *= 1. - .35 * smoothstep(.1, .4, down);
  }
  col = col / (1. + col * .42);
  col = pow(col, vec3(.80));
  col += (hash(gl_FragCoord.xy + seed) - .5) * .016;
  gl_FragColor = vec4(col, 1.);
}`
function build(gl) {
  const make = (type, src) => {
    const s = gl.createShader(type)
    gl.shaderSource(s, src)
    gl.compileShader(s)
    return s
  }
  const p = gl.createProgram()
  gl.attachShader(p, make(gl.VERTEX_SHADER, VERT))
  gl.attachShader(p, make(gl.FRAGMENT_SHADER, FRAG))
  gl.linkProgram(p)
  return p
}
function ready(gl, p) {
  if (!gl.getProgramParameter(p, gl.LINK_STATUS)) {
    if (!gl.isContextLost()) gl.getAttachedShaders(p).forEach((s) => console.error(gl.getShaderInfoLog(s)))
    return null
  }
  gl.useProgram(p)
  gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer())
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW)
  gl.enableVertexAttribArray(0)
  gl.bindAttribLocation(p, 0, 'p')
  gl.vertexAttribPointer(gl.getAttribLocation(p, 'p'), 2, gl.FLOAT, false, 0, 0)
  const found = {}
  return (name) => (found[name] ??= gl.getUniformLocation(p, name))
}
// level() is 0 to 1. The newest sound is the middle slot, and older sound walks outwards. rise (0 to 1) sets the resting slot's height.
export default function Wall({ level, rise = () => 1, idle = () => true, dolly = null, ground = 0.34, groundPhone = ground, className = '' }) {
  const ref = useRef(), get = useRef(), [broken, fail] = useState(false), [near, come] = useState(false)
  get.current = { level, rise, idle, dolly }
  // Nothing is built until the wall is close to the window.
  useEffect(() => {
    const io = new IntersectionObserver(([x]) => { if (x.isIntersecting) { come(true); io.disconnect() } }, { rootMargin: '90% 0px' })
    io.observe(ref.current)
    return () => io.disconnect()
  }, [])
  useEffect(() => { if (broken) window.lit?.(3) }, [broken])
  useEffect(() => {
    if (!near) return
    const c = ref.current, gl = c.getContext('webgl', { antialias: false, alpha: false, powerPreference: 'low-power' })
    if (!gl) return fail(true)
    // The shader compiles on another thread where the browser can, so the page stays responsive meanwhile.
    const program = build(gl), side = gl.getExtension('KHR_parallel_shader_compile')
    let at, max = MAX, slow = 0
    const q = { get matches() { return isStill() } }, past = new Float32Array(MID + 1), tall = new Float32Array(N), lit = new Float32Array(N)
    let raf, last = 0, clock = 0, base = 0.2, now = 0, look = 0, aim = 0, w = 0, h = 0, seen = false, n = 0, time = 0, px = 0, py = 0.6, hx = 0, hy = 0.6, held = 0, on = 0, pulse = 0, went = 0
    const size = () => {
      w = c.clientWidth
      h = c.clientHeight
      const s = Math.min(devicePixelRatio || 1, 1.5, Math.sqrt(max / Math.max(1, w * h)))
      c.width = Math.max(2, w * s)
      c.height = Math.max(2, h * s)
      gl.viewport(0, 0, c.width, c.height)
      last = 0
    }
    const draw = (dt) => {
      const still = q.matches, floor = w <= 820 ? groundPhone : ground, gap = Math.max(0.034, Math.min(0.056, (w / h) * 0.031))
      if (!still) time += dt
      pulse *= Math.exp(-dt * 7)
      // With nobody speaking, a slow breath still travels along the wall.
      const breath = get.current.idle() ? Math.max(0, 0.2 * Math.sin(time * 1.5) + 0.16 * Math.sin(time * 3.7 + 1) * Math.sin(time * 0.6)) : 0
      const sound = still ? 0 : Math.max(get.current.level(), breath, pulse)
      const going = still ? 0 : get.current.dolly ? get.current.dolly() : clamp(-c.getBoundingClientRect().top / h)
      went += (going - went) * Math.min(1, dt * 9)
      const zoom = 1 + went * went * 1.5
      held += ((still ? 0 : on) - held) * Math.min(1, dt * 4)
      hx += (px - hx) * Math.min(1, dt * 7)
      hy += (py - hy) * Math.min(1, dt * 7)
      const lampX = hx / zoom, lampY = (hy - floor - 0.12) / zoom + floor + 0.12
      now += (sound - now) * Math.min(1, dt * 18)
      for (clock += dt; clock > 0.055; clock -= 0.055) {
        past.copyWithin(1, 0, MID)
        past[0] = now
      }
      const rest = get.current.rise()
      base = still ? rest : base + (rest - base) * Math.min(1, dt * 2.2)
      look += (aim - look) * Math.min(1, dt * 3)
      for (let i = 0; i < N; i++) {
        const k = Math.abs(i - MID), v = k ? mix(past[k - 1], past[k], clock / 0.055 > 1 ? 0 : 1 - clock / 0.055) * (1 - k / 46) : now
        const t = Math.min(1, v * 1.25)
        tall[i] = k ? 0.02 + 0.6 * t : Math.min(0.04 + 0.56 * base + 0.03 * t, 0.94 - floor)
        lit[i] = k ? Math.min(1, t * 2.4) : 0.12 + 0.88 * base
        if (k) {
          const near = Math.exp(-(((i - MID) * gap - lampX) ** 2) / 0.006) * held * Math.max(0, 1 - Math.max(0, floor - hy) * 4)
          tall[i] = Math.max(tall[i], Math.min(0.6, Math.max(0.05, lampY - floor)) * near)
          lit[i] = Math.max(lit[i], near * 0.75)
        }
      }
      gl.uniform2f(at('res'), c.width, c.height)
      gl.uniform1fv(at('tall'), tall)
      gl.uniform1fv(at('lit'), lit)
      gl.uniform1f(at('ground'), floor)
      gl.uniform1f(at('time'), time)
      gl.uniform1f(at('zoom'), zoom)
      gl.uniform1f(at('held'), held)
      gl.uniform2f(at('hand'), lampX, lampY)
      gl.uniform1f(at('gap'), gap)
      gl.uniform1f(at('look'), look)
      gl.uniform1f(at('seed'), still ? 0 : (n % 60) * 1.7)
      gl.drawArrays(gl.TRIANGLES, 0, 3)
    }
    const loop = (t) => {
      raf = requestAnimationFrame(loop)
      n++
      if ((engine.working && n % 4) || (q.matches && n % 12 > 1) || !w || (last && t - last < 12)) return
      if (!at) {
        if (side && !gl.getProgramParameter(program, side.COMPLETION_STATUS_KHR)) return
        at = ready(gl, program)
        if (!at) { cancelAnimationFrame(raf); return fail(true) }
        document.fonts.ready.then(() => window.lit?.(3))
      }
      // A graphics chip that can't keep up gets fewer pixels, not fewer frames.
      slow = last && !engine.working && !q.matches && t - last > 26 ? slow + 1 : Math.max(0, slow - 1)
      if (slow > 24 && max > 2e5) { max *= 0.6; slow = 0; size() }
      const dt = last ? Math.min(0.06, (t - last) / 1000) : 0.016
      last = t
      draw(dt)
    }
    const move = (e) => {
      if (!seen || e.pointerType !== 'mouse') return
      const r = c.getBoundingClientRect()
      aim = e.clientX / innerWidth - 0.5
      px = (e.clientX - r.left - w / 2) / h
      py = 1 - (e.clientY - r.top) / h
      on = py > 0 && py < 1 && Math.abs(px) < w / h / 2 ? 1 : 0
    }
    const tap = (e) => { if (seen && !e.target.closest?.('a, button, input, textarea, select, label')) pulse = 1 }
    const resize = new ResizeObserver(() => { size(); if (at) draw(0) })
    resize.observe(c)
    const view = new IntersectionObserver(([x]) => {
      if (x.isIntersecting === seen) return
      seen = x.isIntersecting
      cancelAnimationFrame(raf)
      last = 0
      if (seen) raf = requestAnimationFrame(loop)
    })
    view.observe(c)
    const gone = (e) => { e.preventDefault(); cancelAnimationFrame(raf); fail(true) }
    c.addEventListener('webglcontextlost', gone)
    addEventListener('pointermove', move, { passive: true })
    addEventListener('pointerdown', tap)
    return () => {
      cancelAnimationFrame(raf)
      resize.disconnect()
      view.disconnect()
      c.removeEventListener('webglcontextlost', gone)
      removeEventListener('pointermove', move)
      removeEventListener('pointerdown', tap)
    }
  }, [near])
  return <div className={css.wall + ' ' + className} aria-hidden="true" data-plain={broken || undefined}><canvas ref={ref} /></div>
}
