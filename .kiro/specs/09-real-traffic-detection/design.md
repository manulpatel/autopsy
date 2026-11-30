# Design: 09 — Detection on real traffic
Code: `crates/autopsy-core/src/analysis.rs` (and a small helper module
if `analysis.rs` grows past comfort), tests in the same crate. No recorder or web
change. Open questions are at the end.

## Learn first (plain words)
**1. Why a ratio rule fails on zero.** The rule "latency rose by half" is
`p50 * 100 >= base * 150`. If `base` is 0, the right side is 0, and any `p50`
passes. A ratio says nothing when the thing it divides by is zero or tiny.
Real services show this: `image-provider` spans are shorter than a microsecond
as we record them, so their median is 0 before and after. *First idea:* a
fixed absolute rise (5 ms). *Better:* no fixed number. Measure how much the service's median wobbles
from bucket to bucket in its own baseline (`w`, a median absolute deviation) and
require the rise to beat 4 times that wobble, plus a floor of 1 ms. A quiet
service (wobble 0.1 ms) is then sensitive to small rises; a noisy one (wobble
30 ms) needs a big rise. "From 0 to 0" is never a rise.

**2. A baseline is only as good as its first bucket.** We say "the first 100
seconds are normal". That is true only if the recording starts when live
traffic starts. The collector keeps a queue for the recorder; when the
recorder is down, the queue fills, and when it comes back the collector sends
the old batches first. Those spans end minutes ago, so they land in old
buckets, and the window starts at the oldest one. The first buckets then hold
3 to 250 spans, against 500 for live traffic. A baseline made of a trickle is
a bad "normal". *Fix:* find where live traffic starts (the first bucket that
has at least half the usual number of spans) and begin the baseline there.

**3. Not enough requests in 10 seconds.** A 10-second bucket with 2 requests
cannot tell 0% errors from 50%. We skip buckets under 5 requests. A service
that never reaches 5 in 10 seconds is never judged at all, even if all its
requests fail. *Fix:* look at longer stretches (30 or 60 seconds) for such
services, so a block holds enough requests. Cost: a slower reaction.

**4. Why one more significance test.** With a block of only 5 requests,
2 failures (40%) look dramatic but could be chance. We already have a test for
"is this jump bigger than chance?" in `steps.rs` (a pooled two-proportion
z-test, kept as integers: `z² >= 16`). We reuse the same test on blocks. Worked
example (baseline 0 errors in 23 requests): a block with 2 failures in 5 has
z² of about 9.9, so it is not flagged; 5 failures in 5 has z² of about 28, so
it is flagged.

**5. Three kinds of "worse".** A service can fail in three different ways, and
a detector that looks at one misses the others: it can return errors (error
rate), answer slowly (latency; the median catches "everything slower", the
95th percentile catches "one request in ten is very slow"), or go silent
(traffic drop). The demo has all three: `paymentFailure` (errors),
`intlShippingSlowdown` (a slow share of requests), `kafkaConsumerDead`
(silence). The first plan only handled the first and part of the second.

## Overview of the change
```
analyze(bundle)
  window, series, callees           (as today)
  warm = warm_up_buckets(series)    NEW (D2): count per bucket over all services
  base_start = window.start + warm
  baseline = [base_start, base_start + 10 buckets)
  for each service:
     k = block_size(service baseline)       NEW (D3): 1, 3, 6 or 12, or none (named, with its rate)
     w50, w95 = wobble of the baseline's per-bucket p50 and p95   NEW (D1)
     blocks = group buckets after the baseline in groups of k
     anomalous block = errors:   rate up AND, if k>1, z² >= 16            (D3.4)
                    OR median:   >= 150% of m AND >= m + 4*w50 AND >= m + 1 ms   (D1.2)
                    OR tail:     p95 >= 200% of baseline p95 AND >= +4*w95 AND >= +1 ms (D1.3)
                    OR silence:  requests < 1/4 of baseline median            (D3b)
     onset = first run of ceil(3 / k) anomalous blocks
  whole-system quiet check (D3b.3)
  roots, suspects, steps, claims: unchanged
```
`BASELINE_BUCKETS` stays the length of the baseline (10). What moves is where
it starts, and detection starts after it. `site_steps` (which also reads the
baseline) must use the same start; the plan is to pass one `baseline: Range`
value to every function instead of recomputing `bucket_at(window.start, 10)` in
three places.

## Data and signatures (sketch)
```rust
pub const MIN_LATENCY_RISE_US: u64 = 1_000;                  // D1: a floor, not the rule
pub const LATENCY_WOBBLE_FACTOR: u64 = 4;                     // D1: beat 4x the baseline's own noise
pub const TAIL_RATIO_PCT: u128 = 200;                         // D1.3
pub const SILENCE_FRACTION_DEN: u64 = 4;                      // D3b: under 1/4 of normal
const BLOCK_SIZES: [u32; 4] = [1, 3, 6, 12];                  // D3

struct Baseline { start: BucketTs, end: BucketTs, skipped: u32 }
fn find_baseline(window: Window, per_bucket_totals: &[u64]) -> Option<Baseline>; // D2, pure
fn block_size(baseline_requests: u64) -> Option<u32>;                            // D3.1, pure
```
Both are small pure functions so they can be tested alone and with proptest.

`warm_up_buckets`: sort a copy of the per-bucket totals, take the median, then
count leading buckets with `total * 2 < median`, at most `buckets / 2`.

## Properties (proptest)
| # | Property | Catches |
|---|---|---|
| Q1 | `analyze` on a window with a sparse prefix equals `analyze` on the same window with the prefix cut off (same baseline, same onsets, relative to the window) | A warm-up that still leaks into the baseline |
| Q2 | Even traffic has warm-up 0 and today's output (checked by the goldens plus a generated case) | A rule that changes untouched data |
| Q3 | A service whose latency stays at one value never gets a latency onset, for any baseline value including 0 | F2 |
| Q3b | Scaling a service's baseline wobble up never makes a latency onset easier to get (monotone), and a rise of `m + 4w + 1 ms` or more is always found | A wobble rule that is backwards |
| Q3c | A service with no requests after the baseline gets a `traffic_drop` onset, and when every service drops together no single service is marked | D3b |
| Q4 | Doubling every bucket's request count never turns an anomalous service healthy (monotone in traffic), for k = 1 | A significance rule that punishes more evidence |
| Q5 | For `k` > 1, a block with `e` errors in `n` requests is flagged iff the integer test says so, and never when `e` = 0 | An off-by-one in the z-test reuse |
| Q6 | A service with constant low traffic and a failure phase of 100% errors is found when `baseline * k / 10 >= 5` and not otherwise | F4 |
| Q7 | The report is identical for any order of the bundle's entries (existing determinism property keeps running) | HashMap or ordering leaks |

Example tests: `image-provider`-like data (all latencies 0) gives no latency
onset; the same service going from 80 ms to 400 ms gives one; a leading
trickle of 3 buckets with 5 spans each followed by live traffic gives
`skipped = 3` and a note; a window with fewer than 13 usable buckets says
"too short to judge".

Golden files: run the three golden tests before touching anything, then after
each rule. D4 says a changed golden file needs a written reason. Expected:
unchanged, because the synthetic traffic is even (D2 skips nothing) and the
synthetic latency faults are large (scaled by at least 150% from a 2 to 50 ms
base). The new rule is stricter than the old one only when a service's baseline
wobble is large; the generator's baseline is calm. If a golden file does change,
the fix is to look at the wobble numbers first, then the factor, never to
regenerate the golden file to make the test pass.

## Decisions
| Decision | Alternatives | Why this one | What breaks if done naively |
|---|---|---|---|
| Latency rise must beat 4x the service's own baseline wobble, with a 1 ms floor; tail (p95) as a second signal | A fixed 5 ms; ignore zero baselines only | Adapts to each service: sensitive when quiet, patient when noisy; no number tuned on one demo (the factor 4 mirrors the error rule's `MAD_FACTOR`) | A fixed number is right for one service and wrong for the next; a median-only rule misses faults that slow one request in ten |
| Silence (`traffic_drop`) in this spec, cut first if time runs out | Leave to a later task | `kafkaConsumerDead` and a crashed service cannot be seen any other way; "worst case" includes them | A dead service looks perfectly healthy because it has no errors |
| "Whole system quiet" is not a fault | Mark every service | A stopped load generator makes every service drop; blaming all of them is a false alarm | The no-fault control fails whenever the load generator pauses |
| Find the warm-up from traffic volume over all services | A fixed skip; "start the baseline at the first change"; trust the contract | Needs no change events; works when there are none (the no-fault control) | A fixed skip cuts good data from clean recordings |
| Warm-up at most half the window | No limit | A recording that is mostly sparse is a bad recording; say so instead of inventing a baseline | A crash in traffic at the start of an outage counted as "warm-up" |
| Blocks of 1, 3, 6 or 12 buckets (10 s to 2 min), chosen per service from baseline traffic | One block size for everyone; adaptive windows | Few, fixed options keep results explainable and deterministic | A service silently moves between block sizes when its baseline changes (documented: size is fixed per recording) |
| `ceil(3 / k)` blocks for persistence | Always 3 blocks | 3 blocks of 60 s would delay an onset by 3 minutes | An onset that is minutes late |
| Reuse the steps z-test for blocks with `k` > 1 | A new Wilson interval | One test to explain; already property-tested | Two significance tests that disagree |
| Keep `k` = 1 exactly as today | Apply the z-test to single buckets too | Keeps every existing result and golden file | Golden files change for no reason |

## Honest limits (to put in the README when built)
- The factors (4x wobble, 150% and 200% ratios, half-median warm-up, quarter for silence) are defaults checked on one demo and the synthetic generator, not facts. The latency rule adapts to each service, but the factors do not.
- A 2-minute block (the largest) means a service with very low traffic is noticed two minutes late at best.
- A service with fewer than about 12 requests in the baseline is still never judged. The report names it ("too little baseline traffic").
- The warm-up rule assumes live traffic is steady at the start. A recording that begins in the middle of an outage has no healthy baseline, and the analysis cannot know that.

## Open questions for review
1. **Q-A, the latency rule.** Revised: 4 times the baseline wobble plus a 1 ms floor, and a p95 signal, instead of a fixed 5 ms. Cost: more code (two wobbles, one more signal) and a new risk, a service with an unusually calm baseline gets a very sensitive threshold. The 1 ms floor and the 3-bucket persistence limit that. OK?
2. **Q-B, a short recording.** After skipping the warm-up, D2.5 says "too short to judge" when fewer than 13 buckets remain. Alternatively the analysis could still judge with a shorter baseline (at least 6 buckets). Proposed: refuse and say why; a quiet "maybe" is worse.
3. **Q-C, demo load.** More users for `payment` to be judged. Proposed: 50 users, then measure requests per minute and raise if `payment` stays under 12 a minute (that is what a 100 s baseline needs for 20 requests). The Docker VM has 8 GB; the demo's own services have fixed memory limits, so we watch for restarts.
4. **Q-D, order of work.** Proposed order inside R4a: D1 (fixes F2) first, then D2, then D3, then D3b, with the golden tests after each. Cut order if time runs out: D3b, then the tail signal, then D3. D1 (median part) and D2 are the ones that make the no-fault control pass.
