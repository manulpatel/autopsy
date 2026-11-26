# Requirements: 05 — OTLP/HTTP receiver, aggregator and recorder
## Introduction
`autopsy-recorder record` listens for OpenTelemetry traces over HTTP, turns
spans into 10-second RED statistics (Rate, Errors, Duration) per service and
per call edge, records change events (flag flips, deploys), and writes a
`.autopsy` bundle. It must stay safe when senders are faster than it can
process: memory is bounded and overload is signalled with HTTP 503, never with
unbounded growth.
Out of scope here (later specs): reading the demo's `flagd` flag file
(a later spec; the number 06 is taken by the wording check), the MCP server, metrics and logs, OTLP/gRPC, OTLP/JSON.
## Glossary
- **Span**: one timed operation (one request handled by one service).
- **OTLP/HTTP**: the OpenTelemetry wire protocol over HTTP POST.
- **Batch**: one HTTP request body; holds many spans.
- **Observation**: our compact copy of one span (only the fields we need).
- **Backpressure**: telling the sender "slow down" instead of piling up work.
## Requirements
### R1 — The traces endpoint
1. `POST /v1/traces` with `Content-Type: application/x-protobuf` SHALL be decoded as an `ExportTraceServiceRequest`.
2. `Content-Encoding: gzip` and no encoding SHALL be supported; any other encoding SHALL get `415`.
3. Any other content type (including `application/json`) SHALL get `415`.
4. The compressed body SHALL be at most 4 MiB and the decompressed body at most 8 MiB. Over the limit SHALL get `413`. Decompression SHALL stop at the limit (never inflate everything first).
5. A body that does not decode as the expected protobuf message SHALL get `400` and is never retried by a correct client.
6. Success SHALL return `200`, `Content-Type: application/x-protobuf` and an empty `ExportTraceServiceResponse`. `200` means "queued", not "already counted".
7. Any other path SHALL get `404`; a wrong method on a known path SHALL get `405`.
### R2 — Backpressure (the main design goal)
1. Decoded batches SHALL cross to the aggregator through a **bounded** `tokio::sync::mpsc` channel (default capacity 32, configurable). `unbounded_channel` SHALL NOT be used.
2. The handler SHALL use `try_send` and SHALL NOT wait for room.
3. When the channel is full the handler SHALL answer `503` with `Retry-After: 1`, add 1 to `rejected_overload`, and drop that batch.
4. When the aggregator has stopped (channel closed) the handler SHALL answer `500` (retrying cannot help).
5. Handling one request SHALL use bounded memory: the body limits of R1.4 plus at most one decoded batch per in-flight request.
### R3 — From span to observation
1. The service name SHALL be the resource attribute `service.name` (string). If absent or empty it SHALL be `unknown_service`. Names longer than 128 bytes SHALL cause the span to be dropped and counted.
2. Only spans of kind SERVER (2) or CONSUMER (5) SHALL feed service and edge statistics. Other kinds (INTERNAL, CLIENT, PRODUCER, UNSPECIFIED) are only remembered for parent lookup (R4.3).
3. A span is an error if and only if its status code is ERROR (2).
4. Latency SHALL be `end - start` in microseconds. If `end < start`, latency SHALL be 0 and the span counted as `spans_bad_times`.
5. A span whose trace id is not 16 bytes or whose span id is not 8 bytes SHALL be dropped and counted.
6. The statistics bucket SHALL be decided by the span's **end** time.
### R4 — Aggregation
1. For each (bucket, service) the aggregator SHALL keep a `RedStats`; for each (bucket, caller, callee) another `RedStats`.
2. For each (bucket, service) it SHALL keep at most 3 error trace ids: the 3 smallest by text order, so the choice does not depend on arrival order.
3. A SERVER or CONSUMER span whose parent span belongs to a **different** service SHALL count one call on edge (parent service -> this service), with this span's latency and error flag. The parent may arrive before or after the child, in the same batch or another.
4. Spans with no parent, or a parent in the same service, SHALL create no edge.
5. A parent that never arrives SHALL not block anything: the waiting child is evicted by the cap (R5) and counted as `orphans_expired`.
6. The result SHALL NOT depend on the order or batching in which the same spans arrive, as long as no cap in R5 was reached.
### R5 — Bounded memory (every structure has a cap and an eviction rule)
| Structure | Default cap | When full |
|---|---|---|
| Channel of batches | 32 | HTTP 503 (R2) |
| Decompressed body | 8 MiB | HTTP 413 |
| Distinct services | 64 | Spans of new services dropped, counted `spans_service_cap` |
| Distinct edges | 256 | New edges not recorded, counted `edges_cap` |
| Retained buckets | 360 (1 hour) | Oldest bucket removed with its series, edges and exemplars |
| Span index (span -> service) | 200,000 | Oldest inserted entry removed (FIFO) |
| Orphans (children waiting for a parent) | 50,000 | Oldest inserted entry removed, counted `orphans_expired` |
| Change events | 1,000 (the bundle limit) | New change rejected with 409 |
Startup SHALL fail with a clear message if `retained buckets x services` or `retained buckets x edges` exceeds the bundle limit of 100,000 entries.
### R6 — Time handling
1. The aggregator SHALL NOT read the system clock. The handler stamps each batch with its arrival time and passes it in.
2. A span with end time more than 60 s after the arrival time, or older than the retention window, SHALL be dropped and counted `spans_out_of_range`. (One sender with a wrong clock must not erase everyone's history.)
3. Retention SHALL be measured from the newest accepted span, not from the clock.
### R7 — Change events
1. `POST /changes` with `Content-Type: application/json` SHALL record one `ChangeEvent`. Any other content type SHALL get `415`. (A web page in the browser cannot send `application/json` across sites without permission, so a malicious page cannot forge changes.)
2. Body: `{ "id"?: string, "at_unix_secs"?: i64, "services": [string], "kind": "feature_flag"|"deploy"|"config"|"other", "description": string, "reverts"?: string }`. A missing `id` becomes `chg-<n>`; a missing time becomes the arrival time. `reverts` names an earlier change this one undoes (flag turned back off, deploy rolled back).
3. The same rules as `Bundle::new` SHALL be checked at once, so a bad change gets `400` now, not a failed export later. For `reverts` that means: the target SHALL already be recorded, SHALL be strictly earlier in time, SHALL NOT be the change itself, and SHALL NOT already be undone by another change. (Amended 2026-11-26; the same rules are enforced by `Bundle::new` as `check_reverts`.)
4. The queue rules of R2 apply (`503` when full).
### R8 — Status and export
1. `GET /status` SHALL return JSON with every counter (accepted, rejected, dropped by reason) and current structure sizes.
2. On Ctrl-C the recorder SHALL stop accepting requests, drain the channel, and write `--out` as a valid `.autopsy` bundle.
3. The exported window SHALL be whole **complete** buckets: from the oldest retained bucket up to, excluding, the bucket of the newest span (that one is still filling).
4. If nothing usable was recorded the recorder SHALL exit with a clear error and write no file.
5. Output SHALL pass `Bundle::new`; an export that fails validation is an error, never a silent bad file.
6. `Ctrl-C` twice SHALL exit immediately without writing.
### R9 — Safety defaults
1. The default listen address SHALL be `127.0.0.1:4318`. There is no authentication; binding to another address SHALL print a warning.
2. Nothing the sender controls (names, attributes, ids) SHALL be able to grow memory beyond the caps of R5.
3. No `.unwrap()` / `.expect()`; typed errors in the library, `anyhow` only in `main.rs`.
### R10 — Command line
`autopsy-recorder record [--listen ADDR] [--out FILE] [--queue N] [--retain-buckets N]`
`autopsy-recorder analyze ...` keeps working unchanged.
### R11 — Honest limits (must appear in the README and write-up)
1. Protobuf only. The OpenTelemetry Collector sends protobuf by default, so the demo works; JSON senders get `415`.
2. A service with only INTERNAL or CLIENT spans is invisible (R3.2). To verify on real data.
3. `200` means queued. A crash loses what is in the channel and in memory (a flight recorder, not a database).
4. The analysis treats the first 10 buckets (100 s) of the window as "normal". The recorder must have been running, healthy, for at least that long before the incident, and retention must be long enough to keep it.
5. Edge attribution relies on parent ids. Spans that lose their parent (sampling, broken propagation) give no edge.
