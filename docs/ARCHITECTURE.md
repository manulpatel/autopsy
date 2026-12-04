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
service and bucket. Since spec 13 it also keeps the callers' view: CLIENT spans that name
their target (`server.address`), counted per caller and callee per bucket, so a callee whose
own telemetry stops can be told apart from a callee that stopped serving.

| Bound | Default | When full |
|---|---|---|
| Queue between HTTP and aggregator | 32 batches | 503 with `Retry-After` |
| Request body / after gunzip | 4 MiB / 8 MiB | 413 |
| Services / call edges | 64 / 256 | counted and dropped |
| Caller-side call pairs (spec 13) | 256 (the edge cap) | counted (`client_calls_cap`) and dropped |
| Buckets kept | 360 (1 hour) | oldest evicted |
| Span index (to find a span's parent) | 200,000 spans | oldest evicted |
| Spans waiting for their parent | 50,000 | oldest expire, counted |
| Changes | 1,000 | recorded changes first; derived deploys fill the rest |
| Versions per service | 16 | counted, ignored |

Measured: the 8-service synthetic sample (15 minutes) is 40 KB on disk, the 10- and
11-service samples 64 to 77 KB, the real OpenTelemetry Demo sample (17 services) 91 KB, and
the 10-minute recordings of the final evaluation batch 45 to 284 KB. The recorder used at
most 50 MiB of memory under a synthetic flood of about 20,700 counted server spans a second,
measured once (`docs/EVALUATION.md`).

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
  enough (`crates/autopsy-core/src/analysis.rs`; specs 03, 09, 10, 12, 13). Every threshold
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

## Detailed limits
Ranking is a hypothesis with evidence, not proof of cause. "Rule out" re-ranks
the other suspects; it does not simulate a world without that change. The engine
checks each claim's structured assertion. A separate wording check compares the sentence with that assertion, but only for numbers, times and names.
The wording check does not catch a wrong direction ("errors fell" next to a rising number),
negation ("did not fail") or vague sentences, and one right figure next to a wrong one still passes.
It reads UTC clock times only.

### The Markdown export
- Escaping targets GFM, the common Markdown dialect with tables and bare-URL autolinks. Other renderers have their own extras (wiki macros, `{{...}}` templates, `:emoji:`), which are not escaped.
- Text from the bundle is shown escaped, so raw Markdown reads less nicely (`per\_mille`, `off -&gt; on`); the rendered page shows the original characters.
- Long sections are capped (100 affected services, 200 timeline events, 100 claims, 50 evidence rows) with a line saying how many were left out.

### The several-culprit analysis
- A culprit hidden behind a victim is not found: a service only counts as a fault site when none of the services it calls is broken too.
- Steps use the error rate only. A latency-only fault has a site but no steps.
- Ramps, and jumps smaller than 10 percentage points, are not found as steps.
- Two changes that land in the same window can be blamed for a joint step; the engine lists both and does not split it.
- Interaction effects (two changes that only break things together) are not modelled.
- The thresholds were first tuned on synthetic incidents, then checked on real recordings of the OpenTelemetry Demo. On those, partial faults were missed by the 15-point error rule; a second rule (spec 10: 5 points over 90 s, beats chance) finds them from 5 points up, but the demo's `cartFailure`, which fails about 2 to 6% of cart's requests, is still missed; slow tails need about 3 minutes of evidence; a fault inside a service that emits no spans (the demo's image provider) is invisible. Precision is the weak point: 38 false fault sites over 22 recordings at 400 users (`docs/EVALUATION.md`).
- Revert evidence can be a coincidence: the service may have recovered for another reason at the same moment. It raises a suspect, it does not prove it.

### The recorder
- OTLP over HTTP with protobuf only (JSON senders get 415). Traces only; metrics and logs are not ingested.
- Only SERVER and CONSUMER spans count toward a service's own statistics. CLIENT spans that name their target are kept only as the callers' view of that target (spec 13), to tell a telemetry dropout from an outage. A service that emits only INTERNAL or CLIENT spans has no statistics of its own.
- `200` means queued, not counted. A crash loses what is in the queue and in memory.
- No authentication. It listens on `127.0.0.1` by default and warns on any other address. On a loopback address it also refuses requests whose `Host` header is not a local name (DNS rebinding). See `SECURITY.md`.
- The analysis treats the first 100 seconds of the window as normal, so record healthy traffic for at least that long before the incident.
- Edges need parent span ids. Spans that lose their parent (sampling, broken propagation) give no edge.
- Deploys are found from `service.version` only. A service that does not set it, or a deploy that keeps the same version text, is not seen. Rollbacks (a service going back to an older version) are not detected. At most 16 versions per service are remembered, and versions longer than 32 bytes are ignored (both are counted in `GET /status`).
- Load measured on one laptop (Docker VM, 12 GB): up to 1000 simulated users (177 requests a second) with no refusal; the demo, not the recorder, saturated first. A synthetic flood reached about 20,700 counted spans a second with no refusal and at most 50 MiB of memory; the generator saturated first, so that is a lower bound, measured once.
