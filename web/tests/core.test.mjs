import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import {
  initSync,
  Stream,
  features,
  process as correct,
  join,
  turn_features,
} from '../public/runtime/cadence.js'

initSync({ module: readFileSync('public/runtime/cadence_bg.wasm') })
test('shared microphone stream, cuts and endpointing', () => {
  const stream = new Stream(48000)
  const audio = new Float32Array(8 * 48000)
  audio.fill(0.25, 0, 7 * 48000)
  const out = stream.resample(audio)
  assert.equal(stream.cuts(out).length, 1)
  assert.equal(stream.frame(0.9), '')
  assert.equal(stream.frame(0.9), 'speech')
  assert.ok(Array.from({ length: 20 }, () => stream.frame(0)).includes('check'))
  assert.equal(stream.complete(0.91), true)
  assert.equal(out.length + stream.finish().length, 128000)
  assert.equal(features(out).length, Math.floor(out.length / 160) * 128)
  assert.equal(turn_features(out).length, 80 * 800)
})
test('shared dictionary, snippets, commands and CJK join', () => {
  const rules = JSON.stringify({
    replacements: [{ from: ['get hub'], to: 'GitHub' }],
    snippets: [{ trigger: 'today', body: '{{date}}' }],
  })
  const run = (s) => JSON.parse(correct(s, rules, '2026-12-16', '09:15', true))
  assert.equal(run('Get hub!').text, 'GitHub!')
  assert.equal(run('today.').text, '2026-12-16')
  assert.equal(run('switch to Japanese').language, 'ja')
  assert.equal(run('send').text, 'send')
  assert.equal(join('你好', '世界', 'zh'), '你好世界')
})

import { score } from '../lib/measure.mjs'
test('lab scores substitutions, insertions, and deletions', () => {
  const run = score('Test one two, three.', 'test 1 two three four', 60000)
  assert.equal(run.edits, 2)
  assert.equal(run.wer, 50)
  assert.equal(run.wpm, 5)
  assert.equal(score('one two three', 'one three', 1000).edits, 1)
  assert.equal(score("Don't stop", 'don’t STOP!', 1000).wer, 0)
})
test('release and benchmark snapshot retains expected split counts', () => {
  const data = JSON.parse(readFileSync('lib/bench.json'))
  assert.equal(
    data.q3.reduce((n, row) => n + Number(row[2]), 0),
    700,
  )
  for (const d of Object.values(data.public)) {
    assert.equal(d.n, 100)
    assert.equal(Number(((d.total_errors * 100) / d.total_ref_words).toFixed(2)), d.wer_pct)
  }
})
