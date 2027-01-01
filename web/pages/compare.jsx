import { Intro, source, repo } from '../components/common'
import { Bars } from '../components/Charts'
import Compare from '../components/Compare'

const study = [
  [
    'Wispr Flow',
    'Offline use without a weekly limit',
    <>
      Cadence runs recognition on your device after setup. For noncommercial use there is no weekly word limit.
      Wispr Flow relies on a connection for transcription and limits free desktop usage. Flow Pro lists $15
      monthly.
    </>,
    'Flow offers mobile apps and Command Mode for rewriting selected text.',
    [
      [
        'Flow word limits',
        'https://docs.wisprflow.ai/articles/3715544288-weekly-word-limit-not-resetting-troubleshooting-guide',
      ],
      [
        'Connection requirements',
        'https://docs.wisprflow.ai/articles/2012729330-why-your-dictation-was-cancelled-tap-vs-hold-and-interrupted-starts',
      ],
      ['Pricing', 'https://wisprflow.ai/pricing'],
      ['Cadence license', source('LICENSE')],
    ],
  ],
  [
    'Superwhisper',
    'A smaller local Cohere download without a paid tier',
    <>
      Cadence’s 219 MB Mac model includes all 14 Nano languages. Superwhisper lists its local Cohere Transcribe
      model at 1.3 GB on Pro. That makes the Cadence weights about 83% smaller, using decimal units.
    </>,
    'Superwhisper’s free Fast model is smaller still at 75 MB and its Pro tier includes cloud modes. Cadence v0.4.0 adds opt-in Whisper and Parakeet GGUF catalog entries, Apple Speech (54 locales on macOS 26), and opt-in local or BYOK LLM Modes.',
    [
      ['Superwhisper model catalog', 'https://superwhisper.com/models'],
      ['Cadence MLX weights', 'https://huggingface.co/happypeepo/cohere-transcribe-2.0-nano-3bit'],
    ],
  ],
  [
    'Handy',
    'Less disk space for a local Cohere model',
    <>
      Cadence’s Windows and Linux portable builds include 228 MB of Nano weights. Handy documents a roughly 1.8
      GB Cohere option. Nano saves about 1.57 GB in this pairing. Cadence also supports automatic language
      detection.
    </>,
    'Both run offline. Handy offers other models and its MIT license allows broader reuse.',
    [
      ['Handy model guide', 'https://handy.computer/docs/models'],
      ['Handy source', 'https://github.com/cjpais/Handy'],
      ['Portable model', source('tools/gguf-q3/q3.toml')],
    ],
  ],
  [
    'BetterWispr',
    'More desktop platforms and local dictation controls',
    <>
      Cadence offers builds for Windows and Linux x64 alongside Apple Silicon macOS 13+. BetterWispr requires
      macOS 14 or later. Cadence’s optional MCP server can request dictation and sync workspace terms.
      BetterWispr documents read-only meeting access for MCP clients.
    </>,
    'BetterWispr supports Intel Macs and adds calendar integration. Its Apache 2.0 license is more permissive. Cadence v0.4.0 adds verified Linux Wayland libei delivery and WeSpeaker ONNX speaker diarization in Notes; physical Windows and Linux desktop hardware sign-off is still pending.',
    [
      ['BetterWispr features', 'https://github.com/opennookorg/betterwispr'],
      ['BetterWispr releases', 'https://github.com/opennookorg/betterwispr/releases'],
      ['Cadence builds', repo + '/releases'],
      ['MCP permissions', source('integrations/README.md')],
    ],
  ],
]
export default function Comparison() {
  return (
    <div className="wrap benchmark compare">
      <Intro label="comparison · v0.4.0" title="Where does Cadence have an edge?">
        Choose Cadence for offline dictation without a weekly cap, small local Cohere models and a programmable
        desktop app. It’s free for noncommercial use.
      </Intro>
      <div className="row jump">
        {study.map(([name]) => (
          <a key={name} href={'#' + name.toLowerCase().replaceAll(' ', '-')}>
            {name} ↓
          </a>
        ))}
        <a href="#matrix">All features ↓</a>
      </div>
      {study.map(([name, edge, body, trade, links]) => (
        <section key={name} id={name.toLowerCase().replaceAll(' ', '-')} className="study">
          <div>
            <h2>Cadence vs {name}</h2>
            <strong>{edge}</strong>
          </div>
          <div>
            <p>{body}</p>
            <p>{trade}</p>
            <div className="row">
              {links.map(([label, url]) => (
                <a key={label} href={url}>
                  {label} ↗
                </a>
              ))}
            </div>
          </div>
        </section>
      ))}
      <h2>How much space do the models take?</h2>
      <p>
        Selected local Cohere configurations, in decimal MB. These are different models. Size alone cannot
        predict accuracy or speed. App installers, OS assets and working memory are separate.
      </p>
      <Bars
        title="Local model files"
        unit=" MB"
        rows={[
          ['Cadence MLX Q3', 219],
          ['Cadence GGUF Q3', 228],
          ['Superwhisper Cohere', 1300],
          ['Handy Cohere', 1800],
        ]}
      />
      <h2>Which accuracy results are comparable?</h2>
      <p>
        Cadence’s earlier Nano Q4 host scored lower error than Whisper Turbo over 700 matched FLEURS clips, and
        lower than Parakeet V3 on 450 shared clips. These tests used model ports on the same recordings. They
        cannot establish an accuracy ranking for the finished apps.
      </p>
      <div className="charts">
        <Bars
          title="14 languages · 50 clips each"
          unit="%"
          rows={[
            ['Cadence Q4', 6.41],
            ['Whisper Turbo', 7.67],
          ]}
        />
        <Bars
          title="9 languages · 50 clips each"
          unit="%"
          rows={[
            ['Cadence Q4', 6.67],
            ['Parakeet V3', 10.18],
          ]}
        />
      </div>
      <p>
        Mean word error, with character error for Chinese, Japanese and Korean. The 14-language confidence
        intervals overlap. See the <a href={source('results/step2_report.md')}>paired audio study</a> and{' '}
        <a href="/benchmarks/">current Q3 benchmarks</a>.
      </p>
      <h2 id="matrix">Feature comparison</h2>
      <Compare />
      <div className="row">
        <a className="btn primary" href="/downloads/">
          Download Cadence
        </a>
        <a className="btn" href="/lab/">
          Test your device →
        </a>
      </div>
    </div>
  )
}
