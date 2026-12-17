# Changelog

All notable changes to Cadence are documented in this file.

## Unreleased (post-`v0.2.2`)

### Added
- **Cadence Draw (100% local, opt-in):**
  - Press `Control+Option+D` (customizable in *Home → Screen & Notes*) before or during dictation to draw directly on screen over any app (`Amber`, `Coral`, `Mint`, `Sky`, `⌘Z` undo, `Esc` done).
  - Automatically pads and clamps crop bounds (`compute_crop_rect`), merges rapid nearby strokes into one composite (`600 ms` / `40 pt` window), excludes the overlay window during capture so strokes never double-capture, composites anti-aliased capsules with a dark contrast halo (`0.11–0.80 ms` on Apple M4), and encodes `0600` PNGs in pure Rust with zero new dependencies.
  - Native macOS draggable thumbnail dock (`NSDraggingSource` + `public.png` & `public.file-url` pasteboard), inline Home/History galleries, and full-screen Lightbox zoom.
- **Local Notetaker with Auto-Screenshots (100% local, opt-in):**
  - New **Notes** tab for continuous local meeting/lecture recording reusing Cadence's existing `capture`, `Segmenter`, and `EngineManager`.
  - Zero-ML deterministic visual change detector (`visual_diff.rs`): evaluates `64×36` luma probes at `0.5 Hz` via `8×6` tile MAD + 64-bit `dHash`, scroll/animation stability gating (`500 ms` settle), and 5-frame perceptual deduplication (`100%` TPR, `0%` FPR on 30-scenario benchmark, `0.074%` CPU at 0.5 Hz).
  - Inline transcript-aligned screenshots (`align_timeline`), **My thoughts** editor, **Screenshots** gallery, click-to-zoom Lightbox (`Prev`/`Next`/`Copy`/`Esc`), atomic `.md` + sibling `_assets/` export, and optional macOS 26 local summaries (`cadence-apple-host --rewrite`).
  - CLI `--notes [N] [--json]`, IPC routes (`notes_list`, `note_get`, `last_draw`), and MCP tools (`cadence_list_notes`, `cadence_get_note`) gated behind `allow_notes_read = false` by default.
  - Release benchmark harness (`desktop/examples/feature_bench.rs`).

### Privacy & Performance
- Added `NSScreenCaptureUsageDescription` to `desktop/Info.plist`; never prompts macOS Screen Recording automatically (`CGPreflightScreenCaptureAccess()` preflight only).
- `draw_enabled`, `notetaker_enabled`, and `allow_notes_read` default to `false`.
- Zero idle overhead: no background capture timers or overlays run when inactive; all 16 UI screens verify `0.0` idle redraw damage in `every_tab_draws_then_rests`.
- Binary delta: `+379.7 KiB` (`25,402,064 B` -> `25,790,880 B`) with `0 B` of additional ML models and zero new crates in `Cargo.lock`.

## [0.2.2] - 2026-12-17
- Redesigned Threshold desktop UI with live words on Home, settings on Home, and macOS notch stop button.
- Added 228 MB text-only portable Nano Q3 GGUF builds for Windows and Linux x64 (`6.48%` 14-language FLEURS average).
- Added opt-in English writing styles, filler/false-start cleanup, macOS selection rewrites, quiet-speech gain boost, Bluetooth audio-glitch recovery, and local WAV / stdin CLI transcription (`--transcribe`).
