---
name: voice
description: Capture a spoken prompt directly from Cadence or pull the most recent dictated transcript into Claude Code without pasting into another window.
---

# Cadence Voice Prompt

Use the `cadence` MCP server to capture voice input or retrieve the latest local dictation from the running Cadence desktop app.

## Workflow

1. **Ensure Cadence is running** (optional check): call `cadence_status` if you need to verify the active engine, language, or readiness before capturing.
2. **Capture a new spoken prompt**: call `cadence_dictate` with:
   - `no_paste: true` (default) so Cadence returns the transcribed text directly to Claude Code instead of simulating `Cmd+V` / `Ctrl+V` into the focused GUI window.
   - Optional `language` (e.g. `"en"`, `"de"`, `"ja"`) or `timeout_s` if the user specifies one.
3. **Or grab the last dictation**: if the user just dictated something via their global hotkey or `"hey cadence"` wake word, call `cadence_get_last` to fetch the most recent utterance.
4. **Act on the transcript**: treat the returned `text` as the user's prompt or instruction. If Cadence reports an error because the desktop app is not running, instruct the user to launch `Cadence` (`cadence-desktop`) and retry.

## Helpful Follow-Ups

- If project filenames or symbols were misheard, run `cadence_sync_workspace_vocab` for the current repository root or add a permanent correction with `cadence_add_dictionary_term`.
- To inspect or add reusable voice snippets, use `cadence_list_snippets` and `cadence_add_snippet`.
