# Design: 10 — An error rule that respects sample size

## How it works
1. For each judgement block, `error_hit` gives two answers: LARGE (the old rule) and
   SMALL (rate at least normal + half the floor, and a weak chance test).
2. `small_run_onset` looks for 9 buckets in a row starting with a SMALL block, with
   at most one unlucky miss, whose POOLED rate reaches normal + 5 points and beats
   chance against the whole baseline.
3. The service's error onset is the large one, unless the small run ends before it.
4. Site steps and revert evidence use the 5-point floor for sites found by errors.

## What breaks if done naively
| Naive version | What happens |
|---|---|
| Lower `MIN_ERROR_JUMP_PM` to 50 | Thin services: 1 failure in 18 requests is 5.5% and passes. Noise becomes incidents |
| Chance test only, no floor | A busy service with 2000 requests a bucket "significantly" rises by 1 point |
| Every block must pass, no miss | A real 12.8% fault on 18 requests has about one bucket in eight with no failure, so the run breaks and the fault is found only by luck |
| Small path may always move the onset earlier | Two noisy healthy buckets plus seven buckets of a 44% fault pool above 5%: the onset lands before the fault (caught by a synthetic test, seed 38) |
| Keep `MIN_STEP_PM` for steps | A real 9% site says "no jump in its error rate" about its own signal |

## Decisions
| Decision | Alternatives | Why | What breaks if naive |
|---|---|---|---|
| Second path, old path untouched | Replace the rule | Every result found before is still found the same way | Golden files and old scores move for no reason |
| 9 buckets (90 s), not 3 | 7 buckets | Measured: 7 gave up to 2.6 times the old false alarms on noisy synthetic traffic, 9 at most 1.2 times; all real partial faults still found | More false incidents |
| Two levels (block half floor, run full floor) | One level | An unlucky bucket does not break a real run; the run as a whole is real-sized | Missed faults, or noise accepted |
| Tune on 100 users, score on 400 | Tune on everything | The 400-user batches stay an unseen test | Fitting the test set |

## Measurements
Development set (100 users, `full-4`), fault sites before and after:
| Scenario | Expected | Before | After |
|---|---|---|---|
| ad-errors-alone | ad | email | ad, email |
| cart-failure-alone | cart | accounting, checkout, fraud-detection | accounting, cart, fraud-detection |
| cart-ramp | cart | checkout | cart |
| catalog-ad-recommendation-night | product-catalog, ad | recommendation | ad, recommendation |
| creeping-two-fronts | cart, payment | accounting, fraud-detection, payment | accounting, cart, fraud-detection, payment |
| overlap-three | payment, cart, product-catalog | checkout | cart |
| slow-burn-then-outage | cart, shipping | checkout | cart |
| two-faults | payment, cart | payment | cart, payment |
| the other 20 bundles, including the controls (no-fault, catalog-cascade with no fault injected, pii-privacy, kafka-dead) | | unchanged | unchanged |

No new false site on any bundle. Three false `checkout` sites became the real `cart`
(checkout was a victim that looked like the cause because cart's own rise was not seen).

Healthy synthetic traffic (`tests/false_alarms.rs`, 150 bundles per row, 8 services,
340 healthy buckets; noise 110 = each service-bucket has a 15% chance of an 11-point
error blip):
| Requests per bucket | Noise | Bundles with a false site, before | After |
|---|---|---|---|
| 20 | 0 | 0 | 0 |
| 20 | 110 | 15 | 17 |
| 60 | 0 | 0 | 0 |
| 60 | 110 | 11 | 14 |
| 200 and 2000 | 0 or 110 | 0 | 0 |

Mutation check: turning the small path off makes 5 unit tests fail.

## Properties
- S1: a block under the floor never makes a small onset.
- S2: a run that does not beat chance never makes a small onset.
- S3: the small path never moves an onset found by the large path later, and moves it
  earlier only when its whole run lies before.
- S4: healthy synthetic traffic: false-alarm counts as in the table above.

## Limits that stay
- Faults under 5 points (the demo's `cartFailure` at its 10% setting gives about 2 to
  6%) are still missed.
- A 90 s run means a partial fault is reported about 90 s after it starts.
