# Cadence desktop

Menu-bar app (Tauri 2, Svelte 5). Status and scope: `docs/plan.md`, step 3, item 1b.

```
cargo build --release -p cadence-nano   # the engine host the app starts for nano-q4
cd desktop && npm install
npm run tauri dev
```

Dev builds read `models.toml`, `models/` and the engine host binary from the repo root.
Set `CADENCE_NANO_HOST` to use a different engine host binary.
