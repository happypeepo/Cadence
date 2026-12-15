export function score(reference, text, ms) {
  const words = (s) =>
    s
      .toLowerCase()
      .replaceAll('’', "'")
      .match(/[a-z0-9]+(?:'[a-z]+)?/g) || []
  const a = words(reference),
    b = words(text)
  let row = a.map((_, i) => i + 1)
  row.unshift(0)
  for (const word of b) {
    const next = [row[0] + 1]
    for (let j = 1; j <= a.length; j++)
      next.push(Math.min(next[j - 1] + 1, row[j] + 1, row[j - 1] + Number(a[j - 1] !== word)))
    row = next
  }
  const edits = row[a.length]
  return { edits, wer: (100 * edits) / a.length, wpm: (b.length * 60000) / Math.max(1, ms) }
}

export function saveFile(name, text) {
  const a = document.createElement('a')
  a.href = URL.createObjectURL(new Blob([text], { type: 'text/plain;charset=utf-8' }))
  a.download = name
  a.click()
  setTimeout(() => URL.revokeObjectURL(a.href), 1000)
}
export function read(key, fallback) {
  try {
    return JSON.parse(localStorage.getItem('cadence.' + key)) ?? fallback
  } catch {
    return fallback
  }
}
