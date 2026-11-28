# Tasks: 05 — OTLP/HTTP receiver, aggregator and recorder
- [x] 1. Dependencies: `tokio`, `axum`, `opentelemetry-proto`, `prost`, `flate2`, `thiserror`, `anyhow`, `serde`; dev: `tower`, `http-body-util`, `proptest`.
- [x] 2. `config.rs` (limits, startup checks of R5) and `ChangeEvent::validate` plus `LogHistogram::buckets` in core (additive).
- [x] 3. `otlp.rs`: decode and convert (R1.5, R3), with hand-built protobuf messages.
- [x] 4. `aggregate.rs`: the aggregator, `build_bundle`, properties A1-A7.
- [x] 5. `server.rs`: handlers, bounded channel, 503 with `Retry-After`, `/changes`, `/status`; tests with `Router::oneshot`.
- [x] 6. `export.rs`, `main.rs record`, Ctrl-C drain and export.
- [x] 7. End-to-end test without Docker: `tests/replay_synth.rs` and `examples/replay_synth.rs`: synthetic incident -> spans -> recorder -> bundle -> `analyze` finds the true cause.
- [x] 8. Docs: `docs/RECEIVER.md` (flows, file map, reasoning), README, `tech.md` library note.
- [ ] 9. NOT DONE (needs Docker): record the real OpenTelemetry Demo with two flag flips, one flipped back. Open questions 1-4 of `design.md` are answered by that run.

## Deviations from `design.md` (decided while building)
- `/changes` waits (up to 2 s) for the aggregator's reply, because the `reverts` rules need the list of earlier changes, which only the aggregator owns. The request is queued with `try_send` first, so a full queue still gives 503 at once.
- `/status` reads a `tokio::sync::watch` snapshot published by the aggregator, not a shared struct of atomics. Only the request-level counters are atomics.
- Orphans are kept in a `BTreeMap<sequence number, ...>` plus a lookup by parent, so evicting the oldest never leaves stale queue entries.
