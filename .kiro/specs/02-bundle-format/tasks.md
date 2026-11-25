# Tasks: 02 — `.autopsy` bundle format and synthetic incident generator

Decisions: `synth` behind a Cargo feature; change events list their services; default limits.

- [x] 1. Dependencies and feature flag in `autopsy-core/Cargo.toml` (`serde_json`, `flate2` pure-Rust backend, `thiserror`, `synth` feature, example with `required-features`). _Req: R4, R8.12, R9.5_
- [x] 2. Spec 01 additions: `BucketTs::is_aligned`, `LogHistogram::is_consistent`, `RedStats::is_consistent` + tests. _Req: R7, R3.10_
- [x] 3. `error.rs`: `ValidationError`, `BundleError`. _Req: R10.3_
- [x] 4. `change.rs`: `ChangeId`, `ChangeKind`, `ChangeEvent`, `TraceId` + tests (B14). _Req: R1_
- [x] 5. `bundle.rs`: `Window`, entry types, limits, `Bundle::new` with all checks, getters + example tests. _Req: R2, R3, R5.3–5.4_
  - [x] 5.1 Test support: random-bundle strategies (`test_support.rs`)
  - [x] 5.2 Property B2 (input order does not matter)
- [x] 6. `codec.rs`: `encode`, `decode`, `decode_with_limit`, `to_json_pretty`, version probe, bounded decompression. _Req: R4, R5, R6_
  - [x] 6.1 Properties B1, B3, B4, B5, B7 and example test B6
- [x] 7. `synth.rs` (feature `synth`): SplitMix64, config, graph, traffic, fault, changes, exemplars, `generate`. _Req: R8_
  - [x] 7.1 Properties B8–B11, B13 + size budget test
- [x] 8. `examples/synth.rs`: `--seed --services --out --json`. _Req: R9_
- [x] 9. Wire `lib.rs`; update hook, CI, tech steering, README for `--all-features`. _Req: R10.6_
- [x] 10. Verify: fmt, clippy `-D warnings --all-features`, tests `--all-features`, wasm32 check without features (if the target is installed). _Req: R10_
