# Cadence

Cadence is a menu-bar dictation app. Hold **Alt+Space** (Option+Space on a Mac), speak and release. Recognition runs on your computer once the speech assets are installed.

**[Download Cadence v0.2.1](https://github.com/happypeepo/Cadence/releases/tag/v0.2.1)** · Public preview for Apple Silicon, Windows x64 and Linux x64. The Mac build is ad hoc signed and has no Apple notarization. Windows and Linux builds are unsigned. See the [earlier Mac test report](docs/v0.2.1.md) and [build instructions](CONTRIBUTING.md) for details and remaining checks.

**Upgrading from v0.1?** The installed app removes its retired `models/nano-q4` cache at startup. Move any custom files out of that folder before upgrading. The separate GGUF model is unaffected. Check your microphone, storage and integration settings after upgrading.

## First dictation

1. Open Cadence from the menu bar. Choose a microphone, engine and language. An unavailable pinned microphone needs your attention. Select the system default if you want to follow device changes.
2. Use **Download or repair model** if Nano files are missing or damaged. Apple Speech uses your system language unless you choose another. Some languages need an Apple asset download. Nano can detect the language automatically.
3. Choose **Try dictation**, allow microphone access, say a sentence and choose **Stop**. Practice stays in Cadence and skips history. **Cancel** discards the recording. Global Escape depends on the system keyboard hook.
4. Try the shortcut in a blank note. Hold ends on release. Toggle uses one press to begin and another to finish. If a shortcut conflicts, change it in Settings.
5. Check the destination. On macOS, Accessibility allows Cadence to send text directly to the original editable field when the app, window, field and selection still match. **Dispatched** means the write request succeeded. Always check the field before repeating an uncertain edit. Use **Copy** in Cadence on unsupported or changed targets, Windows and Linux.

## Engines and setup

| Platform | Speech options | Current delivery |
| --- | --- | --- |
| Apple Silicon, macOS 26 or later | Apple Speech, Nano Q3 MLX, Nano Q4 GGUF | Verified field dispatch where available, otherwise Copy |
| Earlier Apple Silicon Macs | Nano Q3 MLX and Nano Q4 GGUF, subject to OS and runtime compatibility | Same policy, pending device tests |
| Windows x64 and Linux x64 | Nano Q4 GGUF | Copy |

Nano downloads are approximately 219 MB for Q3 and 335 MB for GGUF. The desktop checks the files against [pinned SHA-256 digests](models.toml). A first build, model setup, repair, speech asset installation or voice activation setup can require network access. Wake mode keeps a microphone open. Calibration saves a separate local voice profile.

## Privacy and recovery

- New profiles start with history, WAV saving, wake listening, voice commands, clipboard variables and external controls off. Upgrading from v0.2.0 pauses ambiguous default permissions. Review the notice and your retention settings. Explicit longer audio retention choices can carry over.
- Unsaved text is available on Home until dismissed, replaced, cleared or the app quits. Saved history and audio are local files. Saving audio requires text history. Turning saving off stops future saves. Use History to delete existing audio or all entries. Clear your voice profile separately.
- A complete saved recording can produce a retry preview. Accept a revision or keep the original. Restoring the original remains available after accepting a revision. Partial and unverified older clips support playback only. Audio storage is capped at five minutes per dictation.
- Local commands can switch language or disable wake listening. Destructive editing and sending commands are disabled. The app never needs to replace the clipboard for automatic delivery. Matched local snippets can use eligible clipboard text only when enabled.
- [CLI, signals and optional MCP](integrations/README.md) share same-account permissions. The local endpoint remains available to bring the running window forward. Grant microphone, insertion, history and vocabulary access separately. Connected clients can forward results elsewhere.

## Evidence and license

The [measurement guide](CONTRIBUTING.md#measurements) separates host recognition, synthetic prompts, field observations and stand-ins. Older Q4 reference runs, phone experiments, synthetic speech, proxy-app results and archived charts describe their original setups. They do not establish a current competitor ranking or time to insert text in another app.

Cadence uses the [PolyForm Noncommercial 1.0.0 license](LICENSE). Model and runtime terms apply separately. See [models.toml](models.toml), [contributing](CONTRIBUTING.md) and [security reporting](SECURITY.md).
