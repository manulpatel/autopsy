# Architecture: how Autopsy is built, what it costs, where it breaks

## The pieces
```
services --OTLP/HTTP--> collector --copy--> autopsy-recorder (Rust, one binary)
                                              | receiver: size check -> gunzip -> decode -> convert
                                              | bounded queue (32 batches), full = 503 + Retry-After
                                              | aggregator: 10 s RED stats per service and call edge
                                              | flag watcher, deploys from service.version, /changes
                                              v
                                         incident.autopsy  (gzip JSON, versioned, validated)
                                              |
           autopsy-core (pure Rust) ---------+--------- same code compiled to WebAssembly
           analyze: baseline, detection, fault sites, ranking, steps, reverts
           claims: check each AI claim against the bundle
           markdown: the incident as a postmortem document
                                              |
             CLI (analyze, --markdown)    MCP server (AI agent)    static web viewer
```
- **autopsy-core** has no clock, no files, no network and no threads. Time is always a
  value passed in. That is why the browser and the command line give the same answer:
  it is the same code.
- **autopsy-recorder** is the only part that does I/O: an axum HTTP server, a tokio
  task that owns all state, and the exporters (file, snapshot).
- **autopsy-wasm** is a thin wrapper: bytes or text in, JSON text out.
- **web/** is a static React site. It works with the network off once loaded: fonts
  and images are bundled, and every chart (the spectrogram, the service map, the
  error-rate bars) is drawn from the bundle and the report in the browser.

## What it keeps, and what that costs
Autopsy stores aggregates, not spans. Per service and per call edge, per 10 s bucket:
request count, error count, and a latency histogram (496 log-spaced buckets, each at
most 12.5% wide, merged by adding counts). Plus up to 3 example failed trace ids per
service and bucket.

| Bound | Default | When full |
|---|---|---|
| Queue between HTTP and aggregator | 32 batches | 503 with `Retry-After` |
| Request body / after gunzip | 4 MiB / 8 MiB | 413 |
| Services / call edges | 64 / 256 | counted and dropped |
| Buckets kept | 360 (1 hour) | oldest evicted |
| Span index (to find a span's parent) | 200,000 spans | oldest evicted |
| Spans waiting for their parent | 50,000 | oldest expire, counted |
| Changes | 1,000 | recorded changes first; derived deploys fill the rest |
| Versions per service | 16 | counted, ignored |

Measured: an 8-service, 1-hour-class incident is 40 to 80 KB on disk. The recorder used
at most 50 MiB of memory under a synthetic flood of about 20,700 counted server spans a
second (`docs/EVALUATION.md`).

## What breaks at 100,000 spans a second
Not measured; reasoned from the design.
1. **The single aggregator task.** All state lives in one task so no lock is needed and
   results are deterministic. One core does every insert. At some rate the queue fills
   and the receiver answers 503. That is the intended failure: senders back off, memory
   stays bounded, nothing is silently lost. Scaling past it means sharding by service
   (each shard owns its services' series) and merging at export; histograms merge by
   addition, so the merge is exact.
2. **The span index.** Edges need each span's parent. At 100,000 spans a second the
   200,000-span index covers 2 seconds; a parent that arrives later than that is missed
   and its edge is lost (counted as an expired orphan). Edges, not service stats,
   degrade first. A larger index costs about 50 bytes per span.
3. **Decoding on the HTTP side.** Gunzip and protobuf decode run in the request
   handler. At high rates that competes with the aggregator for CPU. Moving them to
   a bounded blocking pool is the next step.
4. **What does NOT break:** the bundle size. It grows with services, edges and time,
   not with traffic. A busier system makes bigger counts, not more entries.

## Why the analysis is simple, deterministic rules
- **Determinism.** Every output is sorted; no hash-map order reaches a result. The same
  bundle gives the same report on every machine, which is what makes a claim check
  meaningful.
- **Baseline and persistence, not machine learning.** A service is anomalous when its
  error rate, median or tail latency, or traffic leaves its own normal range for long
  enough (`crates/autopsy-core/src/analysis.rs`; specs 03, 09, 10, 12). Every threshold
  is a named constant with the measurement that set it.
- **Fault sites, then suspects.** A fault site is an anomalous service none of whose
  callees broke too (a quiet service is judged by what is upstream of it, spec 12).
  Each site's suspects are the changes on that service before its onset, scored by
  closeness in time (half score at 60 s). Undone changes get revert evidence: did the
  error rate go back down?

### Not adopted, and why
| Idea | Why not |
|---|---|
| PageRank-style random walks on the call graph | Ranks "important" services, not "broke first"; the result is hard to explain as evidence |
| Causal discovery (learning a causal graph from the data) | Needs much more data than one incident and gives results nobody can check by hand |
| Tail sampling and keeping whole traces | Memory grows with traffic; the aggregate answers the question asked |
| An LLM ranking the suspects | The ranking must be checkable; the AI writes claims, the engine checks them |

## The AI layer
An agent (Kiro) talks to `autopsy-recorder mcp --bundle FILE` over stdio. The tools are
read-only views of the engine's report. The agent writes the postmortem as structured
claims (`fault_site`, `top_change`, `error_rate`, ...). The engine checks each claim
against the bundle (supported, contradicted, unverifiable) and, separately, whether the
sentence says what its claim says. The postmortem can be stored in the bundle
(`attach`), and the static site re-checks it in the browser. The AI never decides the
ranking and never counts as evidence by itself.

## Limits that come from the design
- Traces only. Memory leaks, CPU burn and slow static files (a service with no spans)
  are weak or invisible.
- The first part of a recording is taken as normal. A recording that starts during an
  incident has a wrong baseline.
- Attribution is a ranked hypothesis with evidence. "Exclude this change" re-ranks the
  others; it does not simulate a world without the change.
