import { facts } from './facts'
// The memory and processor recording as an SVG path. column 2 is processor %, column 3 is MB.
export function timeline(column, w, h, max) {
  const start = facts.timeline[0][0], end = facts.timeline.at(-1)[0] - start
  const points = facts.timeline.map((s) => [((s[0] - start) / end) * w, h - (s[column] / max) * h])
  const line = 'M' + points.map((p) => p.map((n) => n.toFixed(1)).join(' ')).join('L')
  const span = (phase) => facts.timeline.filter((s) => s[1] === phase).map((s) => ((s[0] - start) / end) * w)
  return { line, area: line + `L${w} ${h}L0 ${h}Z`, from: span('active')[0], to: span('active').at(-1) }
}
export const right = (wrong) => 100 - wrong // words right out of 100, the plain-language form of an error rate
export const seconds = (ms) => (ms / 1000).toFixed(2).replace(/0$/, '') + ' seconds'
