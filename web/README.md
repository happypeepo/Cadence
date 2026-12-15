# Cadence web

Next.js pages with a static export. Node 22.19 or newer is recommended. Run these commands inside `web/`.

```sh
npm ci
npm run dev
```

## Vercel and production builds

Set the Vercel project root to `web`. The checked-in Vercel configuration runs the Next.js build and serves the final `out/` directory as static files. This retains the post-build service worker, robots file, sitemap and absolute links in llms.txt. No functions, inference keys or server storage are required.

Set `NEXT_PUBLIC_SITE_URL` to the public HTTPS origin for a custom domain. Otherwise Vercel builds use the production deployment domain, then the deployment URL. Local production tests default to http://localhost:4821. Check canonical URLs after attaching or changing a domain. Serve from the origin root.

```sh
npm run build
python3 -m http.server 4821 --bind 127.0.0.1 --directory out
```

The service worker only registers in production. The static shell is cached separately from the opt-in model and runtime. Browser quotas, eviction, private mode and stale service workers can affect offline use. Open the playground online and load the engine once after updates. Deleting downloads removes browser model and runtime caches. A full site-data clear removes local text, settings and the shell as well.

## Browser pipeline

- `lib/useEngine.js` manages the page-scoped controls, microphone lifetime, file decoding, local history and worker messages. Capture uses an AudioWorklet. Hiding the tab closes its microphone.
- `public/runtime/worker.js` serializes audio, Silero VAD and Smart Turn inference, bounded segments, Nano inference and text processing. The browser listens for “hey cadence” in locally decoded English turns. This requires a pause, uses more compute than a small wake classifier and has no desktop speaker enrollment.
- `core/` is an isolated Rust WASM build importing desktop audio, segment, dictionary, command and endpoint code plus Nano’s filter bank. ONNX Runtime Web uses a Q4 encoder and greedy decoder from [Earshot](https://github.com/rjwittams/earshot). MLX, platform speech APIs, clipboard expansion, desktop insertion and system shortcuts are outside the browser sandbox.
- `public/runtime/assets.json` pins byte lengths, HTTPS URLs and SHA-256 hashes. The 306 MB model pack is downloaded on request and checked on every load. Completed files survive interruption if Cache Storage is available. A partial file restarts. The runtime is served from this site. See [notices](public/notices.txt).
- The three synthetic WAVs are fixed Kokoro reference passages. The landing player follows playback time and uses PCM-derived levels. It performs no inference. Network access covers site files, public GitHub metadata and requested model downloads. The API fallback is a bundled public release snapshot.

## Validation

```sh
npm test
npx playwright install chromium firefox webkit
npm run build
npm run e2e
```

For a full model test, keep the production server running on port 4821. The following two commands each download the pack unless they share a disposable profile via `PROBE_PROFILE`. Use a WebGPU-capable machine. The first uses Chromium’s simulated microphone with a prerecorded file, tests local corrections and reloads offline for WASM. The second overwrites the browser benchmark JSON with 11 runs per backend. Record the hardware and browser details alongside any published comparison.

```sh
node tests/inference.mjs
node scripts/browser-probe.mjs
```

Run `.venv/bin/python -m web.scripts.probe` from the repository root for the native host timeline. It requires a provisioned Apple Silicon release host, verified Nano Q3 weights, psutil and soundfile. It samples process CPU and RSS at roughly 100 ms intervals over three seconds idle, 41 synthetic calls and three seconds after. CPU percent is per core. Do not compare host timings with whole-app latency.

## Updating inputs

Run `python3 scripts/snapshot.py` from this directory after changing the desktop wordmark, recordings or benchmark sources. It uses the public GitHub release API for the fallback. The supplementary Q3 scores in `public/q3-study.json` are aggregates from the local Dec 15 study. No user audio or transcript data belongs in this repository.

The generated bindings are committed for deployment. Refresh them from the checkout after shared Rust changes, using Rust 1.95, the wasm32-unknown-unknown target and wasm-bindgen-cli 0.2.130.

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
npm run core
npm test
```

Run the [native checks](../CONTRIBUTING.md) after changes to shared code.
