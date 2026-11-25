#!/usr/bin/env bash
# Build the browser engine: Rust -> .wasm -> JavaScript glue in web/src/wasm/pkg.
#
# Why two steps? `cargo` only produces a raw .wasm file. The `wasm-bindgen`
# command-line tool then reads it and writes the JavaScript wrapper that lets
# the page call our Rust functions.
#
# Gotcha: the CLI version must EXACTLY match the `wasm-bindgen` crate version in
# Cargo.lock, or you get a confusing "schema version mismatch" error. This
# script checks that for you.
set -euo pipefail

cd "$(dirname "$0")/.."

# In Cargo.lock the line after `name = "wasm-bindgen"` is `version = "0.2.x"`.
WANT=$(awk '/^name = "wasm-bindgen"$/ {getline; split($0, parts, "\""); print parts[2]; exit}' Cargo.lock)
if [ -z "${WANT}" ]; then
  echo "Run 'cargo fetch' first so Cargo.lock lists wasm-bindgen." >&2
  exit 1
fi

if ! command -v wasm-bindgen >/dev/null 2>&1; then
  echo "wasm-bindgen CLI not found. Install the matching version with either:" >&2
  echo "  cargo install wasm-bindgen-cli --version ${WANT}" >&2
  echo "  (or download wasm-bindgen-${WANT}-<your-platform>.tar.gz from" >&2
  echo "   https://github.com/wasm-bindgen/wasm-bindgen/releases/tag/${WANT} )" >&2
  exit 1
fi

HAVE=$(wasm-bindgen --version | awk '{print $2}')
if [ "${HAVE}" != "${WANT}" ]; then
  echo "wasm-bindgen CLI is ${HAVE} but Cargo.lock wants ${WANT}. They must match." >&2
  exit 1
fi

# --release: small and fast. No features on autopsy-core, so the generator stays out.
cargo build -p autopsy-wasm --target wasm32-unknown-unknown --release

OUT=web/src/wasm/pkg
rm -rf "${OUT}"
wasm-bindgen \
  --target web \
  --out-dir "${OUT}" \
  --out-name autopsy_wasm \
  target/wasm32-unknown-unknown/release/autopsy_wasm.wasm

ls -la "${OUT}"
