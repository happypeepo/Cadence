import Link from 'next/link'
import { useState } from 'react'
import { builds, download, Icon, Logo, mb, platforms, Tabs, usePlatform } from '../components/common'
import Player from '../components/Player'
import { faq } from '../lib/site.mjs'

const topics = {
  shortcuts: [
    'Hold to talk',
    'Hold the global shortcut (Option+Space on Mac, Alt+Space on Windows, Ctrl+Alt+Space on Linux) and speak. Release to finish, or press Esc to cancel. Switch to toggle mode for longer notes.',
  ],
  'wake word': [
    'Go hands-free',
    'Enable wake listening and calibrate your voice. Silero detects speech, then Smart Turn checks whether a pause ends your thought.',
  ],
  dictionary: [
    'Keep the spelling you use',
    'Map spoken words to project names. Snippets expand a whole phrase and can include the date, time or an explicitly enabled clipboard value.',
  ],
  engines: [
    'Choose where speech runs',
    'Switch hosts on Mac while the app stays open — Apple Speech (54 locales), Nano MLX, or opt-in Whisper and Parakeet GGUF models. Battery-aware idle sleep releases the Nano host after five minutes by default.',
  ],
  history: [
    'Keep only what you choose',
    'Text history starts off. Enable it to search locally. Optional WAV clips cover up to five minutes, with replay, retry preview, restore and timed deletion.',
  ],
  delivery: [
    'Return to the right field',
    'On Mac and Linux Wayland (via AT-SPI and libei), Cadence checks the focused editable field before insertion and blocks password fields everywhere. If the target changes, use Copy.',
  ],
}
const engines = [
  ['Nano Q3 · MLX', 219, '14 languages · Mac GPU', '5.50%'],
  ['Apple Speech', 0, '54 locales · macOS 26', '7.87%'],
  ['Nano Q4 · GGUF', 335, '14 languages · x64 CPU', '5.60%'],
  ['Nano Q3 · portable', 228, '14 languages · x64 CPU', 'Separate study'],
]
function Desktop() {
  const [tab, setTab] = useState('shortcuts'),
    [step, setStep] = useState(0)
  const [fixed, setFixed] = useState(true)
  const engine = engines[step % 4]
  const next = () => setStep(step + 1)
  return (
    <section className="wrap section">
      <div className="kicker">01 / Desktop</div>
      <h2>From the mic to your cursor.</h2>
      <Tabs
        items={Object.keys(topics)}
        value={tab}
        onChange={(x) => {
          setTab(x)
          setStep(0)
        }}
      />
      <div className="two feature">
        <div>
          <h3>{topics[tab][0]}</h3>
          <p>{topics[tab][1]}</p>
          <Link href="/docs/">Read the guide →</Link>
        </div>
        <div className="panel example">
          <div className="row">
            <Icon name="wave" />
            cadence / {tab}
            <small>Example</small>
          </div>
          {tab === 'shortcuts' && (
            <>
              <div className="outline">
                {step % 2 ? 'Press to start and stop' : 'Hold to talk'} · <kbd>Alt</kbd> + <kbd>Space</kbd>
              </div>
              <button onClick={next}>Mode · {step % 2 ? 'toggle' : 'hold'} ↔</button>{' '}
              <span className="muted">Esc cancels</span>
            </>
          )}
          {tab === 'wake word' && (
            <>
              <div className="outline">
                {
                  [
                    'Listening for “hey cadence”',
                    'Wake phrase detected',
                    'Silero · speech started',
                    'Smart Turn · end detected',
                    '❯ Send the notes on Friday.',
                  ][step % 5]
                }
              </div>
              <button onClick={next}>
                {['Say “hey cadence”', 'Start speaking', 'Pause', 'Show transcript', 'Listen again'][step % 5]}{' '}
                →
              </button>
            </>
          )}
          {tab === 'dictionary' && (
            <>
              <div className="outline">
                ❯ {fixed ? 'Review the GitHub issue.' : 'Review the get hub issue.'}
              </div>
              <button onClick={() => setFixed(!fixed)}>get hub → GitHub · {fixed ? 'on' : 'off'}</button>
            </>
          )}
          {tab === 'engines' && (
            <>
              <p>
                {engine[2]} · {engine[1]} MB model{!engine[1] ? ' (OS assets vary)' : ''}
              </p>
              <meter min="0" max="335" value={engine[1]} aria-label="Download size" />
              <p>
                {engine[3]} · <Link href="/benchmarks/">English WER ↗</Link>
              </p>
              <button onClick={next}>{engine[0]} ↔</button>
            </>
          )}
          {tab === 'history' && (
            <>
              <div className="outline">
                {step % 2 ? '↳ Notes for Friday · WAV · 4.5s' : 'History off · unsaved'}
              </div>
              <button onClick={next}>Save history · {step % 2 ? 'on' : 'off'}</button>
            </>
          )}
          {tab === 'delivery' && (
            <>
              <div className="outline">
                {step % 2 ? 'Field changed → Copy only' : 'Same field → Insert text'}
              </div>
              <button onClick={next}>{step % 2 ? 'Return to original field' : 'Switch fields'} →</button>
            </>
          )}
        </div>
      </div>
    </section>
  )
}
export default function Home({ release }) {
  const os = usePlatform(),
    assets = builds(release)
  return (
    <>
      <section className="hero">
        <div className="heroInner">
          <Link className="version" href="/downloads/">
            <i /> {release.tag_name} <span>·</span>{' '}
            {/^v0\./.test(release.tag_name) || release.prerelease ? 'public preview' : 'release'} <span>↗</span>
          </Link>
          <h1>
            <span className="sr-only">Cadence — </span>
            <Logo />
            <span>Private voice dictation.</span>
          </h1>
          <p>
            Hold a shortcut or say “hey cadence” to turn speech into text. <br />
            Runs on your device, even offline.
          </p>
          <div className="cta" aria-label="Desktop downloads and browser playground">
            {platforms.map((name, i) => {
              const asset = assets[i]
              return (
                <a
                  key={name}
                  className={'btn ' + (os === i ? 'primary' : '')}
                  aria-label={'Download for ' + name + (asset ? ' · ' + mb(asset.size) : ' · options')}
                  href={asset ? download(release, asset) : '/downloads/'}
                >
                  <Icon name="down" />
                  <span>
                    {name}
                    <small>
                      {i === 0 ? 'ARM64' : asset?.name.includes('Q3') ? 'x64 Q3' : 'x64'} ·{' '}
                      {asset ? mb(asset.size) : 'See builds'}
                    </small>
                  </span>
                </a>
              )
            })}
            <Link className={'btn ' + (os == null ? 'primary' : '')} href="/playground/">
              <Icon name="terminal" />
              <span>
                Playground<small>Try in browser</small>
              </span>
            </Link>
          </div>
          <div className="meta">
            {os != null && (
              <>
                {os === 0 ? 'Mac · Apple Silicon only' : platforms[os] + ' detected'} <span> / </span>
              </>
            )}
            <Link href="/downloads/">Install guide &amp; all builds ↗</Link>
          </div>
          <Player />
          <p className="fine">Free for noncommercial use · Source-available · No subscription</p>
        </div>
      </section>
      <Desktop />
      <section className="wrap section">
        <div className="kicker">02 / Measurements</div>
        <h2>How fast is local dictation?</h2>
        <div className="two">
          <div>
            <p>
              On an M4 MacBook Air, Nano Q3 took a median of 94.1 ms to transcribe English FLEURS clips. The
              median clip lasted 9.39 seconds.
            </p>
            <p>These timings cover the MLX host. Measure the browser engine on your own device in the Lab.</p>
            <Link href="/benchmarks/">Explore the results →</Link>
          </div>
          <div className="panel example">
            <div className="row">
              <Icon name="wave" />
              MLX · 100 clips<small>English</small>
            </div>
            {[
              [94.1, 'median'],
              [135.6, 'p95'],
            ].map(([v, l]) => (
              <div key={l}>
                <p>
                  {l} · {v} ms
                </p>
                <meter max="150" value={v} aria-label={l} />
              </div>
            ))}
          </div>
        </div>
      </section>
      <section className="wrap section">
        <div className="kicker">03 / Cadence Lab</div>
        <h2>Put your hardware to the test.</h2>
        <p>Try a noisy recording, race the keyboard or disconnect and dictate.</p>
        <Link className="btn" href="/lab/">
          Open the Lab <Icon name="arrow" />
        </Link>
      </section>
      <section className="wrap section">
        <div className="kicker">04 / Comparison</div>
        <h2>Which dictation app fits your setup?</h2>
        <p>
          Compare offline use, model downloads and pricing across Cadence, Wispr Flow, Superwhisper, Handy and
          BetterWispr.
        </p>
        <Link href="/compare/">Read the comparative study →</Link>
      </section>
      <section className="wrap section faq">
        <h2>Common questions</h2>
        {faq.map(([q, a]) => (
          <details key={q}>
            <summary>{q}</summary>
            <p>{a}</p>
          </details>
        ))}
      </section>
    </>
  )
}
