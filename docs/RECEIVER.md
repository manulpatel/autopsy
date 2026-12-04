# The recorder: receiver, aggregator, exporter (specs 05, 08, 09, 13)

This page explains what was built, in what order to read it, why each piece sits in the file it sits in, and why each decision was made. Read it top to bottom once; later use the diagrams and tables as a map.

Contents: 1 What it does · 2 Fundamentals · 3 Flowcharts · 4 File map and why ·
5 Decisions · 6 Bounded memory · 7 Tests and what each proves · 8 Run it ·
9 Limits and open questions

---

## 1. What it does, in one minute

`autopsy-recorder record` is a small web server on your machine.

1. A sender (the OpenTelemetry Collector, or any SDK) POSTs **spans** to `/v1/traces`.
2. The recorder turns spans into **10-second statistics** per service and per
   call edge (how many requests, how many failed, how slow).
3. You (or a script) POST **changes** to `/changes` (a flag flip, a deploy).
   Deploys can also be found without anyone posting them: when a service's spans
   start carrying a new `service.version`, the export adds a `deploy` change
   (section 3.6). With `--flags FILE` it also watches a flag file and records
   each flip by itself (section 3.7).
4. `POST /snapshot` writes a bundle without stopping (section 3.7).
5. On Ctrl-C or SIGTERM it writes one `.autopsy` file. `autopsy-recorder analyze` and the
   browser viewer read that file with the same Rust engine as before.

The hard part is not the happy path. It is staying alive and correct when the
sender is faster than we are, when spans arrive out of order, and when the
input is hostile or wrong.

## 2. Fundamentals (plain words first, precision second)

**Span.** One timed operation: "payment handled a charge, 41 ms, failed".
Precisely: an OTLP `Span` message with a trace id (16 bytes), span id (8),
parent span id, kind, start and end time (nanoseconds), and a status code.

**Trace.** All spans of one user request. They share a trace id and point at
their parent with `parent_span_id`, so a trace is a tree that crosses services.

**OTLP/HTTP.** The wire format senders use. `POST /v1/traces`, body = a
Protocol Buffers message `ExportTraceServiceRequest`, optionally gzip.
Default port 4318.

**Protobuf.** A compact binary format. The crate `opentelemetry-proto` holds the
generated Rust structs and `prost` decodes bytes into them, so we write no parser.

**Span kind decides who counts.** When A calls B, A records a CLIENT span and B
records a SERVER span, and B's span has A's span as its parent. If we counted
both, every call would count twice. We count the receiving side (SERVER, and
CONSUMER for messages) and use the parent link to learn "A called B". For a
CONSUMER, the span **link** to the producer wins over its local parent: message
consumers start their own trace, so their parent is a local span of the same service.
A CLIENT span that names its target (`server.address`) is not counted for its own
service; since spec 13 it is kept as the **callers' view** of the target (section 3.8).
Code: `Kind::counts` and `Aggregator::count` in [aggregate.rs](../crates/autopsy-recorder/src/aggregate.rs).

**RED.** Rate, Errors, Duration: for each service and each 10-second bucket we
keep `count`, `errors` and a latency histogram (`RedStats` from core). We keep
aggregates, not raw spans, so memory does not grow with traffic.

**Bucket by END time.** A slow request that fails belongs to the moment it
failed. Bucketing by start would put its error before the incident began.

**Backpressure** (the main thing to learn here). Picture a kitchen with a pass.
Waiters (HTTP handlers) put plates on the pass; one cook (the aggregator) works
through them.
- Unbounded pass: it grows until it falls over. In software: an unbounded queue
  eats all memory and the process dies in the middle of the incident.
- Waiters wait at a full pass: the restaurant jams. In software: `send().await`
  on a full channel hangs every handler.
- Bounded pass that says "not now": the waiter hears "come back in a second".
  In software: bounded channel + `try_send` + HTTP `503` + `Retry-After: 1`.
  The OpenTelemetry Collector retries on 503, so the overload becomes "the
  collector's own queue grows for a while", which is the right place for it.

**Channel.** `tokio::sync::mpsc::channel(n)` gives a `Sender` (cloned per
request) and one `Receiver` (the aggregator). `try_send` never waits. On a full
channel it returns the message back (`TrySendError::Full(msg)`): ownership
returns to the caller, nothing vanishes silently.

**Single owner, no lock.** One task owns the `Aggregator`; data reaches it only
through the channel. No other code touches the statistics, so no `Mutex`.
(Rust: "share memory by communicating".)

**Async in one paragraph.** A thread normally blocks while waiting. An `async fn`
yields at each `.await`, so one thread can juggle thousands of waiting
requests. `tokio` is the runtime that schedules them. Rule: long CPU work or
blocking I/O inside a task stalls the others on that thread. Our CPU work per
request is milliseconds; at very high rates it would need a worker pool (noted,
not built).

**Atomics.** The request counters ("rejected 17 times") are bumped by many
handlers at once. `AtomicU64::fetch_add` does that safely without a lock.
`Ordering::Relaxed` is enough because each counter stands alone.

**Orphan table.** The parent span (A's) and the child span (B's) are exported
by different processes, so the child can arrive first. Without a waiting area,
which edges are recorded would depend on arrival timing: a bug no test finds
by luck. With it, the result does not depend on order (property A1).

**Determinism.** Same spans in any order and any batching must give the same
bundle. That is why exemplar trace ids are "the 3 smallest", not "the first 3".

## 3. Flowcharts

### 3.1 The big picture

```mermaid
flowchart LR
    S["Sender<br/>(OTel Collector / SDK)"] -- "POST /v1/traces<br/>protobuf, maybe gzip" --> H
    C["You or a script"] -- "POST /changes (JSON)<br/>POST /snapshot" --> H
    FW["flag watcher<br/>(--flags FILE, every 1 s)"] -- "flip -> change<br/>try_send on the same bounded queue" --> A
    H["server.rs<br/>HTTP handlers<br/>(many at once)"]
    H -- "otlp.rs<br/>decode + convert" --> O["Observations"]
    O -- "try_send<br/>bounded channel (32)" --> A
    H -. "Full -> 503 + Retry-After" .-> S
    A["aggregate.rs<br/>Aggregator<br/>(ONE task owns it)"]
    A -- "Finish message<br/>after Ctrl-C / SIGTERM" --> B["Bundle::new<br/>(core validates)"]
    B -- "export.rs<br/>tmp file + rename" --> F[("incident.autopsy")]
    F --> AN["analyze / viewer<br/>(unchanged)"]
    H -. "GET /status<br/>watch snapshot" .-> A
```

### 3.2 What one `POST /v1/traces` goes through (cheapest check first)

```mermaid
flowchart TD
    R["request arrives"] --> M{"path and method ok?"}
    M -- "no" --> E404["404 / 405 (axum)"]
    M -- yes --> HO{"loopback listener and<br/>Host not a local name?"}
    HO -- yes --> E403["403<br/>rejected_bad_request += 1"]
    HO -- no --> CT{"Content-Type =<br/>application/x-protobuf?"}
    CT -- no --> E415["415"]
    CT -- yes --> CE{"Content-Encoding:<br/>none, identity or gzip?"}
    CE -- no --> E415
    CE -- yes --> BS{"body <= 4 MiB?<br/>(Content-Length first,<br/>then while streaming)"}
    BS -- no --> E413["413"]
    BS -- yes --> GZ{"gzip?"}
    GZ -- yes --> GU{"gunzip, stop at<br/>8 MiB + 1 byte"}
    GU -- "corrupt" --> E400["400"]
    GU -- "over limit" --> E413
    GU -- ok --> DEC
    GZ -- no --> DEC{"prost decode"}
    DEC -- "garbage" --> E400
    DEC -- ok --> CV["convert to Observations<br/>(service name, ids, kind,<br/>error, latency)"]
    CV --> TS{"try_send on the<br/>bounded channel"}
    TS -- "Ok" --> OK["200, empty protobuf answer<br/>(means 'queued')"]
    TS -- "Full" --> E503["503 + Retry-After: 1<br/>rejected_overload += 1"]
    TS -- "Closed" --> E500["500 (retry cannot help)"]
```

### 3.3 What the aggregator does with each span (`Aggregator::ingest_one`)

```mermaid
flowchart TD
    S["Observation"] --> N{"name > 128 bytes?"}
    N -- yes --> D1["drop: spans_name_too_long"]
    N -- no --> RG{"end > now + 60 s,<br/>or older than retention?"}
    RG -- yes --> D2["drop: spans_out_of_range"]
    RG -- no --> DU{"same trace+span id<br/>already seen?"}
    DU -- yes --> D3["drop: spans_duplicate"]
    DU -- no --> SV{"new service and<br/>64 already known?"}
    SV -- yes --> D4["drop: spans_service_cap"]
    SV -- no --> VR["has service.version (1 to 32 bytes)?<br/>keep its EARLIEST end time<br/>(16 versions per service, else versions_cap)"]
    VR --> IX["remember span -> service<br/>(cap 200 000, oldest out first)"]
    IX --> WT["children waiting for THIS span?<br/>make their edges now"]
    WT --> KD{"SERVER or CONSUMER?"}
    KD -- no --> LO["spans_lookup_only += 1<br/>CLIENT with server.address:<br/>record callers' view (spec 13)"]
    KD -- yes --> CNT["record in series[(bucket, service)]<br/>keep 3 smallest error trace ids"]
    CNT --> PR{"CONSUMER with a link?<br/>use the linked producer;<br/>else the parent, if any"}
    PR -- "none" --> ADV
    PR -- "found one" --> FD{"that span known?"}
    FD -- "yes, other service" --> ED["record edge parent -> this"]
    FD -- "yes, same service" --> ADV
    FD -- "no" --> OR["wait in orphan table<br/>(cap 50 000; oldest expires)"]
    ED --> ADV
    OR --> ADV
    LO --> ADV["newest bucket moves forward?<br/>evict buckets older than 360"]
```

### 3.4 Ctrl-C or SIGTERM: drain, export, write

```mermaid
sequenceDiagram
    participant U as You (Ctrl-C)
    participant M as main.rs
    participant H as HTTP server
    participant Q as bounded channel (FIFO)
    participant A as Aggregator task
    participant X as export.rs
    U->>M: Ctrl-C (or SIGTERM)
    M->>M: stop the flag watcher, if any
    M->>H: graceful shutdown (stop accepting, finish in-flight)
    H-->>M: server returned
    M->>Q: send(Finish) (waiting send is fine here)
    Note over Q: batches queued earlier are ahead of Finish
    Q->>A: ...batches, then Finish
    A->>A: build_bundle (complete buckets only,<br/>skip a sparse start before traffic is live)
    A-->>M: Bundle (validated by Bundle::new)
    M->>X: write_bundle(path)
    X->>X: write path.tmp, then rename over path
    U->>M: a second Ctrl-C or SIGTERM at any time: exit(130), no file
```

### 3.5 How the files depend on each other

```mermaid
flowchart TD
    main["main.rs<br/>CLI, signals, attach, anyhow"] --> server
    main --> export
    main --> config
    main --> mcp["mcp.rs<br/>MCP server over stdio"]
    server --> flags["flags.rs<br/>flag file -> change events (pure)"]
    server --> export
    server["server.rs<br/>HTTP + channel + aggregator task"] --> otlp
    server --> aggregate
    server --> config
    otlp["otlp.rs<br/>bytes -> Observation (pure)"] --> aggregate
    aggregate["aggregate.rs<br/>statistics (pure, no clock)"] --> config
    aggregate --> export
    export["export.rs<br/>writes bundles (export, snapshot)"]
    config["config.rs<br/>every cap in one place"]
    aggregate --> core
    export --> core
    flags --> aggregate
    flags --> core
    mcp --> core
    core[("autopsy-core<br/>Bundle, RedStats, ChangeEvent<br/>(pure, also in the browser)")]
```

Arrows point from "uses" to "is used". `aggregate.rs` imports `ExportError`
from `export.rs` only because the error type lives with export; no file I/O
happens in `aggregate.rs`.

### 3.6 Deploys from `service.version` (spec 08, DEP)
`service.version` is a *resource attribute*: a label the OpenTelemetry SDK puts
once on everything a service instance sends, next to `service.name`. When it
changes, the service was deployed.
- `otlp.rs` reads it per `ResourceSpans`. A non-empty string of at most 32 bytes
  becomes `Observation::version`; a longer one is ignored and counted in
  `versions_too_long` (the span itself is kept).
- `aggregate.rs` keeps `versions: service -> version -> earliest end time`.
  Earliest, because a minimum does not depend on the order in which spans arrive:
  a late span of the old version cannot look like a rollback.
- `build_bundle` sorts each service's versions by (earliest time, version text).
  The first is the version already running when the recording began, so it is no
  change. Each later one becomes `dep-<n>`: `kind: deploy`, `source: trace_version`,
  description `"<service>: <previous> -> <this>"`, numbered in (time, service,
  version) order. They only fill the room left under the bundle's 1000 changes;
  the latest ones are dropped first and `deploys_dropped` says how many.
- `POST /changes` refuses ids starting with `dep-` and `source: trace_version`
  with 400, so recorded and derived changes can never share an id.
- The analysis ranks a derived deploy exactly like any other change on its
  service: it never looks at `kind` or `source` when scoring.
- Not detected: rollbacks (a version going back), and two versions that first
  appear in the same second are ordered by their text, not by meaning.

### 3.7 Flag watcher and snapshots (spec 08)
- **Flag watcher** (`record --flags FILE [--flag-services FILE]`). Every second the
  server reads the flagd-format file (at most 1 MiB, 1000 flags, keys up to 100 bytes),
  and `flags.rs` compares it with the last good copy. Each flag whose setting changed
  becomes a `feature_flag` change with `source: flag_watcher`, the services from the
  flag-services map, and `reverts` pointing at the earlier change it undoes. A file that
  cannot be read or parsed is counted in `flag_read_errors` and tried again next tick (an editor may be halfway
  through writing it). At startup an unreadable flag file or map stops the recorder.
  `--flag-services` needs `--flags`.
- **Snapshot** (`POST /snapshot`, `application/json`, body ignored). Writes the bundle
  as it stands to `<out stem>.snapshot-<secs>-<n>.autopsy` and keeps recording. A request
  never supplies a path. At most 50 per run; over that, while another snapshot is being
  written, or when nothing has been recorded yet, the answer is 409. A full queue gives 503.

### 3.8 The callers' view (spec 13)
From traces alone, "a service went quiet" and "its telemetry went quiet" look the same.
The callers can tell them apart: their own CLIENT spans keep arriving.
- A CLIENT span whose `server.address` names a recorded service is stored in
  `client_calls[(bucket, caller -> callee)]` as count and errors. It is never added to
  the caller's or the callee's own statistics.
- The key set shares the edge cap (256); further pairs are counted in `client_calls_cap`.
- The engine calls a quiet service a **telemetry dropout** when its callers made at least
  20 such calls in the normal period, their call rate after the onset (calls per 10 s) stays
  at least half the normal rate, and their errors are less than 15 points above normal.

## 4. File map: where each piece lives and why

| File | Holds | Why it is its own file | Depends on |
|---|---|---|---|
| [config.rs](../crates/autopsy-recorder/src/config.rs) | `Limits` (every cap), `Config`, startup checks | Defaults and bounds are one readable table; startup refuses a setting that could never export | core limits |
| [otlp.rs](../crates/autopsy-recorder/src/otlp.rs) | `decode_request`, `to_observations`, `ConvertCounts` | Pure function of bytes; testable with hand-built protobuf, no HTTP | `Observation` |
| [aggregate.rs](../crates/autopsy-recorder/src/aggregate.rs) | `Observation`, `Aggregator`, `Stats`, `ChangeDraft`, `build_bundle` | The attribution input. Pure and synchronous so proptest can hammer it | core, config |
| [server.rs](../crates/autopsy-recorder/src/server.rs) | routes, handlers, `Msg`, `AppState`, `run_aggregator`, `spawn_recorder` | The only async/HTTP glue; everything clever lives elsewhere | aggregate, otlp |
| [export.rs](../crates/autopsy-recorder/src/export.rs) | `ExportError`, `write_bundle` | Writes bundles (export and snapshots), via a temporary file and a rename | core |
| [flags.rs](../crates/autopsy-recorder/src/flags.rs) | flag file parsing, `diff`, change drafts with revert links | Pure: two file contents in, change drafts out; the server does the reading | aggregate |
| [mcp.rs](../crates/autopsy-recorder/src/mcp.rs) | the MCP server: read-only tools and the `write_postmortem` prompt over stdio | Its own protocol, no HTTP; tested with in-memory input and output | core |
| [main.rs](../crates/autopsy-recorder/src/main.rs) | argument parsing, signals, `attach`, `anyhow` | Glue; `anyhow` is allowed only here (tech rule 2). Also reads the flag-services file and writes `attach`'s output | all |
| [lib.rs](../crates/autopsy-recorder/src/lib.rs) | module list | Makes the crate testable from `tests/` and from examples | |
| [tests/server.rs](../crates/autopsy-recorder/tests/server.rs) | HTTP behaviour via `Router::oneshot` | No socket needed: a `Router` is a function request -> response | |
| [tests/replay_synth.rs](../crates/autopsy-recorder/tests/replay_synth.rs) | end-to-end over real TCP | Proves the whole pipe without Docker | |
| [tests/common/](../crates/autopsy-recorder/tests/common/mod.rs) | OTLP builders, tiny HTTP client, span expander | Shared by tests and the example (`#[path]` include) | |
| [tests/deploys.rs](../crates/autopsy-recorder/tests/deploys.rs) | deploys derived from `service.version`, end to end | The DEP rules through the real export | |
| [tests/cli_markdown.rs](../crates/autopsy-recorder/tests/cli_markdown.rs) | `analyze --markdown` output against the golden file | The command line prints the same bytes as the engine | |
| [examples/replay_synth.rs](../crates/autopsy-recorder/examples/replay_synth.rs) | send a synthetic incident to a RUNNING recorder | Manual end-to-end with the real binary and real clock | |
| [examples/span_dump.rs](../crates/autopsy-recorder/examples/span_dump.rs) | print raw spans as they arrive | How the Kafka link-versus-parent question was answered on the real demo | |

Why the split follows one rule: **pure code in the middle, effects at the
edges.** `otlp`, `aggregate` and `config` have no sockets, files or clock, so
they are tested directly and exhaustively (so is `flags`). `server`, `export` and
`main` are thin; they are the only files that touch sockets or files.
That is the same rule `autopsy-core` follows (tech rule 1), applied to the recorder.

Changes made outside this crate (small, additive, all existing tests still pass):
- [`ChangeEvent::validate`](../crates/autopsy-core/src/change.rs): the per-change rules, extracted from `Bundle::new` so `POST /changes` can refuse a bad change at once. `Bundle::new` now calls it too, so there is one copy of the rules.
- [`LogHistogram::buckets`](../crates/autopsy-core/src/histogram.rs): read-only iterator over non-empty ranges. Only the test replay uses it.

## 5. Decisions and reasons

| Decision | Alternatives | Why this one | What breaks if done naively |
|---|---|---|---|
| Bounded channel, `try_send`, 503 + `Retry-After` | unbounded channel; `send().await` | Overload becomes a signal to the sender, memory stays bounded | Memory grows until the process is killed; or all handlers hang |
| One aggregator task owns all state | `Arc<Mutex<..>>` shared by handlers | No locks, no contention, easy to test as a plain struct | Lock held across `.await`, or many threads fighting over one map |
| Count SERVER and CONSUMER spans only; keep CLIENT spans that name a callee separately as the callers' view (spec 13) | count every span | A call is two spans (client and server); this counts it once, and the callers' view stays apart | Every call counted twice, error rates wrong |
| A CONSUMER's producer link wins over its local parent | parent first | Kafka consumers have a local parent in their own trace; parent first gave no checkout -> consumer edge | Every message edge is missing |
| Orphan table for children that arrive before their parent | drop such children; require ordered input | Result independent of arrival order (A1) | Edges depend on which process exported first |
| Bucket by span END time | start time | A slow failing request belongs to when it failed | Errors appear before the incident starts |
| Exemplars = the 3 smallest error trace ids | first 3 seen | Same answer in any order (A6) | Two exports of the same data differ |
| Range check: end <= now + 60 s, and not older than retention | trust sender clocks | One sender with a wrong clock cannot erase everyone's history | A clock a day ahead evicts the whole hour |
| Retention measured from the newest accepted span | from the wall clock | Replays and tests do not depend on the clock | Flaky tests; replayed old data is dropped |
| Aggregator never reads the clock; `now` is an argument | `SystemTime::now()` inside | Deterministic tests; same rule as core | Tests that pass or fail by time of day |
| Duplicate spans (same trace + span id) dropped and counted | count again | A client that missed our 200 resends the batch (at-least-once) | Every retried batch doubles its counts |
| Hand-written bounded gunzip (`take(limit + 1)`) | `tower-http` decompression layer | The bound is explicit, testable (gzip bomb test) | A 10 KB file inflates to gigabytes |
| Handlers decode and convert inline | worker pool | Milliseconds per request at demo load; fewer moving parts | (At 100k spans/s this stalls the runtime; noted, not built) |
| `POST /changes` needs `application/json` | accept any type | A web page cannot send that type cross-site without permission, so it cannot forge changes | A malicious page in your browser posts fake deploys to `localhost` |
| `/changes` waits up to 2 s for the aggregator's verdict | check only in the handler | The `reverts` rules need the list of earlier changes, which only the aggregator owns | A bad revert is accepted now and fails at export time, after an hour of recording |
| `/status` reads a `watch` snapshot | atomics for everything; query through the channel | Read-only, never blocks, never takes the queue's room | A status request competes with real data |
| Export = complete buckets only, up to but excluding the newest | include it | The newest bucket is still filling: half a bucket looks like a traffic drop | The analysis sees a fake dip at the end |
| Write `path.tmp`, then rename | write in place | Rename is atomic on one file system | A crash leaves a half-written `.autopsy` |
| Startup refuses settings that cannot export (`retained x services` over 100 000) | find out at export | An hour of recording must not end in a failed export | Lost recording |
| Orphans stored by arrival number (`BTreeMap<u64, ..>`) plus lookup by parent | FIFO queue of keys | Evicting the oldest never leaves stale queue entries (a stale-entry queue can grow without bound) | A memory leak that only shows under traffic |
| Test clock is an injected `Arc<dyn Fn() -> i64>` | `SystemTime` everywhere | Tests choose "now" | Time-dependent tests |

Deviations from [design.md](../.kiro/specs/05-otlp-receiver/design.md) are
listed at the end of [tasks.md](../.kiro/specs/05-otlp-receiver/tasks.md).

## 6. Bounded memory: every structure, its cap, and its eviction rule

| Structure | Default cap | When full | Counter |
|---|---|---|---|
| Channel of batches | 32 | HTTP 503 + `Retry-After` | `rejected_overload` |
| Request body (as sent) | 4 MiB | 413 | `rejected_too_large` |
| Request body (after gunzip) | 8 MiB | 413, decoder stops at the limit | `rejected_too_large` |
| `/changes` body | 64 KiB | 413 | `rejected_too_large` |
| Distinct services | 64 | new services' spans dropped | `spans_service_cap` |
| Distinct edges | 256 | new edges not recorded | `edges_cap` |
| Caller-side call pairs (spec 13) | 256 (the edge cap) | new pairs not recorded | `client_calls_cap` |
| Retained buckets | 360 (1 hour) | oldest bucket removed with its series, edges, exemplars | none (by design) |
| Span index | 200 000 | oldest entry removed first | none (the child waits as an orphan) |
| Orphans | 50 000 | oldest expires | `orphans_expired` |
| Change events | 1 000 | `POST /changes` gets 409 | `rejected_bad_request` |
| Exemplar trace ids | 3 per service and bucket | keep the smallest | none |
| Versions per service (`service.version`) | 16 (x 64 services = 1024 entries of at most 32 bytes) | further versions ignored, spans still counted | `versions_cap` |
| Derived deploy changes | the room left under 1000 changes | the latest are left out of the export | `deploys_dropped` (current value, not a running total) |
| Snapshot files | 50 per run | 409 | `rejected_bad_request` |
| Flag file | 1 MiB, 1000 flags, keys up to 100 bytes | the file is refused this tick and read again next tick | `flag_read_errors` |

Measured once (release build, the `complex` incident, 74 087 spans): resident
memory 2.7 MB idle, 20.5 MB after. The design estimate was about 20 MB at demo
scale. The worst case with every cap full is much larger; startup validation
only guarantees the export fits in a bundle.

## 7. Tests and what each proves

Properties and where they are tested. A1 to A7, P5 to P7 and the live start are proptests in
[aggregate.rs](../crates/autopsy-recorder/src/aggregate.rs); P3 is a proptest in
[flags.rs](../crates/autopsy-recorder/src/flags.rs). P1, P2 and P4 (from spec 08) are covered
by example tests only: P1 in [tests/server.rs](../crates/autopsy-recorder/tests/server.rs),
P2 (partly) and P4 in `flags.rs`.

| # | Property | Catches |
|---|---|---|
| A1 | Any shuffle and any batch split gives an equal `Bundle` | Order-dependent edges (the parent/child race) |
| A2 | `counted + lookup_only + out_of_range + service_cap + name_too_long + duplicate == offered` | A span vanishing without a counter |
| A3 | Hostile input (extreme times, long names, ids) exports a decodable bundle or says "nothing" | Panics, overflow, invalid exports |
| A4 | After any input, every structure is at or under its cap | Memory leaks (including the orphan bookkeeping) |
| A5 | Exported count and errors per (service, bucket) equal the generator's tally | Lost or double-counted spans |
| A6 | Exemplars are the 3 smallest error trace ids, any order | Order-dependent exemplars |
| A7 | An edge exists exactly when a counted child's parent is in another service | Missing, extra or double edges |
| P1 | Spans A, a snapshot, then spans B in later buckets: every snapshot entry equals the same entry in the final bundle (example test) | A snapshot that changes or loses data |
| P2 | `diff(s, s)` is empty, and applying `diff(a, b)` to `a` gives `b` (only the first half has an example test) | Missed or invented flag edits |
| P3 | For any sequence of flag files, every `reverts` points to an earlier change of the same flag that started from this change's target; nothing is undone twice; the changes pass `Bundle::new` (proptest) | Revert links the bundle rejects at export |
| P4 | The same flag setting with its keys shuffled gives the same canonical text (example tests) | Fake "targeting changed" edits from key order |
| P5 | Shuffling and re-batching spans that carry versions gives the same derived deploys (A1 also covers it: its spans now carry versions) | Arrival-order bugs |
| P6 | Recorded plus derived changes never pass 1000; 128-byte names and any Unicode versions still export and decode | An export that fails after an hour of recording |
| P7 | One version per service gives no deploy; the earliest version is never a change; every other version is one deploy at its earliest time | False deploys |
| Live start | Any order and batching of the same spans gives the same recording start (the sparse stretch before traffic is live is left out in every case; spec 09) | A start that depends on arrival order |

Mutation checks done by hand (copy the file, break one thing, run, restore):
1. Disabled the edge recording for resolved orphans: 4 tests failed (A1, A7 and two examples).
2. Changed "keep the 3 smallest trace ids" to "keep the 3 largest": **no test failed at first.** The generator rarely produced more than 3 error traces in one cell. Fixed by shrinking the generator's bucket range, raising trace variety, and adding an explicit example test. Now 2 tests catch it.

Example tests: gzip bomb to 413 (10 MB of zeros, about 10 KB on the wire), wrong
content type to 415, garbage to 400, queue full gives exactly `[200, 200, 503,
503, 503]` with `Retry-After: 1`, closed queue gives 500, `/changes` refuses the
three types a plain HTML form can send, the change cap gives 409, `finish`
drains the queue.

End to end ([replay_synth.rs](../crates/autopsy-recorder/tests/replay_synth.rs)):
a synthetic incident is expanded back into spans, sent over a real TCP socket
by 8 concurrent senders (so arrival order is random and the queue really fills:
in the runs observed, about 100 to 250 requests got 503 and were retried; the test prints
the count but does not assert it), recorded, exported. For five
scenarios the test checks that the recording has:
- the same series counts and error counts per (service, bucket),
- the same edge counts,
- the same change events with their revert links,
- an analysis report **identical** to the original's (except the example trace ids, which the replay invents).

The replay is approximate in one honest way: latencies are histogram midpoints,
and every span of a bucket shares one trace id. It does not prove behaviour on real traces. That is what the
OpenTelemetry Demo recording is for.

## 8. Run it

```bash
# 1. record (terminal 1)
cargo run -p autopsy-recorder -- record --out incident.autopsy
# 2. send a synthetic incident to it (terminal 2), or point a collector at :4318
cargo run -p autopsy-recorder --example replay_synth -- --scenario complex
# record a change by hand
curl -X POST localhost:4318/changes -H 'content-type: application/json' \
  -d '{"services":["payment"],"kind":"feature_flag","description":"paymentFailure: off -> on"}'
# look at counters
curl localhost:4318/status
# a bundle without stopping
curl -X POST localhost:4318/snapshot -H 'content-type: application/json' -d '{}'
# 3. Ctrl-C (or SIGTERM) in terminal 1 writes incident.autopsy; then
cargo run -p autopsy-recorder -- analyze incident.autopsy
```

Options: `--listen ADDR` (default `127.0.0.1:4318`), `--out FILE`, `--queue N`
(default 32), `--retain-buckets N` (default 360), `--flags FILE` (watch a flagd flag file),
`--flag-services FILE` (which services each flag affects; needs `--flags`). Binding to a non-loopback
address prints a warning: there is no authentication. On a loopback address the recorder also answers 403 to any request whose `Host` header is not `localhost`, `127.0.0.1`, `[::1]` or `host.docker.internal` (DNS rebinding; see `SECURITY.md`).

Quality gates (all green when this page was written): `cargo fmt --check`,
`cargo clippy --workspace --all-targets --all-features -- -D warnings`,
`cargo test --workspace --all-features`, `cargo check -p autopsy-core --target wasm32-unknown-unknown`.

## 9. Limits and open questions

Honest limits (also in the README):
1. Protobuf only. The Collector sends protobuf by default; JSON senders get 415.
2. A service with only INTERNAL or CLIENT spans has no statistics of its own. Checked on
   the demo: every backend service sends SERVER or CONSUMER spans; only the browser and the
   load generator are client-only (`otel-demo-config/README.md`). Its callers' view (3.8)
   still shows calls to it.
3. `200` means queued. A crash loses the queue and memory: a flight recorder, not a database.
4. The analysis treats the first 10 buckets (100 s) of the window as normal. Record healthy traffic for at least that long, and keep retention long enough.
5. Edges rely on parent ids. Lost parents (sampling, broken propagation) give no edge.
6. Retry duplicates are dropped only while the span is still in the 200 000-entry index.
7. Spans older than the retention window or more than 60 s in the future are dropped.

Questions from design.md, and what the real recordings answered (`otel-demo-config/README.md`):
1. Does every OTel Demo service emit SERVER or CONSUMER spans? Yes, every backend service;
   Kafka consumers need the producer link (3.3).
2. Is the 60 s future slack right for Docker clock drift? No problem seen; not measured.
3. Is one hour of retention enough, and is the memory near the estimate? Open.
4. Can the demo's collector reach `127.0.0.1:4318` on the Mac through `host.docker.internal`?
   Yes, Docker Desktop forwards it to a loopback-only listener. Linux is untested and may need
   `--listen 0.0.0.0:4318` and the warning that comes with it.

