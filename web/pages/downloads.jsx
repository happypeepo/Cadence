import { Intro, Icon, builds, download, platforms, usePlatform, mb, repo, source } from '../components/common'
const install = [
  [
    'Apple Silicon · macOS 13+',
    'Open the DMG and drag Cadence to Applications. The preview has an ad hoc signature and lacks Apple notarization. Verify the checksum and publisher before allowing the app in Privacy & Security. Allow Microphone, then Accessibility for verified text insertion. Apple Speech on macOS 26 covers 54 locales with installed language assets.',
  ],
  [
    'Windows x64',
    'Run the setup installer. Windows SmartScreen may warn because the preview is unsigned. Cadence downloads its 335 MB speech model the first time it starts (opt-in Whisper and Parakeet GGUF entries are also in the catalog).',
  ],
  [
    'Linux x64',
    'Install the Debian package, or extract the tar.gz on other distributions. Needs X11 or Wayland libraries, ALSA and libxdo. Default hotkey is Ctrl+Alt+Space, with verified Wayland libei delivery over XDG RemoteDesktop Portal. Cadence downloads its 335 MB speech model the first time it starts.',
  ],
]
export default function Downloads({ release, releases, fresh }) {
  const os = usePlatform(),
    files = builds(release)
  return (
    <div className="wrap downloads">
      <Intro label="downloads" title="Get Cadence">
        Free for noncommercial use. {release.tag_name} ·{' '}
        {fresh ? 'GitHub releases' : 'Bundled release snapshot'}. Check the architecture before installing.
      </Intro>
      <div className="outline">
        This public preview is verified end-to-end on Apple Silicon. Windows and Linux packages are unsigned;
        Wayland libei, Windows UIA, Draw, Notes, system audio and CLI diagnostics pass CI harnesses, with
        physical desktop hardware verification still pending.
      </div>
      {platforms.map((p, i) => (
        <div key={p} className="platform">
          <div>
            <h3>
              {p} {os === i && <small className="accent"> / detected OS</small>}
            </h3>
            <span className="muted">{install[i][0]}</span>
          </div>
          <div>
            <p>{install[i][1]}</p>
            <div className="row">
              {files[i] ? (
                <a className={'btn ' + (i === os ? 'primary' : '')} href={download(release, files[i])}>
                  <Icon name="down" />
                  {files[i].name.includes('Q3') ? 'Portable Q3' : p} · {mb(files[i].size)}
                </a>
              ) : (
                <span>No compatible asset listed</span>
              )}
              {release.assets
                .filter(
                  (a) =>
                    a !== files[i] &&
                    (i === 1 ? /setup\.exe$/ : i === 2 ? /\.deb$|x86_64-linux\.tar\.gz$/ : /^$/).test(a.name),
                )
                .map((a) => (
                  <a key={a.name} href={download(release, a)}>
                    {a.name.split('.').pop()} · {mb(a.size)}
                  </a>
                ))}
            </div>
          </div>
        </div>
      ))}
      <p>
        On another architecture? Try the <a href="/playground/">browser playground</a> or see the{' '}
        <a href={source('CONTRIBUTING.md')}>source build guide</a>.
      </p>
      <h2>Release history</h2>
      {releases.map((r) => (
        <details key={r.tag_name}>
          <summary>
            {r.tag_name} ·{' '}
            {r.prerelease ? 'Experimental' : /^v0\./.test(r.tag_name) ? 'Public preview' : 'Stable'} ·{' '}
            {r.assets.length} files
          </summary>
          <p>{r.body?.split('\n\n')[0].replaceAll('**', '')}</p>
          <a href={repo + '/releases/tag/' + encodeURIComponent(r.tag_name)}>
            Full release notes and changelog ↗
          </a>
          <ul>
            {r.assets.map((a) => (
              <li key={a.name}>
                <a href={download(r, a)}>{a.name}</a> · {a.size < 100000 ? a.size + ' B' : mb(a.size)}
              </li>
            ))}
          </ul>
        </details>
      ))}
      <p>
        <a href={repo + '/releases'}>All GitHub releases ↗</a>
      </p>
    </div>
  )
}
