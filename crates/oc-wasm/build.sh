#!/usr/bin/env bash
# Build oc-wasm for the browser and generate JS bindings.
set -euo pipefail

cd "$(dirname "$0")/../.."

echo "==> Building WASM (release)..."
cargo build --target wasm32-unknown-unknown -p oc-wasm --release

echo "==> Generating wasm-bindgen bindings..."
mkdir -p crates/oc-wasm/pkg
wasm-bindgen --target web \
  --out-dir crates/oc-wasm/pkg \
  --out-name oc_wasm \
  target/wasm32-unknown-unknown/release/oc_wasm.wasm

echo "==> Done. Serve with:"
echo "    cd crates/oc-wasm && python3 -m http.server 8080"
echo "    open http://localhost:8080/web/index.html"
