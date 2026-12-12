---
name: cadence-voice
description: Capture spoken prompts, retrieve recent local dictations, search voice history, and sync workspace vocabulary with Cadence via MCP.
---

# Cadence Voice Integration for Antigravity

Use the `cadence` MCP server (`cadence-desktop --mcp`) whenever the user wants to dictate a prompt, pull their latest spoken note, search dictation history, or adapt Cadence's vocabulary to the current codebase.

## Available Tools & Resources

- **Capture or fetch dictation:**
  - `cadence_dictate`: Start a dictation turn and return the transcript directly (`no_paste: true` by default so text is returned to the agent without pasting over the editor).
  - `cadence_get_last`: Fetch the most recent dictated utterance.
  - `cadence_control`: Control capture state (`toggle`, `start`, `stop`, `cancel`, `focus`) or adjust engine/language.
- **Workspace & dictionary customization:**
  - `cadence_sync_workspace_vocab`: Locally index filenames, stems, and crate/symbol names in the active repository root (zero cloud calls).
  - `cadence_add_dictionary_term`: Persist a permanent spoken-to-written replacement rule in `dictionary.toml`.
  - `cadence_list_snippets` / `cadence_add_snippet`: Inspect or add voice-triggered text expansion snippets.
- **Status & history:**
  - `cadence_status` / resource `cadence://status`: Check if Cadence desktop is running and inspect active engine/language.
  - `cadence_search_history` / resource `cadence://history/recent`: Search recent spoken transcripts locally.
  - Resource `cadence://dictionary`: Read active replacement rules and snippets.

## Recommended Flow

1. If the user says "sync my repo vocabulary" or Cadence mishears project filenames, call `cadence_sync_workspace_vocab` with the workspace root.
2. If the user asks to dictate in-chat, call `cadence_dictate` with `no_paste: true`.
3. If the Cadence desktop app is not running, tools return `isError: true` with guidance—ask the user to start Cadence (`cadence-desktop`) first.
