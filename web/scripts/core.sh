#!/bin/bash
set -eu
cd "$(dirname "$0")/../core"
cargo build --locked --target wasm32-unknown-unknown --release
wasm-bindgen --target web --no-typescript --out-name cadence --out-dir ../public/runtime target/wasm32-unknown-unknown/release/cadence_web.wasm
