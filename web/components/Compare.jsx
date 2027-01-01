import { useState } from 'react'
import { Bars } from './Charts'
import { repo, source } from './common'
const products = [
  [
    'Cadence',
    repo,
    [
      'Local',
      'Yes',
      'Free · noncommercial',
      'Mac ARM, Win/Linux x64 (X11 + Wayland)',
      'Apple (54 locales), Nano MLX / GGUF, Whisper, Parakeet',
      '0 MB + OS assets or 219–335 MB',
      '23.8 MB Mac DMG · v0.4.0',
      '~25 MB app alone',
      'Toggle + “hey cadence”',
      '14-lang + custom, opt-in natural (gated)',
      'Rules, snippets, active repo, MCP',
      'Diarized notes, opt-in LLM Modes, CLI, MCP',
    ],
  ],
  [
    'Wispr Flow',
    'https://wisprflow.ai/pricing',
    [
      'Cloud',
      'No',
      'Limited free · $15/mo Pro',
      'Mac, Win, iOS, Android',
      'Canto family',
      'Cloud',
      '—',
      '—',
      'Hands-free · Hey Flow command prefix',
      'Command Mode',
      'Dictionary, snippets',
      'MCP connectors',
    ],
  ],
  [
    'Superwhisper',
    'https://superwhisper.com/models',
    [
      'Local + cloud',
      'Local modes',
      'Free · $8.49/mo Pro',
      'Mac, Win, Linux, iOS, Android',
      'Whisper, Parakeet, Cohere, cloud',
      '75 MB to 3 GB',
      '—',
      '—',
      'Hotkey modes',
      'Prompt modes',
      'Vocabulary, replacements',
      'CLI',
    ],
  ],
  [
    'Handy',
    'https://github.com/cjpais/Handy',
    [
      'Local ASR',
      'Yes',
      'Free · MIT',
      'Mac, Win, Linux',
      'Whisper, Parakeet, Cohere',
      'Parakeet V3 ~478 MB',
      '—',
      '—',
      'Toggle',
      '—',
      'Custom words',
      'CLI, signals, source',
    ],
  ],
  [
    'BetterWispr',
    'https://github.com/opennookorg/betterwispr',
    [
      'Local + optional API',
      'Local models',
      'Free · Apache 2.0',
      'Mac 14+ · ARM and Intel',
      'Whisper, Parakeet, Cohere, Apple',
      '—',
      '22.2 MB ARM DMG · v0.1.6',
      '—',
      'Hold or toggle',
      'Punctuation, editing',
      'Vocabulary, corrections',
      'MCP meeting access',
    ],
  ],
  [
    'VoiceInk',
    'https://tryvoiceink.com/',
    [
      'Local + cloud',
      'Local models',
      'From $25 once · source available',
      'Mac',
      'Parakeet, Nemotron, cloud',
      '—',
      '—',
      '—',
      '—',
      '—',
      'Custom vocabulary',
      'Source available',
    ],
  ],
]
const rows = [
  'Inference',
  'Offline',
  'Pricing · USD',
  'Platforms',
  'Models',
  'Local model size',
  'Installer',
  'Idle memory',
  'Hands-free / wake',
  'Commands',
  'Vocabulary',
  'Integration',
]
export default function Compare() {
  const [chosen, choose] = useState('All'),
    [local, toggle] = useState(false)
  const show = products.filter(
    ([name, , spec], i) => !i || ((chosen === name || chosen === 'All') && (!local || spec[1] !== 'No')),
  )
  return (
    <>
      <div className="row">
        <label>
          Compare with{' '}
          <select value={chosen} onChange={(e) => choose(e.target.value)}>
            <option>All</option>
            {products.slice(1).map(([name]) => (
              <option key={name}>{name}</option>
            ))}
          </select>
        </label>
        <label>
          <input type="checkbox" checked={local} onChange={(e) => toggle(e.target.checked)} /> Offline options
          only
        </label>
      </div>
      <p>
        Cadence updated for v0.4.0 (December 29, 2026); other products checked December 16, 2026. A dash means
        unverified. Local modes can keep audio on-device. Optional cloud processing and connected apps have
        separate data policies.
      </p>
      <div className="tablebox">
        <table className="matrix">
          <thead>
            <tr>
              <th>Capability</th>
              {show.map(([name, url]) => (
                <th key={name}>
                  <a href={url}>{name} ↗</a>
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {rows.map((row, i) => (
              <tr key={row}>
                <th>{row}</th>
                {show.map(([name, , spec]) => (
                  <td key={name}>{spec[i]}</td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <p>
        Sources include the linked products,{' '}
        <a href="https://github.com/opennookorg/betterwispr/releases/tag/v0.1.6">BetterWispr downloads</a>,{' '}
        <a href="https://docs.wisprflow.ai/articles/4816967992-how-to-use-command-mode/">Flow commands</a>,{' '}
        <a href="https://wisprflow.ai/data-controls">data controls</a>,{' '}
        <a href="https://superwhisper.com/linux">Superwhisper Linux</a>,{' '}
        <a href="https://handy.computer/docs/models">Handy models</a>,{' '}
        <a href="https://handy.computer/docs/advanced">custom words</a> and{' '}
        <a href="https://tryvoiceink.com/docs/realtime-transcription">VoiceInk modes</a>.
      </p>
      <h2>What the vendors measured</h2>
      <div className="charts">
        <Bars
          title="Cloud · eight datasets"
          rows={[
            ['S1 Voice', 6.6],
            ['Flow raw', 8.7],
          ]}
          unit="% WER"
        />
        <Bars
          title="Cloud · processing speed"
          rows={[
            ['S1 Voice', 26],
            ['Flow raw', 5.1],
          ]}
          unit="×"
          higher
        />
      </div>
      <p>
        <a href="https://superwhisper.com/benchmarks">Superwhisper’s benchmark</a> covers both cloud entries.
        Its <a href="https://superwhisper.com/models">local models</a> include Parakeet V3 at 118× and Cohere at
        24× in its setup. <a href="https://wisprflow.ai/canto-2">Wispr reports</a> 2.1% WER on English FLEURS,
        below Cadence’s 6.32% on a 100-clip subset. The{' '}
        <a href="https://superwhisper.com/benchmarks/wispr-flow-raw">raw Flow run</a> measured a 1.28 s response
        time. The samples and protocols differ.
      </p>
      <p>
        No matched end-to-end app latency, idle CPU or RAM trial covers these six apps. See the{' '}
        <a href={source('results/step2_report.md')}>matched model study</a> for Whisper and Parakeet results.
        Those runs used model ports, outside the Handy app.
      </p>
    </>
  )
}
