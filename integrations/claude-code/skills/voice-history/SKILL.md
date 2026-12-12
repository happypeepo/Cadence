---
name: voice-history
description: Search and retrieve recent spoken transcripts from Cadence's local dictation history store.
---

# Search Cadence Dictation History

Query recent local transcripts stored by Cadence (`history.jsonl`) without sending any data off the machine.

## Workflow

1. Call `cadence_search_history` with:
   - `query`: keyword or phrase from the user's request (omit or pass empty string to list the newest entries).
   - `limit`: sensible cap (e.g., `10` or `20`).
2. Alternatively, read the `cadence://history/recent` MCP resource for a quick snapshot of recent utterances.
3. Present matching transcripts clearly with timestamps/metadata, or feed the selected note directly into the user's current coding or writing task.
