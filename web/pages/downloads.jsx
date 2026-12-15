import { Intro, Icon, builds, download, platforms, usePlatform, mb, repo, source } from '../components/common'
const install = [
  [
    'Apple Silicon · macOS 13+',
    'Open the DMG and drag Cadence to Applications. The preview has an ad hoc signature and lacks Apple notarization. Verify the checksum and publisher before allowing the app in Privacy & Security. Allow Microphone, then Accessibility for verified text insertion. Apple Speech requires macOS 26 and installed language assets.',
  ],
  [
    'Windows x64',
    'Extract the entire Q3 archive to a private writable directory and open Start Cadence Q3.cmd. Leave launch at login off for the portable profile. The standalone setup installer downloads Q4 separately.',
  ],
  [
    'Linux x64',
    'Extract the portable archive to a private writable folder. Run ./start-cadence-q3.sh there and leave launch at login off. You need X11 or Wayland libraries, ALSA and libxdo. The Debian package installs dependencies and uses a separate Q4 download.',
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
        The v0.2.1 public preview has wider testing on Apple Silicon. Windows and Linux packages are unsigned.
        Native microphone and delivery tests are still pending there.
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
