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
  `k` is 1, 3 or 6, so a block is 10, 30 or 60 seconds.
- **Baseline**: the buckets that define "normal" for each service.
- **Warm-up**: the sparse buckets at the start of a window, before live traffic.

## Requirements

### D1 — A latency rise needs a minimum size (F2)
1. A bucket (or block) SHALL count as latency-anomalous only if its median latency is at least `LATENCY_RATIO_PCT` of the baseline median AND at least `MIN_LATENCY_RISE_US` above it. Default `MIN_LATENCY_RISE_US` = 5,000 (5 ms).
2. A baseline median of 0 SHALL NOT make every bucket anomalous. With the rule above, a service that stays at 0 never trips it.

### D2 — The baseline starts where live traffic starts
1. The analysis SHALL compute the number of spans per 10-second bucket over all services. The warm-up is the longest leading run of buckets whose total is below half of the median total over the whole window.
2. The baseline SHALL start after the warm-up: it is the `BASELINE_BUCKETS` buckets from the first non-warm-up bucket. Detection SHALL start after that.
3. The warm-up SHALL be at most half of the window. A window with no clear start (even traffic) SHALL have no warm-up, so today's behaviour is kept.
4. When a warm-up was skipped, the report SHALL say so in `notes`, with the number of buckets.
5. If the remaining window is shorter than `BASELINE_BUCKETS + PERSISTENCE` buckets, the report SHALL say that the recording is too short to judge, and no service SHALL be reported as anomalous.

### D3 — Low-traffic services are judged in blocks
1. For each service, the block size `k` SHALL be the smallest of 1, 3, 6 for which the service's baseline requests, scaled to a block (`baseline_requests * k / BASELINE_BUCKETS`), are at least `MIN_BUCKET_REQUESTS`. If none qualifies, the service SHALL have no baseline, as today.
2. Blocks SHALL be formed from the first buckets after the baseline, in order. A trailing partial block SHALL be ignored.
3. A block SHALL be judged like a bucket today (error rate, latency), using the block's pooled numbers. A block of `k` buckets already lasts `k` buckets, so `ceil(PERSISTENCE / k)` consecutive anomalous blocks make an onset (3, 1, 1 blocks for `k` = 1, 3, 6). The onset SHALL be the first bucket of the first block of that run.
4. For `k` greater than 1, a block's error rate SHALL also pass the pooled significance test already used for steps (`STEP_Z_SQUARED`), measured against the baseline's pooled counts. This keeps a few failures out of a handful of requests from counting.
5. For `k` = 1 the behaviour SHALL be exactly today's.
6. `MIN_BASELINE_REQUESTS` (20) SHALL still apply to the baseline as a whole.

### D4 — Same output for data without these cases
1. For the shipped samples and the generator's scenarios, the report SHALL be unchanged, except for new `notes` text only where a new rule fired. Every difference SHALL be explained in the commit message.
2. The three golden-file tests SHALL pass without regenerating the golden files, or, for any file that must change, the old and new values and the reason SHALL be recorded in `tests/golden/README.md` (that file says: "do not regenerate to make a test pass").
3. All outputs SHALL stay deterministic: integer math, sorted collections.

### D5 — The demo run (not engine code)
1. `otel-demo-config/` SHALL document running the load generator with more users (`LOCUST_USERS`), and the README SHALL record the user count used and the resulting requests per minute of `payment` and `checkout`.

### D6 — Evidence
1. Before and after the change, the engine SHALL be run on a no-fault recording of the real demo (at least 5 minutes of live traffic). Result before: an incident; result after: no incident.
2. A dry run with `paymentFailure` at 50% SHALL then be found at `payment` (or `checkout` if `payment` cannot be judged), and the write-up SHALL say which.
