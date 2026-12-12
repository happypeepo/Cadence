---
name: cadence-voice
description: Dictate prompts, pull recent transcripts, search local voice history, and sync workspace symbols with Cadence via MCP in Codex CLI.
---

# Cadence Voice for Codex CLI

Use the `cadence` MCP server configured in `~/.codex/config.toml` (`[mcp_servers.cadence]`) to interact with the local Cadence desktop app.

## Tools

- `cadence_dictate`: Start local dictation and return the spoken prompt (`no_paste: true` by default so text stays in Codex CLI).
- `cadence_get_last`: Fetch the last spoken transcript without triggering a new recording.
- `cadence_search_history`: Search recent local transcripts (`query`, `limit`).
- `cadence_sync_workspace_vocab`: Locally index filenames, stems, and symbols in the current repo into Cadence's workspace overlay.
- `cadence_add_dictionary_term` / `cadence_add_snippet` / `cadence_list_snippets`: Manage persistent dictionary replacements and voice snippets.
- `cadence_status` / `cadence_control`: Inspect Cadence status or control recording (`toggle`, `start`, `stop`, `cancel`).

## Notes

- Cadence runs 100% locally. Ensure the Cadence desktop app is running before calling MCP tools; if it is stopped, tools return `isError: true` explaining how to launch it.
