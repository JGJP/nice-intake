#!/bin/sh
# Builds the playground's WebAssembly engine. Needs: rustup target add wasm32-unknown-unknown
set -eu
cd "$(dirname "$0")/.."
cargo build --release --target wasm32-unknown-unknown --manifest-path playground/engine/Cargo.toml
cp playground/engine/target/wasm32-unknown-unknown/release/nice_engine.wasm playground/nice_engine.wasm
