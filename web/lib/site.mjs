export const pages = {
  '/': [
    'Cadence — Offline voice dictation for Mac, Windows and Linux',
    'Turn speech into text on your device with a shortcut or “hey cadence”. Download Cadence or try local dictation in your browser. Free for noncommercial use.',
  ],
  '/playground': [
    'Local speech to text in your browser | Cadence',
    'Dictate with your microphone or transcribe an audio file on this device. Run Cohere Transcribe Nano locally using WebGPU or WebAssembly.',
  ],
  '/benchmarks': [
    'Speech recognition benchmarks for Cadence | WER, speed and RAM',
    'Explore Cadence word and character error rates, latency, model sizes and memory across native and browser speech engines, with source data and methods.',
  ],
  '/compare': [
    'Cadence vs Wispr Flow, Superwhisper, Handy and BetterWispr',
    'Compare offline dictation, pricing, model size, privacy and platform support. See when Cadence fits and which speech tests used the same audio.',
  ],
  '/lab': [
    'Benchmark local speech recognition on your device | Cadence Lab',
    'Test dictation speed, timing and accuracy on a fixed recording. Add noise, compare typing and speaking, or try offline transcription.',
  ],
  '/docs': [
    'Cadence documentation | Setup, voice commands, CLI and MCP',
    'Set up Cadence on Mac, Windows or Linux. Configure speech engines, custom vocabulary, wake listening, keyboard shortcuts, privacy and local integrations.',
  ],
  '/downloads': [
    'Download Cadence for macOS, Windows and Linux',
    'Get Cadence for Apple Silicon or x64 Windows and Linux. Check release sizes, installation steps, preview limitations, checksums and previous versions.',
  ],
}
export const faq = [
  [
    'What is Cadence?',
    'Cadence is a voice dictation app for Apple Silicon Macs, Windows x64 and Linux x64. Hold Option + Space on Mac, Alt + Space on Windows, or Ctrl + Alt + Space on Linux, speak and release. Cadence verifies editable fields on Mac and Linux Wayland (libei), blocks password fields everywhere, and offers Copy whenever a target changes.',
  ],
  [
    'Does Cadence work offline?',
    'Yes. After setup, speech recognition runs on your device. Model installation, repair and wake setup can require a connection. The browser playground works offline after the model and site files are cached.',
  ],
  [
    'Is Cadence free?',
    'Cadence is free for noncommercial use, with no subscription or weekly word limit. Its source is available under PolyForm Noncommercial 1.0.0. Commercial use requires separate permission.',
  ],
  [
    'Which languages can I dictate in?',
    'Cohere Transcribe Nano supports Arabic, Chinese, Dutch, English, French, German, Greek, Italian, Japanese, Korean, Polish, Portuguese, Spanish and Vietnamese. On macOS 26, Apple Speech covers 54 locales via SpeechTranscriber and DictationTranscriber fallback. Opt-in Whisper and Parakeet GGUF models are also in the catalog.',
  ],
  [
    'How big is the speech model?',
    'On Mac, Nano Q3 uses a 219 MB model. The Windows and Linux Q3 portable builds include 228 MB of speech weights. Apple Speech on macOS 26 uses system assets. The browser downloads a separate 230 MB Q3 pack for WebGPU or a 306 MB Q4 pack for WASM CPU, plus about 16 MB of runtime files.',
  ],
  [
    'Does Cadence upload my voice?',
    'Cadence processes microphone and file audio locally. The playground requests assets and release information over the network. Connected desktop clients can send transcripts they receive to their own providers.',
  ],
]
