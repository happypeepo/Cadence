import { useState, useRef } from 'react'
import { Icon, Copy } from './common'
import samples from '../lib/samples.json'

export default function Player() {
  const audio = useRef(null)
  const [sample, pick] = useState(samples[0]),
    [time, seek] = useState(0),
    [playing, play] = useState(false),
    [error, setError] = useState('')
  const fraction = Math.min(1, time / sample.duration)
  const words = sample.text.split(' ')
  const transcript =
    playing || (time > 0 && fraction < 0.999)
      ? words.slice(0, Math.ceil(words.length * fraction)).join(' ')
      : sample.text
  function toggle() {
    if (playing) {
      audio.current.pause()
      play(false)
    } else
      audio.current.play().catch((err) => {
        if (err.name !== 'AbortError') setError('Playback unavailable. Check your audio settings.')
      })
  }
  return (
    <div className="player panel">
      <div className="bar">
        <span className="dots" aria-hidden="true">
          <i />
          <i />
          <i />
        </span>
        <span>cadence — dictation</span>
        <span className="online">
          <Icon name="lock" size={13} />
          local
        </span>
      </div>
      <div className="playbody">
        <audio
          key={sample.name}
          ref={audio}
          preload="none"
          src={'/' + sample.name + '.wav'}
          onPlay={() => play(true)}
          onPause={() => play(false)}
          onTimeUpdate={(e) => seek(e.target.currentTime)}
          onEnded={() => {
            seek(sample.duration)
            play(false)
          }}
        />
        <div className="transport">
          <button className="round" onClick={toggle} aria-label={playing ? 'Pause sample' : 'Play sample'}>
            <Icon name={playing ? 'pause' : 'play'} />
          </button>
          <div className="track">
            <svg viewBox="0 0 580 104" preserveAspectRatio="none" aria-hidden="true">
              {sample.levels.map((level, i) => {
                const h = Math.max(3, level)
                return (
                  <rect
                    key={i}
                    x={4 * i}
                    y={52 - h / 2}
                    width="2.6"
                    height={h}
                    fill="currentColor"
                    opacity={time && i / 145 > fraction ? 0.32 : 1}
                  />
                )
              })}
            </svg>
            <input
              type="range"
              min="0"
              max={sample.duration}
              step=".01"
              value={time}
              aria-label="Seek sample"
              onChange={(e) => {
                audio.current.currentTime = +e.target.value
                seek(+e.target.value)
              }}
            />
          </div>
          <span className="timer">{(time || sample.duration).toFixed(1)}s</span>
        </div>
        <div className="prompt">
          <b>❯</b>
          <span>
            {error || transcript}
            <i className="cursor" />
          </span>
        </div>
        <div className="playerfoot row">
          <label>
            Prerecorded{' '}
            <select
              aria-label="Sample"
              value={sample.name}
              onChange={(e) => {
                audio.current.pause()
                play(false)
                seek(0)
                setError('')
                pick(samples.find((s) => s.name === e.target.value))
              }}
            >
              {samples.map((s) => (
                <option key={s.name} value={s.name}>
                  {s.label}
                </option>
              ))}
            </select>
          </label>
          <Copy text={sample.text} />
        </div>
      </div>
    </div>
  )
}
