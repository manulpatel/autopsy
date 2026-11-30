# Design: 09 — Detection on real traffic
Code: `crates/autopsy-core/src/analysis.rs` (and a small helper module
if `analysis.rs` grows past comfort), tests in the same crate. No recorder or web
change. Open questions are at the end.

## Learn first (plain words)
**1. Why a ratio rule fails on zero.** The rule "latency rose by half" is
`p50 * 100 >= base * 150`. If `base` is 0, the right side is 0, and any `p50`
passes. A ratio says nothing when the thing it divides by is zero or tiny.
Real services show this: `image-provider` spans are shorter than a microsecond
as we record them, so their median is 0 before and after. *Fix:* also require
an absolute rise (5 ms), so "from 0 to 0" and "from 0.4 ms to 1.3 ms" are
noise, and "from 80 ms to 400 ms" is a fault.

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

## Overview of the change
```
analyze(bundle)
  window, series, callees           (as today)
  warm = warm_up_buckets(series)    NEW (D2): count per bucket over all services
  base_start = window.start + warm
  baseline = [base_start, base_start + 10 buckets)
  for each service:
     k = block_size(service baseline)       NEW (D3): 1, 3 or 6, or none
     blocks = group buckets after the baseline in groups of k
     anomalous block = (error rate up AND, if k>1, z² >= 16)   (D3.4)
                    OR (latency up by 150% AND >= 5 ms)         (D1)
     onset = first run of ceil(3 / k) anomalous blocks
  roots, suspects, steps, claims: unchanged
```
`BASELINE_BUCKETS` stays the length of the baseline (10). What moves is where
it starts, and detection starts after it. `site_steps` (which also reads the
baseline) must use the same start; the plan is to pass one `baseline: Range`
value to every function instead of recomputing `bucket_at(window.start, 10)` in
three places.

## Data and signatures (sketch)
```rust
pub const MIN_LATENCY_RISE_US: u64 = 5_000;                  // D1
const BLOCK_SIZES: [u32; 3] = [1, 3, 6];                      // D3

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
synthetic latencies are 2 to 50 ms scaled by at least 150% (so most latency
faults rise by more than 1 ms). A synthetic service with a 2 ms base and a
150% latency fault would rise only 1 ms and would no longer flag; if a golden
file hits that, the likely fix is to lower `MIN_LATENCY_RISE_US`, not to
change the golden file.

## Decisions
| Decision | Alternatives | Why this one | What breaks if done naively |
|---|---|---|---|
| Absolute minimum rise of 5 ms for latency | Ignore services with baseline 0 only; a percentage of the baseline | Fixes 0 and tiny baselines at once; easy to explain | Tuned on one demo: a service that is normally 1 ms and goes to 4 ms is never flagged (documented limit) |
| Find the warm-up from traffic volume over all services | A fixed skip; "start the baseline at the first change"; trust the contract | Needs no change events; works when there are none (the no-fault control) | A fixed skip cuts good data from clean recordings |
| Warm-up at most half the window | No limit | A recording that is mostly sparse is a bad recording; say so instead of inventing a baseline | A crash in traffic at the start of an outage counted as "warm-up" |
| Blocks of 1, 3 or 6 buckets, chosen per service from baseline traffic | One block size for everyone; adaptive windows | Few, fixed options keep results explainable and deterministic | A service silently moves between block sizes when its baseline changes (documented: size is fixed per recording) |
| `ceil(3 / k)` blocks for persistence | Always 3 blocks | 3 blocks of 60 s would delay an onset by 3 minutes | An onset that is minutes late |
| Reuse the steps z-test for blocks with `k` > 1 | A new Wilson interval | One test to explain; already property-tested | Two significance tests that disagree |
| Keep `k` = 1 exactly as today | Apply the z-test to single buckets too | Keeps every existing result and golden file | Golden files change for no reason |

## Honest limits (to put in the README when built)
- Constants were tuned on one demo (5 ms, half-median warm-up, blocks of 1/3/6). They are defaults, not facts.
- A 60-second block means a service with very low traffic is noticed a minute late at best.
- A service with fewer than about 12 requests in the baseline is still never judged. The report names it ("too little baseline traffic").
- The warm-up rule assumes live traffic is steady at the start. A recording that begins in the middle of an outage has no healthy baseline, and the analysis cannot know that.

## Open questions for review
1. **Q-A, the latency minimum.** 5 ms (proposed). It fixes `image-provider` and `flagd` from the first run. It would miss a rise of a 1 ms service to 4 ms. OK, or another value?
2. **Q-B, a short recording.** After skipping the warm-up, D2.5 says "too short to judge" when fewer than 13 buckets remain. Alternatively the analysis could still judge with a shorter baseline (at least 6 buckets). Proposed: refuse and say why; a quiet "maybe" is worse.
3. **Q-C, demo load.** More users for `payment` to be judged. Proposed: 50 users, then measure requests per minute and raise if `payment` stays under 12 a minute (that is what a 100 s baseline needs for 20 requests). The Docker VM has 8 GB; the demo's own services have fixed memory limits, so we watch for restarts.
4. **Q-D, order of work.** Proposed order inside R4a: D1 (small, fixes F2) first, then D2, then D3, with the golden tests after each. If time runs out, D3 can be cut and documented as a limit; D1 and D2 are the ones that make the no-fault control pass.
