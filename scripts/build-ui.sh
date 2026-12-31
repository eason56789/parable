#!/usr/bin/env bash
# Build the Rust/WASM frontend (crates/ui) into web/pkg/app.js + web/pkg/app_bg.wasm.
# Requires: rustup target add wasm32-unknown-unknown; cargo install wasm-bindgen-cli --version 0.2.130
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
TARGET="${CARGO_TARGET_DIR:-target-ui}"
JOBS="${JOBS:-1}"
cargo build -p parable-ui --target wasm32-unknown-unknown --release -j"$JOBS" --target-dir "$TARGET"
mkdir -p web/pkg
wasm-bindgen --target web --no-typescript --out-dir web/pkg --out-name app \
  "$TARGET/wasm32-unknown-unknown/release/parable_ui.wasm"
ls -la web/pkg
