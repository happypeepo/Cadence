// Comparisons with other apps. Cadence reflects v0.4.0; other apps' prices and features come from each maker's own pages, checked 16 December 2026, and match components/Compare.jsx.
// Response times are the published medians on superwhisper.com/benchmarks (Apple M4 for local models), read 16 December 2026.
// Accuracy comes from lib/bench.json: the same recordings through each speech model.
import bench from '../../lib/bench.json'
import { facts, languages, repo } from './facts'

const first = (s) => (/^\d/.test(s) ? parseFloat(s) : null)
export const perLanguage = bench.offline.map((r) => ({ name: languages[r.lang.slice(0, 2)], cadence: first(r.cadence), whisper: first(r['whisper-turbo']), parakeet: first(r['parakeet-v3']) }))
export const noise = bench.noise.map((r) => ({ name: { 'babble 15 dB': 'People talking nearby', clean: 'Quiet', 'pink 10 dB': 'Steady loud noise' }[r.noise] || r.noise, cadence: +r.cadence, whisper: +r['whisper-turbo'], parakeet: +r['parakeet-v3'] }))
const mb = (n) => (n < 1000 ? n + ' MB' : n / 1000 + ' GB')
const wait = facts.speed.ms / 1000
export const charts = [
  {
    title: 'Space the speech files take', show: mb,
    rows: [['Cadence', facts.model.mac], ['Handy, Parakeet', 478], ['Superwhisper, Parakeet', 494], ['Superwhisper, Cohere', 1300], ['Handy, Cohere', 1800]],
    note: 'Cadence uses a small model from the Cohere family. Superwhisper and Handy also have smaller, less accurate choices, from 75 MB and 31 MB.',
  },
  {
    title: 'Wait for the text', show: (n) => n.toFixed(2) + ' s',
    // results/step2_report.md: median compute, 450 shared FLEURS clips, interleaved on one Mac. The report itself calls this gap a tie.
    matched: [['Cadence', 0.249], ['Parakeet V3', 0.261]],
    rows: [['Cadence', wait], ['Superwhisper, Parakeet', 0.07], ['Superwhisper, cloud', 0.41], ['Superwhisper, Cohere', 0.45], ['Superwhisper, Whisper Turbo', 1.23], ['Wispr Flow, cloud', 1.28]],
    note: 'The first test used an earlier Cadence model, and the gap is small. In the second, we timed Cadence’s speech engine and Superwhisper timed the rest, on different recordings of about ten seconds. Local apps ran on an M4.',
  },
  {
    title: 'A year’s cost', show: (n) => '$' + n,
    rows: [['Cadence', 0], ['Handy', 0], ['Superwhisper Pro', 102], ['Wispr Flow Pro', 180]],
    note: 'Paid monthly, US prices. Both paid apps have limited free plans.',
  },
]
export const apps = ['Cadence', 'Wispr Flow', 'Superwhisper', 'Handy', 'VoiceInk', 'BetterWispr']
export const table = [
  ['Works offline', 'Yes', 'No', 'With local models', 'Yes', 'With local models', 'With local models'],
  ['Wait for the text', wait.toFixed(2) + ' s', '1.28 s', 'From 0.07 s', '—', '—', '—'],
  ['Speech files', `0 or ${facts.model.mac} MB on a Mac`, 'None, it’s in the cloud', '75 MB to 3 GB', '31 MB to 1.8 GB', '—', '—'],
  ['Where speech is written', 'Your computer', 'Cloud', 'Your computer or cloud', 'Your computer', 'Your computer or cloud', 'Your computer, or an optional service'],
  ['Price', 'Free, noncommercial', 'Limited free, Pro $15 a month', 'Free, Pro $8.49 a month', 'Free', 'From $25 once', 'Free'],
  ['Runs on', 'Mac, Windows, Linux', 'Mac, Windows, iPhone, Android', 'Mac, Windows, Linux, iPhone, Android', 'Mac, Windows, Linux', 'Mac', 'Mac'],
  ['Start by voice', '“Hey cadence”', 'Hands-free mode', 'Shortcut only', 'Shortcut only', '—', 'Shortcut only'],
  ['Your own spellings', 'Yes', 'Yes', 'Yes', 'Yes', 'Yes', 'Yes'],
  ['Rewrites text with AI', 'Opt-in local or BYOK LLM Modes (+ Apple Intelligence)', 'Yes', 'Yes', 'Optional', 'Optional', 'Editing commands'],
  ['Screen Draw while speaking', 'Yes, local (opt-in)', 'No', 'Yes', 'No', 'No', 'No'],
  ['Meeting notes', 'Yes, local with screenshots, system audio & speaker diarization', '—', 'Yes', 'No', '—', 'Yes'],
  ['Open source', 'Source available', '—', '—', 'Yes, MIT', 'Source available', 'Yes, Apache 2.0'],
]
export const links = [
  ['Wispr Flow pricing', 'https://wisprflow.ai/pricing'], ['Superwhisper models', 'https://superwhisper.com/models'], ['Superwhisper’s speed tests', 'https://superwhisper.com/benchmarks'],
  ['Handy models', 'https://handy.computer/docs/models'], ['VoiceInk', 'https://tryvoiceink.com/'], ['BetterWispr', 'https://github.com/opennookorg/betterwispr'], ['Our quantization & holdout tests', repo + '/blob/main/docs/quant_report.md'],
]
