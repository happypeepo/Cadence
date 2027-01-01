// Every number the five sites show comes from here, read from the published benchmark files.
import bench from '../../lib/bench.json'
import releases from '../../lib/releases.json'
import browser from '../../public/browser.json'
import native from '../../public/native.json'
import { sizeFor } from '../../lib/assets.mjs'

const median = (list) => [...list].sort((a, b) => a - b)[list.length >> 1]
const run = (name) => {
  const clips = browser.runs.find((r) => r.backend === name).clips
  return { ms: Math.round(median(clips.map((c) => c.wall))), audio: clips[0].audio }
}
const memory = (phase) => Math.round(median(native.samples.filter((s) => s[1] === phase).map((s) => s[3])))
const english = bench.public.fleurs_en

export const languages = {
  en: 'English', ar: 'Arabic', de: 'German', el: 'Greek', es: 'Spanish', fr: 'French', it: 'Italian',
  ja: 'Japanese', ko: 'Korean', nl: 'Dutch', pl: 'Polish', pt: 'Portuguese', vi: 'Vietnamese', zh: 'Chinese',
}
export const hello = {
  en: 'Hello', ar: 'مرحبا', de: 'Hallo', el: 'Γεια σου', es: 'Hola', fr: 'Bonjour', it: 'Ciao',
  ja: 'こんにちは', ko: '안녕하세요', nl: 'Hoi', pl: 'Cześć', pt: 'Olá', vi: 'Xin chào', zh: '你好',
}
export const facts = {
  version: releases.find((r) => !r.prerelease).tag_name,
  speed: { ms: Math.round(english.median_latency_ms), slow: Math.round(english.p95_latency_ms), audio: english.median_audio_s },
  gpu: run('webgpu'),
  cpu: run('wasm'),
  memory: { idle: memory('idle'), active: memory('active'), asleep: 0 },
  cpuIdle: median(native.samples.filter((s) => s[1] === 'idle').map((s) => s[2])),
  timeline: native.samples, // [seconds, phase, CPU %, MB]
  model: { mac: 219, portable: 228, pc: 335, builtin: 0 },
  app: releases[0].assets.find((a) => /aarch64\.dmg$/.test(a.name)).size / 1e6,
  web: { gpu: (sizeFor('webgpu') + 16e6) / 1e6, cpu: (sizeFor('wasm') + 16e6) / 1e6 },
  // Share of words (characters for Chinese, Japanese and Korean) that came out wrong. Mac speech model, 50 clips each.
  languages: bench.extra.map(([code, , mac]) => ({ code, name: languages[code], wrong: +mac })).sort((a, b) => a.wrong - b.wrong),
  // 100 clips each, Mac speech model.
  rooms: [
    ['Audiobook, clear voice', 'librispeech_clean'],
    ['Audiobook, harder voices', 'librispeech_other'],
    ['Sentences read aloud', 'fleurs_en'],
    ['Meeting room', 'ami'],
    ['Company phone calls', 'earnings22'],
    ['Volunteers on any microphone', 'common_voice_en'],
  ].map(([name, key]) => ({ name, wrong: bench.public[key].wer_pct, ms: bench.public[key].median_latency_ms, audio: bench.public[key].median_audio_s })),
}
export const methods = [
  ['Speed on a Mac', `Median time for the speech engine to turn a recording into text: ${english.median_latency_ms} ms across 100 English recordings with a median length of ${english.median_audio_s} seconds. One in twenty took longer than ${english.p95_latency_ms} ms. It leaves out the moment Cadence waits to be sure you have stopped. Nano Q3 (MLX) on an M4 MacBook Air.`],
  ['Speed in a browser', `A different test, so don’t compare it directly with the Mac app: one ${browser.runs[0].clips[0].audio.toFixed(1)}-second sentence, run 11 times in Chromium on an M4 Mac. Median ${run('webgpu').ms} ms with WebGPU (Q3) and ${run('wasm').ms} ms with WebAssembly (Q4).`],
  ['Memory and processor', 'The speech helper only, sampled every 0.1 seconds for 3 seconds idle, 41 back-to-back transcriptions, then 3 seconds idle. The app window uses memory of its own.'],
  ['Accuracy', 'Word error rate, or character error rate for Chinese, Japanese and Korean. Whisper normalizer, 50 FLEURS recordings in each language and 100 recordings in each English set.'],
  ['Windows and Linux', 'The installers fetch the 335 MB Q4 GGUF model on first use, with opt-in Whisper and Parakeet GGUF entries in the catalog; the portable packager bundles a 228 MB Q3 GGUF model. Speed and memory here are Mac results. Automated CI harnesses pass on Windows and Linux; physical desktop hardware verification is still under way.'],
]
export const repo = 'https://github.com/happypeepo/Cadence'
export const sources = [
  ['English recordings', repo + '/blob/main/results/public_bench.json'],
  ['14-language study', repo + '/blob/main/docs/q3-700.csv'],
  ['How the tests work', repo + '/blob/main/CONTRIBUTING.md#measurements'],
]
