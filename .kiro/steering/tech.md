---
inclusion: always
---

# Tech rules

## Workspace layout
```
crates/autopsy-core/      pure Rust: model, histogram, bundle codec, analyze()
crates/autopsy-recorder/  bin: axum OTLP/HTTP receiver, aggregator, watcher, export, CLI
crates/autopsy-wasm/      thin wasm-bindgen wrapper over autopsy-core
web/                      Vite + React + TypeScript (strict) static SPA, plain CSS
otel-demo-config/         collector config for the OpenTelemetry Demo
```

## Hard rules
1. **`autopsy-core` is pure.** No `tokio`, no `std::fs`, no `std::net`, no
   threads, no system clock (`SystemTime::now`). Time is always passed in as a
   value. It must pass `cargo check -p autopsy-core --target wasm32-unknown-unknown`.
2. **No `.unwrap()` / `.expect()` outside tests.** Use typed errors with
   `thiserror` in libraries; `anyhow` is allowed only in `main.rs`/CLI glue.
   Enforced by workspace clippy lints.
3. **Bounded channels only.** `tokio::sync::mpsc::channel(cap)` with
   `try_send`. When full, the HTTP handler returns 503 with `Retry-After` and
   increments a rejected counter. Never `unbounded_channel`.
4. **Bounded memory everywhere.** Every map/cache that grows with traffic has a
   documented cap and eviction rule.
5. **Determinism.** Any output of `analyze()` is sorted. HashMap iteration order
   must never reach results; use `BTreeMap` or sort explicitly.
6. **Aggregates, not raw spans.** RED stats (count, errors, latency histogram)
   per service and per call edge in 10-second buckets, plus capped exemplar
   trace IDs. No tail sampling.
7. **No `unsafe`.** Forbidden at the workspace level.

## Libraries
- OTLP types: `opentelemetry-proto` with `default-features = false,
  features = ["gen-tonic-messages", "trace"]` (prost messages only, no gRPC).
- HTTP: `axum` 0.8 (features `http1`, `tokio` only), `tokio`. Gzip request bodies are decompressed by hand with `flate2` and `Read::take(limit + 1)` so the bound is explicit and testable (spec 05); `tower-http` is not used. Dev: `tower` (`util`) for `Router::oneshot`, `http-body-util`.
- Graph: no library; the call graph is plain `BTreeMap`s in `analysis.rs`. Serialization:
  `serde`, `serde_json`. Compression: `flate2` (pure-Rust backend, WASM-safe).
- Testing: `proptest` for invariants, plain `#[test]` for examples.
- WASM: `wasm-bindgen` only (JSON text crosses the boundary, so no `serde-wasm-bindgen`), built
  by `scripts/build-wasm.sh`: `cargo build --target wasm32-unknown-unknown`, then the
  `wasm-bindgen` CLI with `--target web` (no `wasm-pack`).
- Recorder tests may use `expect` (clippy allows it inside `#[test]`; integration-test helper files carry `#![allow(clippy::expect_used)]`).
- Check current versions on crates.io when adding a dependency.

## Cargo features
- `autopsy-core` has one optional feature, `synth`: the deterministic
  fake-incident generator. Off by default so the browser build stays lean.
- Run clippy and tests with `--all-features` (a plain `cargo test` silently
  skips the synth tests). Run the wasm32 check WITHOUT features.
- Never make a downstream crate (`autopsy-wasm`) depend on `synth`.

## Testing expectations
- Every spec lists its property-based invariants; implement them with proptest.
- `cargo fmt --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings`,
  `cargo test --workspace --all-features` must pass before a task is marked done.
- Inside `prop_assert!`, never put a pattern with braces (`matches!(x, A { .. })`);
  compute it into a `let` first, because the macro builds a format string from it.

## Browser engine (`autopsy-wasm`)
- Thin wrapper only: every function takes bytes/text and returns JSON text.
  Real logic stays in `autopsy-core`. Pure inner functions return
  `Result<String, String>` so they can be tested natively.
- Depend on `autopsy-core` WITHOUT features (the generator must not ship to the
  browser). Tests enable `synth` through `[dev-dependencies]` only.
- Build with `scripts/build-wasm.sh`. The `wasm-bindgen` CLI version must equal
  the crate version in `Cargo.lock` (the script checks).
- `unsafe_code = "forbid"` still holds: wasm-bindgen's macros compile fine under it.

## Frontend (`web/`)
- Vite + React 19 + TypeScript `strict`. Plain CSS (no Tailwind), hand-written
  SVG graph and spectrogram (no React Flow, no chart library): fewer moving parts.
- Fonts and images are bundled from `web/src/fonts` and `web/src/img` (the CSP allows
  only the site's own files). Every image has its source and licence in `web/src/img/CREDITS.md`.
- `web/src/types.ts` mirrors the Rust JSON by hand. If you change a Rust report
  struct, change it there too.
- Pure helpers live in `web/src/graph.ts`, `chart.ts`, `chain.ts`, `claims.ts`, `spectrum.ts`,
  `links.ts` and `markdown.ts`, unit-tested with Vitest (as is the `usePlayback` hook).
- The site is fully static; it must work with the network disconnected after load.
- Check it for real: build, serve `vite preview`, drive it with headless Chrome.
