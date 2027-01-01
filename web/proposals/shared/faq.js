import { facts } from './facts'

const english = facts.languages.find((l) => l.code === 'en'), best = facts.languages[0], worst = facts.languages.at(-1)
const names = facts.languages.map((l) => l.name).sort()
// Shown on the home page and repeated word for word in its structured data and llms.txt.
export const faq = [
  ['What is Cadence?', 'Cadence is a voice dictation app for Mac, Windows and Linux. Hold a shortcut, speak and let go, and your words become text. The speech recognition runs on your own computer, not in the cloud.'],
  ['Does Cadence work offline?', 'Yes. You need the internet once, to download the app and its speech files. After that, dictation works with the Wi-Fi off.'],
  ['Does Cadence send my voice anywhere?', 'No. Your voice becomes text on your own computer and isn’t uploaded. Recordings are only kept if you turn on history, and they stay on your computer. This website counts page visits without cookies, and never receives your voice or your text.'],
  ['Is Cadence free?', 'Yes, for personal and other noncommercial use, with no subscription, account or word limit. The source code is public under the PolyForm Noncommercial 1.0.0 license. Commercial use needs separate permission.'],
  ['How fast and accurate is Cadence?', `On an M4 MacBook Air, Cadence’s speech engine typically turns ${facts.speed.audio.toFixed(1)} seconds of English into text in ${(facts.speed.ms / 1000).toFixed(2)} seconds. In a test of 50 recordings per language, ${english.wrong.toFixed(1)} in every 100 English words came out wrong. Results ranged from ${best.wrong.toFixed(1)} in ${best.name} to ${worst.wrong.toFixed(1)} in ${worst.name}.`],
  ['How does Cadence compare with Wispr Flow and Superwhisper?', 'Cadence always works on your computer and is free for noncommercial use. It includes opt-in screen annotation while speaking (Draw), a local Notetaker with automatic slide screenshots and speaker diarization, and opt-in local or BYOK LLM Modes (plus Apple Intelligence on Mac). Wispr Flow works in the cloud, and its Pro plan is $15 a month. Superwhisper can work on your computer or in the cloud, and its Pro plan is $8.49 a month. Both have phone apps, which Cadence doesn’t. Cadence updated for v0.4.0; other products checked on 18 December 2026.'],
  ['Which computers does Cadence run on?', 'Macs with Apple silicon on macOS 13 or later, and 64-bit Windows and Linux PCs. The Mac version is the most thoroughly tested. On a Mac and Linux Wayland (via libei), Cadence can put words straight into a verified text box while blocking password fields everywhere; otherwise copy them across.'],
  ['Which languages does Cadence understand?', `${names.slice(0, -1).join(', ')} and ${names.at(-1)}. On a Mac running macOS 26, you can also choose Apple’s speech, which covers 54 locales, and opt-in Whisper and Parakeet GGUF models are available in the catalog.`],
  ['Can I try Cadence without installing it?', `Yes. The playground on this site runs the speech model inside your browser. It downloads about ${Math.round(facts.web.gpu)} to ${Math.round(facts.web.cpu)} MB once, depending on your browser, and your voice stays on your device.`],
]
