# Requirements: 09 — Detection on real traffic 
## Introduction
The first recording of a healthy demo, with no fault switched on, was reported
as an incident. Three causes are in `analyze()`, one is in how the demo is run:
- **F2.** A service whose normal median latency is 0 µs counts as "slower than
  normal" in every bucket, because `p50 * 100 >= 0 * 150` is always true.
- **F3.** The "normal" period is the first 10 buckets of the window. When the
  recorder starts, the collector first replays batches it queued, so the first
  buckets hold a trickle of old spans instead of live traffic.
- **F4.** A service with fewer than 5 requests per 10 seconds is never judged.
  With the demo's 5 simulated users, `payment` gets about 0.7 requests a minute.
- (Demo setup) More simulated users are needed so that `payment` and `checkout`
  get enough traffic.

This spec changes the detection rules for these cases and keeps today's output
for data that does not have them.

Out of scope: a latency step test, a traffic-drop
signal, per-operation statistics.

## Glossary
- **Block**: `k` consecutive 10-second buckets of one service, judged together.
  `k` is 1, 3, 6 or 12, so a block is 10, 30, 60 or 120 seconds.
- **Baseline**: the buckets that define "normal" for each service.
- **Warm-up**: the sparse buckets at the start of a window, before live traffic.

## Requirements

### D1 — A latency rise must beat the service's own noise (revised 2026-11-30)
Precision and accuracy come before a simple rule. No fixed millisecond number decides anything; the
service's own baseline decides.
1. For each service, the baseline SHALL give a typical median latency `m` and a typical wobble `w`: the median absolute deviation of the per-bucket medians (the same measure the error rule already uses).
2. A bucket (or block) SHALL count as latency-anomalous when its median latency is at least `LATENCY_RATIO_PCT` of `m` AND exceeds `m` by at least `LATENCY_WOBBLE_FACTOR * w` (default 4) AND by at least `MIN_LATENCY_RISE_US` (default 1,000, one millisecond: the finest step the data can show reliably).
3. Tail latency SHALL be a second signal: a bucket (or block) is also latency-anomalous when its 95th percentile is at least `TAIL_RATIO_PCT` (default 200) of the baseline's p95 AND exceeds it by at least `LATENCY_WOBBLE_FACTOR` times the wobble of the per-bucket p95 values AND by at least `MIN_LATENCY_RISE_US`. This catches faults that slow a share of requests and leave the median alone.
4. A baseline median of 0 SHALL NOT make every bucket anomalous: a service that stays at 0 has no rise of at least 1 ms.
5. The report SHALL say which latency signal fired: `median`, `tail` or both (`Signal::Latency` keeps its name, with a new detail string in `notes` for the site).

### D2 — The baseline starts where live traffic starts
1. The analysis SHALL compute the number of spans per 10-second bucket over all services. The warm-up is the longest leading run of buckets whose total is below half of the median total over the whole window.
2. The baseline SHALL start after the warm-up: it is the `BASELINE_BUCKETS` buckets from the first non-warm-up bucket. Detection SHALL start after that.
3. The warm-up SHALL be at most half of the window. A window with no clear start (even traffic) SHALL have no warm-up, so today's behaviour is kept.
4. When a warm-up was skipped, the report SHALL say so in `notes`, with the number of buckets.
5. (Revised 2026-11-30: short recordings are judged, not refused.) The baseline SHALL be as long as the healthy data allows: from the first live bucket until the EARLIEST of (a) `BASELINE_MAX_BUCKETS` (30, five minutes), (b) one bucket before the first change event, and (c) the end of the window minus `PERSISTENCE` buckets. Longer healthy history gives better statistics. With no change events, (a) or (c) decides.
6. The report SHALL carry a `judgement` object: `baseline_buckets`, `baseline_requests`, `warmup_skipped` and a `confidence` of `high` (10 or more baseline buckets), `medium` (6 to 9) or `low` (3 to 5). Below 3 baseline buckets the report SHALL say "cannot judge: fewer than 3 healthy buckets" and mark nothing. The same object SHALL be part of the data a postmortem claim is checked against, so a later AI layer can quote it ("judged with low confidence on a 40 s baseline").
7. A shorter baseline SHALL make the rules stricter, not looser, because its wobble is estimated from fewer points: the multiplier `LATENCY_WOBBLE_FACTOR` and the error rule's `MAD_FACTOR` are 4 for `high`, 5 for `medium` and 6 for `low`. A short recording therefore finds fewer, larger faults, and says so, instead of finding many with a noisy baseline.

### D3 — Low-traffic services are judged in blocks
1. For each service, the block size `k` SHALL be the smallest of 1, 3, 6, 12 for which the service's baseline requests, scaled to a block (`baseline_requests * k / BASELINE_BUCKETS`), are at least `MIN_BUCKET_REQUESTS`. If none qualifies, the service SHALL have no baseline and the report SHALL name it and its measured requests per minute ("cannot be judged: 0.7 requests a minute"), as today but with the number.
2. Blocks SHALL be formed from the first buckets after the baseline, in order. A trailing partial block SHALL be ignored.
3. A block SHALL be judged like a bucket today (error rate, latency), using the block's pooled numbers. A block of `k` buckets already lasts `k` buckets, so `ceil(PERSISTENCE / k)` consecutive anomalous blocks make an onset (3, 1, 1, 1 blocks for `k` = 1, 3, 6, 12). The onset SHALL be the first bucket of the first block of that run.
4. For `k` greater than 1, a block's error rate SHALL also pass the pooled significance test already used for steps (`STEP_Z_SQUARED`), measured against the baseline's pooled counts. This keeps a few failures out of a handful of requests from counting.
5. For `k` = 1 the behaviour SHALL be exactly today's.
6. `MIN_BASELINE_REQUESTS` (20) SHALL still apply to the baseline as a whole.

### D3b — A silent service is a failure too (revised 2026-11-30)
1. A service whose requests per bucket fall to under a quarter of its baseline median for `PERSISTENCE` consecutive buckets (blocks as in D3) SHALL be anomalous with signal `traffic_drop`, if its baseline had at least `MIN_BASELINE_REQUESTS`.
2. A service that never recorded a request after the baseline SHALL count as a drop (zero in every block).
3. `traffic_drop` SHALL be reported next to the error and latency signals, and SHALL NOT make a service that is merely idle at night a fault site when ALL services dropped together: if the total requests of all services fell under a quarter, the report SHALL say "the whole system went quiet" and SHALL NOT mark individual services (a stopped load generator is not a failure).
4. Cut order: D3b is the first item cut inside this spec if time runs out (it was Tier 3).

### D4 — Same output for data without these cases
1. For the shipped samples and the generator's scenarios, the report SHALL be unchanged, except for new `notes` text only where a new rule fired. Every difference SHALL be explained in the commit message.
2. The three golden-file tests SHALL pass without regenerating the golden files, or, for any file that must change, the old and new values and the reason SHALL be recorded in `tests/golden/README.md` (that file says: "do not regenerate to make a test pass").
3. All outputs SHALL stay deterministic: integer math, sorted collections.

### D5 — The demo run (not engine code)
1. `otel-demo-config/` SHALL document running the load generator with more users (`LOCUST_USERS`), and the README SHALL record the user count used and the resulting requests per minute of `payment` and `checkout`.

### D6 — Evidence
1. Before and after the change, the engine SHALL be run on a no-fault recording of the real demo (at least 5 minutes of live traffic). Result before: an incident; result after: no incident.
2. A dry run with `paymentFailure` at 50% SHALL then be found at `payment` (or `checkout` if `payment` cannot be judged), and the write-up SHALL say which.
3. Complex runs: two faults at once, a fault in stages, a latency fault, a cascade, a flapping flag, and a harmless deploy next to a real fault. Each SHALL be run, and every result reported, hits and misses, against an answer key written first.
