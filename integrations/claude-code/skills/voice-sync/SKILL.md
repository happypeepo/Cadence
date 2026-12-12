---
name: voice-sync
description: Index the current workspace's filenames, crate/package names, and code identifiers into Cadence's local vocabulary overlay so dictation spells repo symbols accurately.
---

# Sync Workspace Vocabulary to Cadence

Run local, zero-cloud vocabulary indexing so Cadence recognizes files, crates, and identifiers in the active repository when you dictate prompts.

## Workflow

1. Determine the absolute path of the current project / git repository root.
2. Call `cadence_sync_workspace_vocab` passing that workspace root path.
3. Cadence scans tracked workspace files locally (`git ls-files`, or a bounded directory walk skipping `.git`, `target`, and `node_modules`), extracts unique filenames, stems, and crate names, and generates spoken-to-written rules (for example `"insert dot rs"` -> `insert.rs`, `"snake case"` -> `snake_case`, `"camel case"` -> `CamelCase`).
4. Report how many rules were synced and note that the workspace overlay stays purely local and in-memory/per-workspace without overriding explicit user entries in `dictionary.toml`.
