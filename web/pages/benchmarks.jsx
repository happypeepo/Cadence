import { useState } from 'react'
import { Intro, Tabs, source } from '../components/common'
import { Bars, Plot, Heat, Method, avg, round, percentile as pct } from '../components/Charts'
import Compare from '../components/Compare'
import data from '../lib/bench.json'
import native from '../public/native.json'
import browser from '../public/browser.json'

const names = ['FLEURS', 'Libri clean', 'Libri other', 'Common Voice', 'AMI', 'Earnings 22']
const datasets = Object.values(data.public)
const titles = ['English', 'Languages', 'Models', 'Runtime', 'Browser', 'Pipeline', 'Compare']
function Filter({ items, value, change, label }) {
  return (
    <label>
      {label}{' '}
      <select value={value} onChange={(e) => change(e.target.value)}>
        {items.map((k) => (
          <option key={k}>{k}</option>
        ))}
      </select>
    </label>
  )
}
function English() {
  const [name, pick] = useState('All')
  const rows = (fn) =>
    datasets.flatMap((d, i) =>
      name === 'All' || name === names[i]
        ? [
            [
              names[i],
              fn(d),
              d.total_errors + ' edits / ' + d.total_ref_words + ' words · 95% CI ' + d.ci95.join('–') + '%',
            ],
          ]
        : [],
    )
  return (
    <>
      <div className="row spread">
        <h3>Nano Q3 · MLX GPU</h3>
        <Filter label="Dataset" value={name} items={['All', ...names]} change={pick} />
      </div>
      <p>
        English read speech, meetings and earnings calls. Each split contains 100 clips. The latency clock stops
        at the engine output.
      </p>
      <div className="charts">
        <Bars title="Word error rate" unit="%" rows={rows((d) => d.wer_pct)} />
        <Bars
          title="Host latency"
          unit=" ms"
          series={['p50', 'p95']}
          rows={rows((d) => [d.median_latency_ms, d.p95_latency_ms])}
        />
        <Bars title="Speed vs real time" unit="×" higher rows={rows((d) => d.rtfx)} />
        <Bars
          title="Compute / audio duration"
          unit=" RTF"
          precision={4}
          rows={rows((d) => d.total_compute_s / d.total_audio_s)}
        />
      </div>
      <Method files={['results/public_bench.json', 'bench/public_bench.py', 'README.md']}>
        <p>
          M4 Air · 24 GB · Dec 13, 2026. Explicit English, verbatim, 1.5–25 s. Stride 3 for sorted ESB, 1 for
          FLEURS. Whisper normalization. Historical aggregate JSON lacks the per-clip records required by
          today’s stricter chart validator. Confidence intervals below come from the original file.
        </p>
        {rows((d) => d).map(([k, d, note]) => (
          <p key={k}>
            {k} · {note} · median audio {d.median_audio_s} s · {d.total_compute_s} s compute / {d.total_audio_s}{' '}
            s audio · {d.wall_s} s wall
          </p>
        ))}
      </Method>
      <h2>Quiet speech and technical writing</h2>
      <p>
        Preview candidate · matched 50 English FLEURS clips, default recognition. The same clips were then
        attenuated by 30 dB. No engine produced text on any of the 146 digital silence probes.
      </p>
      <div className="charts">
        <Bars
          title="Word error rate"
          unit="%"
          series={['Clean', '−30 dB']}
          rows={data.scores.map((r) => [
            r['Packaged engine'],
            [parseFloat(r['English WER']), parseFloat(r['Quiet WER'])],
          ])}
        />
        <Bars
          higher
          title="Exact matches"
          series={['Sentences / 35', 'Critical values / 26']}
          rows={data.scores.map((r) => [
            r['Packaged engine'],
            [parseInt(r['Exact sentences']), parseInt(r['Exact critical values'])],
          ])}
        />
      </div>
      <Method files={['docs/v0.2.1.md', 'bench/quality.py']}>
        <p>
          Apple M4, macOS 26.6.2, candidate 6fc2fb1. Speech set has 1,054 words. Literal tests use synthetic
          macOS voices. Digital silence is distinct from room noise. Concurrent host runs make latency
          comparisons invalid.
        </p>
      </Method>
    </>
  )
}
function Languages() {
  const [lang, choose] = useState('All'),
    [study, set] = useState('Q3 footprint')
  const include = (l) => lang === 'All' || lang === l
  const display = (l) => l + (['ko', 'zh', 'ja'].includes(l) ? ' CER' : ' WER')
  const q3 = data.q3.filter(([l]) => include(l))
  const q4 = data.offline.filter((x) => include(x.lang.split(' ')[0]))
  const step = data.langs.filter((x) => include(x.lang))
  const keys = Object.keys(step[0]).slice(2)
  return (
    <>
      <div className="row">
        <Filter
          items={['Q3 footprint', 'Matched models', 'Quantization', 'Reference parity']}
          label="Study"
          value={study}
          change={set}
        />
        <Filter label="Language" items={['All', ...data.q3.map((r) => r[0])]} value={lang} change={choose} />
      </div>
      <p>
        FLEURS · 50 clips per language. Chinese, Japanese and Korean use character errors. Other languages use
        word errors.
      </p>
      {study === 'Q3 footprint' ? (
        <>
          <Heat
            columns={['GGUF 282 MB', 'GGUF 228 MB', 'GGUF 220 MB¹', 'MLX 219 MB']}
            rows={q3.map(([l, m, , a, b]) => [
              l + ' ' + m,
              a,
              b,
              ...data.extra.find((r) => r[0] === l).slice(1),
            ])}
          />
          <p>
            All 700 transcripts matched when the timestamp weights were removed. The full and text-only GGUF
            versions averaged 6.4805% error versus 6.5709% on MLX. ¹The experimental 219.8 MB GGUF changed 41
            raw transcripts and averaged 6.4838%.
          </p>
          <Method files={['docs/q3-700.csv', 'web/public/q3-study.json', 'README.md']}>
            <p>
              M4 CPU and Apple GPU, Dec 15. Explicit language, verbatim, same recordings. Macro averages weight
              each language equally. The 95% paired interval for the MLX difference was −0.26 to +0.53 points.
            </p>
          </Method>
        </>
      ) : study === 'Matched models' ? (
        <>
          <Heat
            columns={['Cadence Q4', 'Parakeet V3', 'Whisper Turbo']}
            rows={q4.map((r) => [
              display(r.lang.split(' ')[0]),
              r.cadence,
              r['parakeet-v3'],
              r['whisper-turbo'],
            ])}
          />
          <Bars
            title="Synthetic dictation · WER"
            unit="%"
            series={['Cadence Q4', 'Parakeet V3', 'Whisper Turbo']}
            rows={data.noise.map((r) => [
              r.noise + ' · ' + r.n,
              [+r.cadence, +r['parakeet-v3'], +r['whisper-turbo']],
            ])}
          />
          <Method files={['results/step2_report.md']}>
            <p>
              Interleaved MLX ports on matched clips. Brackets give 95% intervals. On all 14 languages Cadence
              averaged 6.41% and Turbo 7.67%. On Parakeet’s nine, Cadence scored 6.67% versus 10.18%. Noise uses
              70 synthetic prompts and written references.
            </p>
          </Method>
        </>
      ) : (
        <>
          {study === 'Reference parity' ? (
            <>
              <Heat
                percent={false}
                columns={['BF16', 'Q4', 'Q8']}
                rows={data.parity
                  .filter((r) => include(r.lang))
                  .map((r) => [r.lang, ...['bf16', 'q4', 'q8'].map((k) => r['nano-' + k + ' exact'])])}
              />
              <Heat
                columns={['BF16 divergence', 'Q4 divergence', 'Q8 divergence']}
                rows={data.parity
                  .filter((r) => include(r.lang))
                  .map((r) => [
                    display(r.lang),
                    ...['bf16', 'q4', 'q8'].map((k) => r['nano-' + k + ' diverg.']),
                  ])}
              />
            </>
          ) : (
            <Heat columns={keys} rows={step.map((r) => [display(r.lang), ...keys.map((k) => r[k])])} />
          )}
          <Method files={['results/step1_report.md', 'docs/step1_analysis.md']}>
            <p>
              M4 Air, 24 GB, Dec 9. Historical MLX sweep. Parity compares normalized text against PyTorch
              output. The Japanese Qwen Q4 repetition loop exceeded 100% error.
            </p>
          </Method>
        </>
      )}
    </>
  )
}
function Models({ release }) {
  const [family, set] = useState('All'),
    [bits, quant] = useState('All'),
    [axis, select] = useState('disk MB')
  const families = ['All', 'nano', 'qwen3asr', 'phonon']
  const subset = data.runtime.filter(
    (r) => (family === 'All' || r.variant.startsWith(family)) && (bits === 'All' || r.variant.endsWith(bits)),
  )
  const metric = (k) => subset.map((r) => [r.variant, parseFloat(r[k]), r['n ~10s'] + ' clips in 7–13 s band'])
  const points = subset
    .filter((r) => data.langs.every((l) => l[r.variant] !== '-'))
    .map((r) => [+r[axis], avg(data.langs.map((l) => +l[r.variant])), r.variant])
  return (
    <>
      <h3>Current download sizes</h3>
      <div className="charts">
        <Bars
          title="Speech weights"
          unit=" MB"
          rows={[
            ['Apple¹', 0],
            ['MLX Q3', 219.46],
            ['GGUF Q3', 228.25],
            ['GGUF Q4', 335],
            ['Web Q3 pack · WebGPU', 230.31],
            ['Web Q4 pack · WASM', 306.04],
          ]}
        />
        <Bars
          title={release.tag_name + ' packages'}
          unit=" MB"
          rows={release.assets
            .filter((a) => /\.(zip|gz|exe|deb|dmg)$/.test(a.name))
            .map((a) => [a.name.replace(/cadence(-desktop)?[-_][\d.]+[-_]/i, ''), a.size / 1e6])}
        />
      </div>
      <Method
        files={[
          'README.md',
          'models.toml',
          'results/apple_host_report.md',
          'tools/gguf-q3/q3.toml',
          'web/public/runtime/assets.json',
          'web/public/runtime/q3/model.json',
        ]}
      >
        <p>
          ¹Apple uses system assets. An installed English asset measured 379 MB. The macOS app measured 51.1 MiB
          installed, about 273 MB combined with MLX Q3 before optional assets. Windows and Linux portable
          archives include Q3. Web packs include tokenizer and gates, with another ~16 MB runtime. See{' '}
          <a href="/downloads/">release assets</a>.
        </p>
      </Method>
      <h2>Quantization trade-offs</h2>
      <div className="row">
        <Filter label="Family" items={families} value={family} change={set} />
        <Filter label="Variant" items={['All', 'bf16', 'q4', 'q8', 'hub8']} value={bits} change={quant} />
        <Filter label="X axis" items={['disk MB', 'p50 s', 'model RSS MB']} value={axis} change={select} />
      </div>
      <p>
        Historical MLX sweep. Nano Q4 added 0.23 percentage points of mean error versus BF16. The plot includes
        only models tested in all 14 languages.
      </p>
      {points.length ? (
        <Plot
          title="Size, latency and memory vs error"
          xLabel={axis}
          yLabel="Mean error %"
          points={points}
          frontier
        />
      ) : (
        <p>No 14-language results for this selection.</p>
      )}
      <div className="charts">
        {[
          'disk MB',
          'download MB',
          'model RSS MB',
          'peak Metal MB',
          'load s',
          'RTFx',
          'p50 s',
          'p95 s',
          'p50 ~10s',
          'p95 ~10s',
        ].map((k) => (
          <Bars
            key={k}
            title={k.replace('~10s', '· 7–13s clips')}
            unit={k.includes('MB') ? ' MB' : k === 'RTFx' ? '×' : ' s'}
            precision={3}
            higher={k === 'RTFx'}
            rows={metric(k)}
          />
        ))}
      </div>
      <Method files={['results/step1_report.md', 'docs/step1_analysis.md']}>
        <p>
          Apple M4 Air, 24 GB. Warm generation after one call. RSS is incremental after one clip, Metal peak
          spans the whole run. Phonon covers fewer languages and shorter runs. Download sizes show only reported
          Hub downloads. Qwen Q4 had competing processes and a repetition loop. Pareto points are nondominated
          within the filtered data.
        </p>
      </Method>
    </>
  )
}
function Runtime() {
  const [key, change] = useState('host_ms')
  const clips = native.clips.slice(1),
    values = clips.map((c) => c[key])
  const durations = [...new Set(clips.map((c) => c.audio_s))].sort((a, b) => a - b)
  const per = durations.map((s) => [
    s,
    pct(clips.filter((c) => c.audio_s === s).map((c) => c[key])),
    '10 repeats',
  ])
  const resource = (i) => native.samples.map((r) => [r[0], r[i], r[1]])
  const phaseValues = (phase, i) => native.samples.filter((r) => r[1] === phase).map((r) => r[i])
  return (
    <>
      <div className="row spread">
        <h3>MLX Q3 · isolated host</h3>
        <Filter label="Timing" items={['host_ms', 'wall_ms']} value={key} change={change} />
      </div>
      <p>
        Host ready in {native.engine.ready_ms} ms. First clip {round(native.clips[0][key])} ms. The next 40
        calls mix four durations. Wall time includes socket transport.
      </p>
      <div className="charts">
        <Plot title="Duration vs median latency" points={per} xLabel="audio s" yLabel="latency ms ↓" line />
        <Plot
          title="Latency distribution"
          points={[...values].sort((a, b) => a - b).map((n, i) => [(i + 1) * 2.5, n, 'Warm calls'])}
          xLabel="% of calls at or below"
          yLabel="latency ms ↓"
          line
        />
        <Bars
          title="Warm percentiles"
          unit=" ms"
          rows={[0.5, 0.95, 0.99].map((p) => ['p' + p * 100, pct(values, p)])}
        />
        <Bars
          title="Host RSS"
          unit=" MB"
          series={['median', 'peak']}
          rows={['idle', 'active', 'after'].map((k) => [
            k,
            [pct(phaseValues(k, 3)), Math.max(...phaseValues(k, 3))],
          ])}
        />
        <Plot title="Resident memory" points={resource(3)} xLabel="elapsed s" yLabel="host MB" line />
        <Plot title="CPU usage" points={resource(2)} xLabel="elapsed s" yLabel="% of one core" line />
      </div>
      <p>
        Median CPU {pct(phaseValues('idle', 2))}% idle and {pct(phaseValues('active', 2))}% during inference.
        The installed desktop shell separately measured about 25 MB idle. The earlier 700-clip host run reported
        277 MB idle and 297 MB peak RSS.
      </p>
      <Method files={['/native.json', 'web/scripts/probe.py', 'docs/future-scope.md', 'README.md']}>
        <p>
          Apple M4 · 24 GB · macOS 26.6.2 · 16 Dec 2026. A synthetic English clip repeated one to four times,
          verbatim. Process CPU and RSS sampled about every 100 ms, with three seconds before and after.
          Interpolated p99 is sensitive to this small sample. No desktop shell, mic or wake listener in this
          run.
        </p>
      </Method>
      <h2>Earlier host tests</h2>
      <div className="charts">
        <Bars
          title="Q4 parity · 40 clips"
          series={['p50', 'p95']}
          unit=" ms"
          rows={[
            ['MLX GPU', [128.5, 194]],
            ['GGUF CPU', [351.5, 633.4]],
          ]}
        />
        <Bars
          title="Q4 · after 8 s idle"
          series={['p50', 'p90']}
          unit=" ms"
          rows={[
            ['Rust', [234, 336]],
            ['Python', [199, 291]],
          ]}
        />
      </div>
      <Method files={['results/step2_report.md', 'docs/archive/plan.md', 'README.md']}>
        <p>
          Q4 English, German, Spanish and Japanese, ten each. MLX scored 5.42% error at 348–355 MB RSS, GGUF
          5.34% at 391–403 MB. Separately Q3 GGUF on M4 CPU had a 721 ms median over 50 English clips. Idle-gap
          run used 12 English clips. In a separate 700-clip comparison Rust versus Python p50/p95 was 125/224 vs
          126/222 ms with 358 vs 481 MB after warmup.
        </p>
      </Method>
    </>
  )
}
function Browser() {
  const [device, set] = useState('Both')
  const list = browser.runs.filter((r) => device === 'Both' || device === r.backend)
  const inference = (c) => c.encoder + c.decoder
  const rows = (fn) => list.map((r) => [r.backend, fn(r.clips.slice(1), r)])
  const keys = ['processing', 'features', 'encoder', 'decoder', 'post']
  return (
    <>
      <div className="row spread">
        <h3>Nano Q3 WebGPU and Q4 WASM · browser only</h3>
        <Filter label="Backend" items={['Both', 'wasm', 'webgpu']} value={device} change={set} />
      </div>
      <p>
        Headless Chromium 160 on Apple M4. One 4.46 s synthetic recording, repeated 11 times per backend. Use
        the <a href="/lab/">Lab</a> for your own device.
      </p>
      <div className="charts">
        <Bars
          title="Encoder + decoder"
          unit=" ms"
          rows={rows((warm, r) => [
            inference(r.clips[0]),
            pct(warm.map(inference)),
            pct(warm.map(inference), 0.95),
          ])}
          series={['First', 'Warm p50', 'Warm p95']}
        />
        <Bars title="Initialization" unit=" ms" rows={rows((_, r) => r.initMs)} />
        <Bars
          title="Warm speed"
          unit="×"
          higher
          rows={rows((w) => (w[0].audio * 1000) / avg(w.map(inference)))}
        />
        <Bars
          title="Warm wall time"
          unit=" ms"
          series={['p50', 'p95']}
          rows={rows((w) =>
            [0.5, 0.95].map((p) =>
              pct(
                w.map((c) => c.wall),
                p,
              ),
            ),
          )}
        />
      </div>
      <div className="panel block">
        <h3>Where the time goes</h3>
        {list.map((r) => {
          const timings = keys.map((k) => avg(r.clips.slice(1).map((c) => c[k])))
          const total = timings.reduce((a, b) => a + b)
          return (
            <div key={r.backend}>
              <p>
                {r.backend} · {round(total)} ms mean stage total · {round(avg(r.clips.map((c) => c.wer)))}% WER
                on this one sentence
              </p>
              <div className="stack">
                {timings.map((t, i) => (
                  <i
                    key={i}
                    style={{ width: (100 * t) / total + '%', opacity: 1 - i * 0.15 }}
                    title={keys[i] + ' ' + round(t, 2) + ' ms'}
                  />
                ))}
              </div>
              <div className="row small">
                {keys.map((k, i) => (
                  <span key={k}>
                    {k} · {round(timings[i], 2)} ms
                  </span>
                ))}
              </div>
            </div>
          )
        })}
      </div>
      <Method files={['/browser.json', '/note.wav', 'web/scripts/browser-probe.mjs']}>
        <p>
          16 Dec 2026 · macOS 26.6.2 · 24 GB. Fixed 16 kHz PCM, English, verbatim, no corrections. Model
          initialization excludes transfers. Wall time starts at the worker request with decoded audio. Ten warm
          trials after the first. WASM is single-threaded. Voice detection
          runs on the CPU for both. The two backends use different weights. This test cannot estimate general
          accuracy.
        </p>
        <p>
          Separately, WebGPU Q3 scored 6.58% mean error on 700 FLEURS clips in 14 languages, against 6.57% for the
          native MLX Q3 host. 658 transcripts were identical.
        </p>
        <p>
          WebGPU memory above the idle page, five runs with a cached model: 406–427 MB three seconds after use and
          up to 562 MB while transcribing a 30 s clip. Loading peaked at 449–456 MB in four runs and 1,005 MB in
          one. A first download peaked at 629–698 MB.
        </p>
      </Method>
    </>
  )
}
function Pipeline() {
  return (
    <>
      <h3>Apple SpeechAnalyzer · separate host and Swift tests</h3>
      <p>
        Host start to ready took 513 ms. In the earlier Swift app test, playback through BlackHole included
        recording and omitted hotkey, indicator and paste.
      </p>
      <div className="charts">
        <Bars
          title="Host latency"
          unit=" ms"
          rows={[
            ['p50', 110],
            ['p90', 222],
            ['max', 273],
          ]}
        />
        <Bars
          title="Swift stop to text"
          unit=" ms"
          series={['Total', 'Quiet tail']}
          rows={[
            ['p50', [155, 13]],
            ['p90', [207, 74]],
            ['max', [266, 96]],
          ]}
        />
        <Bars
          title="Apple host footprint"
          unit=" MB"
          rows={[
            ['Before', 3.6],
            ['Peak', 10],
            ['After', 10],
          ]}
        />
        <Bars
          title="Speech service footprint"
          unit=" MB"
          rows={[
            ['Peak', 26],
            ['After 3 s', 6],
          ]}
        />
      </div>
      <Method files={['results/apple_host_report.md', 'results/swift_app_report.md']}>
        <p>
          Dec 10, en-US. 20 FLEURS clips gave 9.4% WER offline and 10.4% live. 35 synthetic prompts gave 22.5%
          host and 23.2% live. Speech service RSS peaked at 95 MB in a separate run. Dirty memory and RSS
          measure different things.
        </p>
      </Method>
      <h2>Wake and endpoint tests</h2>
      <div className="charts">
        <Bars
          title="Synthetic speech · misses"
          unit="%"
          rows={[
            ['Clean wake', 15],
            ['All wake', 16.7],
            ['False cuts¹', 88.6],
          ]}
        />
        <Bars
          title="Time after speech"
          unit=" ms"
          rows={[
            ['End p50', 338],
            ['End p95', 566],
          ]}
        />
      </div>
      <p>
        ¹Endpoints were detected on 80/80 synthetic clips. Artificial pauses of 400 or 800 ms caused early cuts
        in 62/70 cases. Wake listening produced two false accepts in 1.15 h of FLEURS and three on 120
        confusable phrases.
      </p>
      <Method files={['results/step2_report.md', 'desktop/examples/endpoint_bench.rs']}>
        <p>
          Wake threshold 0.85 with two consecutive detections. Historical Q4 command test identified 6/10
          commands with zero false positives on 70 ordinary clips. Current command execution is more restricted.
        </p>
      </Method>
      <h3>Stand-in only · Python harness</h3>
      <p>
        40 clips with Q4 and Accessibility insertion measured 571 / 761 ms p50 / p95 from speech end and 453 ms
        median from release. Inserted WER was 17.16%. Median / peak footprint was 843 / 1,264 MB.{' '}
        <a href={source('results/step2_report.md')}>These are harness results.</a>
      </p>
      <p>
        Current desktop end-to-end delivery, GPU utilization, energy, battery impact and the resource change
        from enabling wake detection remain unmeasured. See{' '}
        <a href={source('CONTRIBUTING.md')}>reproduction instructions</a>.
      </p>
    </>
  )
}
export default function Benchmarks({ release }) {
  const [tab, set] = useState('English')
  const Panel = [English, Languages, Models, Runtime, Browser, Pipeline, Compare][titles.indexOf(tab)]
  return (
    <div className="wrap benchmark">
      <Intro label="benchmarks" title="Benchmarks">
        Explore speech accuracy, latency and memory. Each study keeps its own hardware, samples and measurement
        method.
      </Intro>
      <Tabs items={titles} value={tab} onChange={set} />
      <Panel release={release} />
    </div>
  )
}
