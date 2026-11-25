# Design: 05 — OTLP/HTTP receiver, aggregator and recorder
Code: `crates/autopsy-recorder/src/` — `lib.rs`, `config.rs`,
`otlp.rs`, `aggregate.rs`, `server.rs`, `export.rs`, `main.rs`.
## Learn first (plain words)
**1. What is OTLP/HTTP?**
OpenTelemetry (OTel) is a standard way for programs to report what they did.
Each program uses an SDK that records *spans* (one timed operation each, such
as "payment handled a charge request, 41 ms, failed"). Spans of one user
request share a *trace id* and point at each other with a *parent span id*, so
a trace is a tree that can cross services. The SDK sends spans in batches to a
*collector* (a forwarding program). The wire format is OTLP. Over HTTP it is:
`POST /v1/traces`, body = a Protocol Buffers message `ExportTraceServiceRequest`,
optionally gzip-compressed. Default port 4318. We are the thing at the other end
of that POST.
**2. What is Protocol Buffers (protobuf)?**
A compact binary format. A `.proto` file defines messages; a generator turns
them into Rust structs. The crate `opentelemetry-proto` already contains the
generated structs and `prost` decodes bytes into them. We write no parser.
**3. The batch hierarchy.**
`ExportTraceServiceRequest` -> many `ResourceSpans` (one per service instance;
carries `resource.attributes`, including `service.name`) -> many `ScopeSpans`
(one per instrumentation library) -> many `Span`. A `Span` has `trace_id` (16
bytes), `span_id` (8), `parent_span_id` (8, empty for roots), `kind`,
`start_time_unix_nano`, `end_time_unix_nano`, and `status.code`
(0 unset, 1 ok, 2 error).
**4. Span kind decides who counts.**
When service A calls service B, A records a CLIENT span ("I sent a request")
and B records a SERVER span ("I handled a request"), and B's span has A's
client span as its parent. If we counted both we would count the call twice.
We count the SERVER side as "B handled a request" and use the parent link to
learn "A called B". Messaging uses PRODUCER and CONSUMER the same way.
**5. What is backpressure?** Picture a kitchen with a pass (a small shelf).
Waiters put plates on the shelf, the cook works through them. If waiters are
faster than the cook, one of three things happens:
- *Unbounded shelf*: the shelf grows until it falls over. Software version:
  a queue with no limit eats all memory and the process is killed.
- *Waiters wait at the shelf forever*: the restaurant jams, every waiter is
  stuck, nobody knows why. Software version: `send().await` on a full channel
  makes every HTTP handler hang, connections pile up.
- *Bounded shelf, and a full shelf says "not now"*: the waiter hears "come back
  in a second" and decides what to do. That is backpressure. Software version:
  a bounded channel + `try_send` + HTTP `503 Service Unavailable` +
  `Retry-After`. The OTLP spec says clients SHOULD retry 429, 502, 503, 504 and
  honour `Retry-After`; the OpenTelemetry Collector does, so overload becomes
  "the collector's own queue grows for a while", which is the right place for it.
**6. What is a channel?** `tokio::sync::mpsc::channel(n)` returns a `Sender`
and a `Receiver`. Many senders (one per HTTP request), one receiver (the
aggregator task). `try_send(value)` never waits: it returns
`Err(TrySendError::Full(value))` when the shelf is full, and gives the value
back (ownership returns to us, nothing is lost silently). *Ownership moves*:
once `try_send` accepts the batch, the handler no longer owns it.
**7. What is async / tokio?** A normal thread waits by blocking. Async code
(`async fn`, `.await`) lets one thread juggle thousands of waiting tasks: at
each `.await` the task says "wake me when ready" and the thread runs another
task. `tokio` is the runtime that does the juggling. Rule: never do long CPU
work or blocking I/O inside a task without care, because it stalls the others
on that thread.
**8. Why one aggregator task and no locks?** If one task owns all the
statistics, no other code touches them, so we need no `Mutex`. Data reaches
it only through the channel. (Rust name for this: share by communicating.)
**9. Atomics for counters.** The handlers and the aggregator must bump
counters ("rejected 17 times") from different tasks. `AtomicU64::fetch_add`
does that safely without a lock. `Ordering::Relaxed` is enough for plain
counters because no other data depends on their order.
**10. Reminder from earlier specs.** RED = Rate, Errors, Duration. A 10-second
bucket = `BucketTs`. `RedStats` = count, errors, latency histogram. The
histogram is sparse (only non-empty ranges stored).
---
## Overview
```
 sender (OTel Collector / SDK)
        | POST /v1/traces  (protobuf, maybe gzip)
        v
 +-------------------- axum handler (many run at once) -----------------------+
 | 1 check method/path/content-type/encoding   -> 404/405/415                  |
 | 2 read body, max 4 MiB                      -> 413                          |
 | 3 gunzip, stop at 8 MiB                     -> 413                          |
 | 4 prost decode                              -> 400                          |
 | 5 convert to Vec<Observation> (compact)                                     |
 | 6 try_send(Msg::Spans{now, obs}) on a bounded channel                       |
 |     Ok   -> 200 (empty ExportTraceServiceResponse)                          |
 |     Full -> 503 + Retry-After: 1, rejected_overload += 1                    |
 |     Closed -> 500                                                           |
 +-----------------------------------------------------------------------------+
        |  bounded mpsc (capacity 32 batches)
        v
 +---------------------- aggregator task (the only owner) --------------------+
 | Aggregator::ingest(now, obs)   [pure struct, no tokio, no clock]            |
 |   series, edges, error exemplars, span index, orphans, counters             |
 +-----------------------------------------------------------------------------+
        | Ctrl-C: Msg::Finish -> build Bundle -> encode -> write --out
        v
   incident.autopsy
```
POST `/changes` follows the same path with `Msg::Change`. `GET /status` reads
the shared atomic counters and does not go through the channel.
### Where each piece lives and why
| File | Contents | Why separate |
|---|---|---|
| `config.rs` | `Limits`, `Config`, validation of the R5 products | Defaults and bounds in one readable place |
| `otlp.rs` | `decode_request(bytes)`, `to_observations(request) -> (Vec<Observation>, Dropped)` | Pure functions of bytes; testable without HTTP |
| `aggregate.rs` | `Observation`, `Aggregator`, `Counters` snapshot, `build_bundle` | The attribution logic; **pure and synchronous**, so it is property-testable |
| `server.rs` | `router(state)`, handlers, `Msg`, `run_aggregator(rx)` | Only the async/HTTP glue |
| `export.rs` | `write_bundle(path, &Bundle)` | The only place that touches the file system |
| `main.rs` | argument parsing, Ctrl-C, `anyhow` | Glue |
A small additive change in `autopsy-core`: expose the per-change checks as
`ChangeEvent::validate(&self)` (today they run inside `Bundle::new`) so
`POST /changes` can reject early. Core stays pure.
## Data types
```rust
/// One span reduced to what we need. About 64 bytes, no heap except the name.
pub struct Observation {
    pub service: ServiceId,
    pub kind: Kind,                // Server | Consumer | Other
    pub trace_id: [u8; 16],
    pub span_id: [u8; 8],
    pub parent_span_id: Option<[u8; 8]>,
    pub end_secs: i64,             // for bucketing and range checks
    pub latency_us: u64,
    pub is_error: bool,
}
pub enum Msg {
    Spans { received_at_secs: i64, spans: Vec<Observation> },
    Change { received_at_secs: i64, change: ChangeEvent },
    Finish { reply: oneshot::Sender<Result<Bundle, ExportError>> },
}
pub struct Aggregator {
    limits: Limits,
    series:    BTreeMap<(BucketTs, ServiceId), RedStats>,
    edges:     BTreeMap<(BucketTs, EdgeKey), RedStats>,
    exemplars: BTreeMap<(BucketTs, ServiceId), BTreeSet<TraceId>>, // <= 3 smallest
    services:  BTreeSet<ServiceId>,        // cap 64
    edge_keys: BTreeSet<EdgeKey>,          // cap 256
    index:     HashMap<SpanKey, ServiceId>, // cap 200_000
    index_fifo: VecDeque<SpanKey>,
    orphans:   HashMap<SpanKey, Vec<Orphan>>, // waiting children, cap 50_000
    orphan_fifo: VecDeque<SpanKey>,
    changes:   Vec<ChangeEvent>,           // cap 1_000
    newest_end_bucket: Option<BucketTs>,   // retention reference
    counters:  DropCounts,
}
type SpanKey = ([u8; 16], [u8; 8]);        // trace id + span id
struct Orphan { callee: ServiceId, bucket: BucketTs, latency_us: u64, is_error: bool }
```
Map keys start with `BucketTs` on purpose: the oldest bucket is at the front
of the `BTreeMap`, so retention is "pop from the front while too old". `HashMap`
is used only for the two indexes, and its iteration order is never read, so
rule 5 of `tech.md` (determinism) holds. Output order comes from `Bundle::new`,
which sorts.
## The aggregation algorithm: `Aggregator::ingest(now, spans)`
For each observation `s`, in order:
1. **Range check.** If `s.end_secs > now + 60`, or `s.end_secs` is older than
   `newest_end_bucket - retention`, drop and count `spans_out_of_range`.
2. **Service slot.** If `s.service` is new and `services.len() == cap`, drop and
   count `spans_service_cap`. Otherwise insert.
3. **Index it** (for every kind): insert `(trace, span) -> service` into
   `index`; if over cap, pop the oldest from `index_fifo` and remove it. Then
   look in `orphans` for children waiting on this key: for each, if
   `orphan.callee != s.service`, record the edge (below). Remove the entry.
4. If `s.kind` is Server or Consumer:
   a. `series[(bucket, service)].record(latency, is_error)`; bucket =
      `BucketTs::from_unix_secs(s.end_secs)`.
   b. If error: insert its trace id into the exemplar set; keep only the 3
      smallest.
   c. If it has a parent: look up `index[(trace, parent)]`.
      - Found, other service: record edge `(parent_service -> s.service)`.
      - Found, same service: nothing.
      - Not found: store an `Orphan` under key `(trace, parent)`; if
        `orphans` is over cap, pop the oldest and count `orphans_expired`.
5. Update `newest_end_bucket = max(...)`, then **evict**: while the first key of
   `series`, `edges` and `exemplars` is older than `newest - retention`, pop it.
**Recording an edge** = if `edge_keys` is new and at cap, count `edges_cap` and
skip; else `edges[(bucket, edge)].record(orphan_or_span latency, is_error)`.
**Why the orphan table?** The parent (A's CLIENT span) and the child (B's
SERVER span) are exported by *different* processes at different moments, so the
child can arrive first. Without the orphan table, every child that wins the
race would silently lose its edge, and which ones lose depends on timing. That
is a nondeterministic bug that no test finds. With it, the result is
independent of arrival order (property A1).
## Export: `Aggregator::build_bundle()`
1. `start` = oldest bucket in `series`/`edges`; `end` = `newest_end_bucket`
   (exclusive: that bucket is still filling). If `end <= start`, return
   `ExportError::NothingRecorded`.
2. Collect entries with `bucket < end` into `Vec<SeriesEntry>`,
   `Vec<EdgeEntry>`, `Vec<ExemplarEntry>`; changes are exported all, even those
   outside the window (a deploy just before the window can be the cause).
3. `Bundle::new(window, series, edges, changes, exemplars)`: the same
   validation as every other bundle. Map errors to `ExportError::Invalid`.
4. `encode()` and write the file (in `export.rs`).
## Request handling details (the part to learn deeply)
- **State** = `AppState { tx: mpsc::Sender<Msg>, counters: Arc<Counters>, limits }`,
  cloned per request (cheap: `Sender` and `Arc` clones are reference-count bumps).
- **Order of checks** is cheapest-first so an attacker's request is rejected
  before costing CPU: path/method, content type, `Content-Length` vs limit,
  read body (limited), gunzip (limited), decode, convert, `try_send`.
- **Bounded gunzip** uses the same trick as `codec.rs`: wrap the decoder in
  `Read::take(limit + 1)`, read to the end, and if `len > limit` answer 413.
  We decompress by hand instead of using `tower-http`'s decompression layer
  so the bound is explicit and testable. (Deviation from the `tech.md`
  library list; to be noted there if accepted.)
- **CPU work in handlers.** Gunzip + decode + convert run inline in the handler.
  For one demo laptop this is milliseconds. At 100k spans/s it would stall the
  runtime threads; the fix (a separate bounded worker pool) is a note for
  `ARCHITECTURE.md`, not built.
- **Counters** (`Arc<Counters>`, each an `AtomicU64`): `requests`,
  `rejected_overload`, `rejected_bad_request`, `rejected_too_large`,
  `spans_accepted`, and the drop reasons. Handlers bump the request-level ones;
  the aggregator bumps span-level ones into its own plain `DropCounts` (no
  atomics needed inside the single owner) and publishes a snapshot into the
  shared struct every batch.
- **Time**: `received_at_secs` comes from `SystemTime::now()` in the handler
  (the recorder crate may use the clock; core may not).
## Memory bound (estimate, to be measured)
- In flight: at most 32 batches in the channel. A batch of the maximum size
  (8 MiB protobuf) holds roughly 70,000 spans x ~64 B, about 4.5 MB.
  Worst case about 150 MB; typical batches are a few KB.
- Aggregates: entries = retained buckets x (services + edges that are active).
  Demo scale (about 20 services, 30 edges, 360 buckets) = about 18,000 entries.
  One `RedStats` costs (non-empty histogram ranges x roughly 32 B), typically
  20-40 ranges, so about 1 KB. Total about 20 MB.
- Theoretical worst case (all caps full, all 496 ranges used) is far larger.
  Startup validation limits entries to the bundle's 100,000. If measuring shows
  trouble, lower the defaults. This is stated rather than hidden.
## Properties (proptest)
| # | Property |
|---|---|
| A1 | **Order independence.** For any generated set of spans, any shuffle and any split into batches produces an equal `Bundle` (caps not reached). Covers the parent/child race. |
| A2 | **Conservation.** `accepted + sum(dropped by reason) + ignored_kinds == offered` for every input. No span vanishes without a counter. |
| A3 | **Always exportable.** Whatever the input (including hostile names, times, ids), `build_bundle()` returns either `NothingRecorded` or a bundle that passes `Bundle::new`. |
| A4 | **Bounded state.** After any input sequence, every structure is at or under its cap. |
| A5 | **Counts are exact.** For generated spans with known (service, bucket, latency, error), exported `count` and `errors` per (service, bucket) equal the generator's tallies (within retention). |
| A6 | **Exemplars deterministic.** The 3 error trace ids are the 3 smallest of all error traces in that bucket, regardless of order. |
| A7 | **Edge rule.** An edge appears if and only if a counted child's parent exists in another service. |
Example tests (no property needed): gunzip bomb -> 413 without inflating past
the limit; wrong content type -> 415; garbage protobuf -> 400; channel full ->
exactly `capacity` requests get 200 and every later one gets 503 with
`Retry-After` (test with no consumer, using `tower::ServiceExt::oneshot` on the
`Router`, no real socket); `/changes` with `text/plain` -> 415; Ctrl-C export
writes a decodable bundle.
**End-to-end test without Docker** (`examples/replay_synth.rs`): take a
synthetic incident (known cause), expand its `RedStats` back into spans (counts
and error totals exact; latencies at histogram-bucket midpoints, so
approximate), shift times to "now", POST them to a running recorder, POST the
change events, export, run `analyze`, and check that the top suspect equals the
generator's truth. This proves the pipe without the 6 GB demo.
## What breaks if done naively (one line each)
- Unbounded queue: memory grows without limit; process killed during the incident we wanted to record.
- `send().await` in handlers: all connections hang; the sender sees timeouts, not "slow down".
- Counting CLIENT and SERVER spans: every call counted twice; error rates wrong.
- No orphan table: edges depend on which process exported first.
- Reading the clock inside the aggregator: tests become flaky and a bad sender clock erases history.
- Trusting `service.name` length or count: one sender with random names exhausts memory (cardinality attack).
- Bucketing by start time: a slow failing request lands before the incident began.
- `HashMap` order reaching output: two exports of the same data differ.
## Known open questions (answer by running real data)
1. Does every OTel Demo service emit SERVER or CONSUMER spans? (envoy, Next.js frontend, Kafka consumers). If not, R3.2 needs a rule for them.
2. Is the 60 s future slack right for container clock drift? (Docker Desktop VM clocks can drift.)
3. Is retention of 1 hour enough, and is the cost at demo load near the estimate?
4. Can the demo's collector, running in a container, reach `127.0.0.1:4318` on the Mac through `host.docker.internal`? (to verify)
## Planned task list (to move into `tasks.md` after review)
1. Add dependencies (needs your OK to download): `tokio`, `axum`, `opentelemetry-proto`, `prost`, `flate2`, `thiserror`, dev: `tower`, `http-body-util`, `proptest`.
2. `config.rs` + `ChangeEvent::validate` in core.
3. `otlp.rs`: decode and convert, with hand-built protobuf test messages.
4. `aggregate.rs` and properties A1-A7.
5. `server.rs`: handlers, bounded channel, 503 test.
6. `export.rs`, `main.rs record`, Ctrl-C export.
7. `examples/replay_synth.rs` end-to-end check.
8. README; update `tech.md` library list.
