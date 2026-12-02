# How often is Autopsy right? An evaluation on a real system

Autopsy was run against the [OpenTelemetry Demo](https://github.com/open-telemetry/opentelemetry-demo),
an online shop of about 20 services, with faults injected through the demo's own
feature flags. This page reports what it got right and what it got wrong, misses included.

## Method
- **Recording:** one extra exporter in the demo's OpenTelemetry Collector sends a copy
  of every trace to `autopsy-recorder` (`otel-demo-config/`). The demo itself is not
  changed, apart from more memory for a few containers (`compose.autopsy.yaml`, each
  change explained there).
- **Changes:** the recorder's flag watcher reads the demo's flag file and records each
  flip by itself. Nobody types the change in.
- **Scenarios:** 28, in `scripts/scenarios.json`: single faults, faults in stages, a
  flapping fault, faults that overlap, decoy changes, a wrong fix, a traffic surge, slow
  faults, a silent Kafka consumer, a privacy check, and two known blind spots.
- **Answers written first:** each scenario's expected answer (incident or not, which
  services broke on their own, which change is the top suspect, whether the undo
  worked) was committed before any run, and not edited afterwards.
- **Runner:** `scripts/run-scenario.mjs` resets the flags, starts a fresh recorder, waits
  for live traffic, flips flags at fixed seconds, stops the recorder, analyses the file
  and compares with the answer. A recording with a gap in traffic or a flag flipped
  more than 5 s late is marked INVALID and not scored.
- **Load:** 100 simulated users (about 20 requests a second) and 400 users (about 86).
- **Data discipline:** the engine change of spec 10 was tuned only on the 100-user
  recordings and scored once on the 400-user recordings.

## Results
A "fault site" is a service that broke on its own (not just because something it calls
broke). Counts are over the valid recordings: 26 at 100 users, 26 at 400 users.

| Data | Engine | Real fault sites found | False fault sites |
|---|---|---|---|
| 100 users | before spec 10 | 9 of 29 | 28 |
| 100 users | after spec 10 | 17 of 29 | 24 |
| 400 users (not used for tuning) | before spec 10 | 14 of 31 | 54 |
| 400 users (not used for tuning) | after spec 10 | 21 of 31 | 53 |
| 100 users | after spec 12 | 17 of 29 | 16 |
| 400 users (not used for tuning) | after spec 12 | 21 of 31 | 38 |

Spec 10 finds partial faults (5 points over 90 s instead of 15 points). Spec 12 stops
blaming services that went quiet only because the work upstream of them stopped.

Per scenario, with the engine that recorded them (before spec 10), all checks
(incident, sites, top change, revert evidence, flag watcher):
`99 of 153` checks at 100 users, `97 of 153` at 400 users. The full table is produced
by the runner in each batch's `summary.md`.

### What works
- **The base case and its variants:** payment failing 50%, in stages, flapping on and
  off, behind a decoy change, during a traffic surge, with a wrong fix in between: the
  fault site, the top suspect and the revert evidence are right.
- **Flag watcher:** every flip in every scenario was recorded by itself, with the
  right undo links.
- **Privacy:** with the demo writing raw card numbers into spans, no card number or
  email reached a bundle.
- **No false incident** on the healthy control recording.

### What does not work (yet)
- **Precision.** Still 38 false fault sites at 400 users. After spec 12 most are
  latency: services whose timings shift a little across the whole system (email,
  checkout, product-catalog), and `ad` slowing down after the "harmless" decoy flag
  `adManualGc`, which forces garbage collection and so is probably a real, small effect
  that the answer key did not expect (to verify).
- **Kafka edges (fixed after these batches).** In all the recordings above no edge from
  checkout to its Kafka consumers exists: the consumers' spans have a local parent, and
  the recorder used it instead of the link to the producer. Fixed on 2026-12-02 (a
  2-minute live recording then had 294 and 298 such calls). The batches were recorded
  before the fix; spec 12 handles the missing edges in the engine.
- **Partial faults under 5 points.** The demo's `cartFailure` at 10% fails about 2 to
  6% of cart's requests; still missed. Spec 10 brought the bar from 15 points to 5.
- **Slow tails.** Shipping answering some requests 5 s late (its 95th percentile went
  from 1.3 ms to 4.7 s) is not found: the tail rule needs about 3 minutes of evidence
  and is deliberately the slowest to react.
- **Blind spots of traces:** the image provider emits no spans and no recorded call
  reaches it, and with browser users switched off no span waits for an image: during
  the slow-image fault the proxy's 95th percentile even fell (13.3 ms to 11.3 ms). A
  slow image is invisible to server-side traces; a memory leak in `email` and CPU burn in `ad` barely change span timings.
  These need metrics, which Autopsy does not ingest.

- **A telemetry dropout looks like an outage.** In an earlier real recording (since replaced
  in the viewer by a clean one), `quote` is reported as broken first, 3.5 minutes before the payment
  fault: its spans stopped reaching the recorder (126 requests before, 1 after), while
  its own log shows it kept answering every request. From traces alone, "the service went
  quiet" and "its telemetry went quiet" look the same. Telling them apart needs the
  caller's view. Spec 13 now records it: the callers' own client spans, counted per
  caller and callee. Live test (2026-12-02): `product-catalog`'s telemetry was pointed at
  a dead address while it kept serving. Its own spans went to zero; its callers still
  saw 784 calls per 10 s (772 before), 0.8% failing. The engine reported "telemetry
  dropout" and no incident.

- **The callers' view needs enough calls.** Telling a dropout from an outage (spec 13)
  needs at least 20 caller-side calls in the normal period and a steady rate. `quote`,
  the original case, has one caller (`shipping`) that calls it in bursts minutes apart,
  so it cannot be judged either way and keeps being reported from its own spans. In one
  recording its caller-side calls were also missing for the whole normal period; the
  cause is not known (to verify with a live rerun).

## Final batch (all fixes), and what went wrong with it
The 28 scenarios were run once more at 400 users with the current recorder and engine
(`full-7`, 14:30 to 19:57). 22 recordings were valid. The same 22 recordings, scored
with each version of the engine, against the answers written before the first run:

| Engine | Real fault sites found | False fault sites |
|---|---|---|
| before spec 10 (15-point error rule only) | 16 of 27 | 42 |
| + spec 10 (partial faults) | 20 of 27 | 42 |
| + spec 12 (quiet consequences) | 20 of 27 | 40 |
| + spec 13 and the Kafka edge fix (current) | 20 of 27 | 38 |

Honest reading: partial-fault detection is the big gain (+4 sites, no new false ones).
Specs 12 and 13 trim false sites by 4 here, less than on the earlier sets, because the
remaining false sites are mostly small latency shifts in services that share a busy
system (email, cart, product-catalog, ad), which none of the rules address.

Six recordings are INVALID and not scored: no-fault, slow-shipping, flapping,
kafka-dead, catalog-cascade, kafka-throttle. Causes: a gap in traffic (3), a flag
change that ran minutes late (2: 379 s and 364 s), and 20 s without traffic once. The
first scenario of every batch so far (no-fault) had a 60 to 90 s gap at its start; the
cause is not found. Most of the others coincide with my own builds, browser checks and
model sessions on the same laptop while the batch ran, and with one shop outage
(17:27, recovered by the runner's wait). That is a likely cause, not a proven one. The
runner did its job: it refused to score them.

**A contamination effect, found because Kafka edges now exist.** After `kafka-throttle`
(the consumer takes 3 s a message), the consumers catch up on a backlog: the edge
checkout to the Kafka consumers carried 62,709 calls in that recording, then 253,436 in
the next one (`email-leak`) and 611,701 in `image-slow`, against about 4,000 in a
normal recording. Scenarios that run after it are not clean. The runner should wait for
the consumers to drain, or run `kafka-throttle` last.

### The rerun on a quiet machine (`full-8`)
The six invalid scenarios were rerun alone (no builds, no browsers), behind a throwaway
`smoke` scenario. All six came out valid; only `smoke` itself was invalid, with the same
90 s gap at its start that `no-fault` had in every earlier batch. So the first scenario
after a batch starts has a startup gap, and a throwaway first scenario absorbs it.
Real fault sites: 3 of 4 found (the missed one is `kafka-throttle`'s slow consumer);
21 false sites over the 6 recordings.

**The control is not clean at 400 users.** `no-fault` (nothing changed) reports four
latency fault sites: accounting, cart, email, product-catalog. In that recording the
traffic itself rises by about half during the 7 minutes (4,900 to 7,500 spans per 10 s
bucket), so the first 100 s are not representative of the rest and busier services get
slower. That is a limit of "the first 100 s are normal": a system whose load is still
changing looks like it has latency faults. At 100 users the first clean control passed
4 of 4. To verify: whether the rise is the demo still warming up or the load generator.

## Load and capacity
On one laptop (Docker VM with 12 GB and 10 CPUs):

| Users | Requests a second | Shop front page (median) | Recorder refusals |
|---|---|---|---|
| 100 | 20 | 14 ms | 0 |
| 400 | 86 | 12 ms | 0 |
| 600 | 122 | 11 ms | 0 |
| 800 | 165 | 12 ms | 0 |
| 1000 | 177 | 20 ms | 0 |

The demo saturates between 800 and 1000 users (throughput stops rising and the load
generator's 95th percentile reaches 1.1 s). The recorder was never the limit.

A synthetic flood straight into the recorder (`scripts/span-flood.sh`, 60 s per level):
up to about 20,700 counted server spans a second, 0 requests refused, memory at most
50 MiB. The flood generator saturated before the recorder did, so this is a lower
bound, not the recorder's limit.

## Bugs this evaluation found
In the test harness: a flag whose rule ignored the value being edited (so one fault
never turned on), a batch labelled 400 users that ran at 100 (a lost request), a health
check that accepted a stopped shop. In the demo setup: a collector whose memory limiter
stalled all data for 80 s, and services starved of memory before any fault. In
Autopsy: the partial-fault rule (spec 10), Kafka consumers with no call edge (they are
linked, not parented, to their producer), and a recording that was lost on SIGTERM.
Each is fixed, and each fix is described in the commit that made it.

## Honest limits of this evaluation
- One machine, one demo, 28 scenarios. The numbers show behaviour, not a general
  accuracy.
- The expected answers for some scenarios were predictions about the demo's behaviour
  that could not be checked beforehand; they are marked as predictions in
  `scripts/scenarios.json`.
- Four recordings were INVALID (gaps in traffic) and are not scored.
- The 400-user recordings were looked at in summary (pass counts) before spec 10 was
  frozen, though never used to tune it.
