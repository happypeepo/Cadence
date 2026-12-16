import { useState } from 'react'
import { Intro, source, repo, Tabs } from '../components/common'
const pipeline = {
  Input:
    'cpal captures mono audio on desktop. The browser uses a permissioned MediaStream and AudioWorklet. The shared Rust resampler targets 16 kHz.',
  Speech:
    'Silero scores 512 samples at a time. Two active frames begin a turn. After 550 ms of silence Smart Turn evaluates up to eight seconds. A 1.6 second timeout bounds the wait.',
  Segments:
    'The Rust segmenter looks for a 500 ms pause after six seconds. At 30 seconds it selects the quietest frame in the previous five seconds.',
  Inference:
    'The desktop supervisor checks host identity and handles switching and recovery. Nano runs in an isolated helper over a local socket or loopback. Browser inference runs in a dedicated worker. WebGPU uses Cadence’s own Q3 engine, and WASM CPU uses ONNX Runtime Web.',
  Text: 'Cadence joins segments using language-aware spacing, parses permitted commands and applies dictionary rules. Check names, code and numbers before sharing.',
  Delivery:
    'Mac insertion requires a verified editable target. A changed selection or window falls back to Copy. Use Copy on Windows, Linux and in the browser. Browser shortcuts only work in the page.',
}
const chapters = [
  [
    'Start here',
    'README.md',
    <>
      <p>
        Choose the <a href="/downloads/">build for your system</a>. Grant microphone permission, select your
        input and use Try dictation on Home. Practice stays out of history and other apps. On Mac, Accessibility
        enables verified insertion, global cancellation and modifier shortcuts.
      </p>
      <p>
        Hold <kbd>Alt</kbd> + <kbd>Space</kbd> (Option + Space on Mac). Speak, then release. Esc cancels. In
        Home → Settings, change the shortcut or choose toggle mode. Where supported you can bind a single
        modifier like Right Option, Fn or Caps Lock.
      </p>
      <p>
        Recording appears in the floating pill or Mac notch. Advanced settings include sound cues, media ducking
        or pause, the default input, launch at login and idle sleep.
      </p>
    </>,
  ],
  [
    'Engines & models',
    'models.toml',
    <>
      <p>
        Apple Silicon on macOS 26 defaults to SpeechAnalyzer. Nine languages are supported. It uses system
        assets, which may need installation. Earlier supported Macs use Nano Q3, a 219 MB MLX GPU download for
        14 languages.
      </p>
      <p>
        Windows and Linux x64 portable builds include the 228 MB Q3_K_M text-only GGUF. Standard installers use
        the 335 MB Q4_K_M CPU model. Keep portable launch at login off. Use Download or repair for a failed
        model check.
      </p>
      <p>
        Quantization compresses weights using fewer bits. A smaller file can change results. Compare{' '}
        <a href="/benchmarks/">matched measurements</a> before choosing. The 191 MB 2-bit MLX experiment is
        outside the app.
      </p>
      <p>
        Switch an available engine and language in Home. Non-Apple hosts sleep after five idle minutes by
        default. Adjust this under advanced settings.
      </p>
    </>,
  ],
  [
    'Hands-free & commands',
    'desktop/src/session.rs',
    <>
      <p>
        Enable wake word under Advanced settings. Follow the calibration prompts for your voice profile and say
        “hey cadence” before dictating. Standby holds the mic open. Clear the saved profile in Settings when
        finished.
      </p>
      <p>
        Enable commands for local dictation. Say “switch to Spanish”, “switch to auto” or “stop listening” as a
        complete utterance. The last disables wake listening. The preview does not execute send, undo, deletion,
        return or selection commands.
      </p>
    </>,
  ],
  [
    'Dictionary & snippets',
    'desktop/src/dictionary.rs',
    <>
      <p>
        Add a replacement like “get hub” → “GitHub” in Dictionary. Word boundaries keep partial matches out.
        Multiple spoken forms can share a spelling. Workspace vocabulary from MCP sits in memory.
      </p>
      <p>
        Define a snippet with a trigger and body. Say the trigger alone, or use “insert” or “snippet” before it
        when prefix mode is on. Variables include <code>{'{{date}} {{iso_date}} {{time}}'}</code>. Desktop
        clipboard expansion requires a separate opt-in. Text-only external calls never read the clipboard.
      </p>
    </>,
  ],
  [
    'Privacy & storage',
    'desktop/src/settings.rs',
    <>
      <p>
        Recognition happens on this device. First setup, model repair, Apple language assets and wake
        calibration can use the network. New desktop profiles start with history, WAV storage, commands, wake
        mode, clipboard variables and external access off.
      </p>
      <p>
        Unsaved text remains on Home until dismissed, replaced, cleared or quit. Enable history for search.
        Audio saving requires history, caps each recording at five minutes and supports one week or one, three
        or six months of retention. Turning it off keeps existing expiry dates. Clear clips in History. Retry a
        complete clip, review the preview or restore the original text.
      </p>
      <p>
        Quit before removing local app data. Configuration lives under dev.cadence.desktop in
        ~/Library/Application Support on Mac, %APPDATA% on Windows and $XDG_CONFIG_HOME (usually ~/.config) on
        Linux. Portable builds use a separate profile. Copies in other apps and backups remain separate.
      </p>
      <p>
        The website contacts GitHub for release metadata and stars. Loading the model fetches pinned files from
        Hugging Face and GitHub. The browser caches verified weights in Cache Storage. History is optional text
        in localStorage. Clear history, delete downloads and remove dictionary rules, or clear all site data in
        browser settings. Revoke microphone permission there too.
      </p>
    </>,
  ],
  [
    'Browser guide',
    'web/README.md',
    <>
      <p>
        Open the <a href="/playground/">playground</a> over HTTPS. Select WebGPU when available, or WASM CPU.
        WebGPU downloads a 230 MB Q3 model pack and WASM a 306 MB Q4 pack. Allow about 16 MB more for the runtime.
        Switch with Unload model. Choose clean or verbatim speech. WebGPU is tested in Chromium and WebKit on an
        Apple silicon Mac. Windows and Firefox are untested.
      </p>
      <p>
        After five idle minutes the model sleeps to free memory. It wakes from the browser’s cache when you next
        record or choose a file. It stays loaded if the browser could not store the download.
      </p>
      <p>
        Use the page’s Space shortcut outside controls, the record button or a supported file up to 64 MB and
        ten minutes. In wake mode, say “hey cadence” and pause. Nano checks recognized turns instead of using
        the desktop voice profile. Stop closes the microphone. Esc or hiding the recording tab cancels capture.
      </p>
      <p>
        Browser permissions cannot provide global shortcuts, background capture, system insertion, native media
        controls or CLI access. Copy or save the transcript yourself. Try the{' '}
        <a href="/lab/">offline challenge</a> after loading. Storage quotas and private browsing can prevent
        persistence.
      </p>
    </>,
  ],
  [
    'CLI & MCP',
    'integrations/README.md',
    <>
      <p>
        Start the desktop app. Enable external controls and grant only the permissions needed. Local clients
        under your account share those grants. Microphone, insertion, saved history and vocabulary read/write
        are separate. A connected agent may forward text to its own provider.
      </p>
      <pre>
        {
          'cadence-desktop --status\ncadence-desktop --dictate --no-paste\ncadence-desktop --toggle\ncadence-desktop --cancel\ncadence-desktop --history'
        }
      </pre>
      <p>
        Also available are --start, --stop, --last and Unix signals SIGUSR1 and SIGUSR2. Install the optional
        stdio server from the repository and preview the plugin configuration.
      </p>
      <pre>
        {
          'cargo install --path crates/cadence-mcp\ncadence-mcp --install-plugin codex --dry-run\ncadence-mcp --stdio'
        }
      </pre>
      <p>
        Use cadence_status for readiness, cadence_dictate to return text and cadence_sync_workspace_vocab for
        project terms. Integrations include Claude Code, Cursor, Antigravity, Raycast and Codex.
      </p>
    </>,
  ],
  [
    'Troubleshooting',
    'docs/v0.2.1.md',
    <>
      <p>
        If a shortcut conflicts, change it or use Try dictation. If you get no input, check system microphone
        access, select the device again and try normal volume. For a missing Mac language, install its asset or
        switch to Nano. Use Copy whenever the destination is uncertain.
      </p>
      <p>
        For a browser download failure, check storage space and retry. Verified files are reused. Close other
        tabs if memory is tight. If GPU initialization fails, select WASM CPU. If permission is denied, reopen
        site settings or transcribe an audio file.
      </p>
    </>,
  ],
  [
    'Reproduce & contribute',
    'CONTRIBUTING.md',
    <>
      <p>
        For the native project use Rust 1.95, Python 3.12 and uv. MLX needs Apple Silicon and the Xcode Metal
        toolchain. Provision weights before running host tests.
      </p>
      <pre>
        {
          'uv sync --locked --extra dev --extra phone\ncargo test --locked --workspace\nuv run --locked python -m bench.public_bench --model models/nano-q3\nuv run --locked python -m bench.render_charts --check'
        }
      </pre>
      <p>
        For the website, run <code>npm ci</code> and <code>npm run dev</code> in web/. See the{' '}
        <a href={source('web/README.md')}>browser measurement guide</a> for the test harness. Include synthetic
        reproduction steps and hardware details with changes. Avoid committing personal recordings or
        credentials.
      </p>
      <p>
        <a href={repo + '/blob/main/LICENSE'}>PolyForm Noncommercial 1.0.0</a> covers Cadence. Commercial use
        needs separate permission. Model and runtime licenses are listed in <a href="/notices.txt">Notices</a>.
      </p>
    </>,
  ],
]
export default function Docs() {
  const [step, pick] = useState('Input')
  return (
    <div className="wrap docs">
      <Intro title="Documentation" label="docs">
        From a first dictation to a local integration. Desktop instructions cover the v0.2.1 public preview.
      </Intro>
      <div className="panel block">
        <h3>How a recording becomes text</h3>
        <Tabs items={Object.keys(pipeline)} value={step} onChange={pick} />
        {pipeline[step]}
      </div>
      <div className="reading">
        <aside>
          {chapters.map(([name]) => (
            <a key={name} href={'#' + name.split(' ')[0].toLowerCase()}>
              {name}
            </a>
          ))}
        </aside>
        <article>
          {chapters.map(([name, file, body]) => (
            <section key={name} id={name.split(' ')[0].toLowerCase()}>
              <h2>{name}</h2>
              {body}
              <a className="small" href={source(file)}>
                {file} ↗
              </a>
            </section>
          ))}
        </article>
      </div>
    </div>
  )
}
