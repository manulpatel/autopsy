# Requirements: 10 — An error rule that respects sample size

## Introduction
Real recordings of the OpenTelemetry Demo (2026-12-01 and 2026-12-02, 100 and 400
simulated users) showed partial faults that fail 5 to 13% of a service's requests:
the demo's `cartFailure` (only one cart operation fails), `adFailure`, and
`productCatalogFailure` (one product id). Each is statistically certain, for example
41 errors in 320 ad requests against 0 in 186 before. The engine only counted an
error rise of at least 15 points (`MIN_ERROR_JUMP_PM`), so it missed all of them.
The same misses appeared at 100 and at 400 users, so more traffic does not fix it:
the rule does.

## Glossary
- **Large path**: the rule before this spec (15 points, or 4 times the baseline
  wobble, over `PERSISTENCE` buckets).
- **Small path**: the second rule added here.
- **Beats chance**: the pooled two-proportion z test (`rate_beats_chance`,
  z squared of at least 16, about 4 standard deviations).

## SMALL — the small path
1. A service's error onset SHALL also be found when a run of
   `SMALL_ERROR_PERSISTENCE` buckets (9, that is 90 s) has a pooled error rate of at
   least normal + max(`SMALL_ERROR_FLOOR_PM` = 50, `MAD_FACTOR` x wobble) per mille
   AND its pooled counts beat chance against the service's pooled baseline.
2. The first block of the run SHALL reach the per-block bar (half the floor), so the
   onset is where the rise starts.
3. When the service is judged bucket by bucket, at most `SMALL_ERROR_MISSES` (1)
   block of the run MAY miss the per-block bar, and only if chance explains the miss
   (the run's rate does not beat that block's rate by more than chance).
4. The large path SHALL be unchanged. When both paths find an onset, the small one
   SHALL be used only if its whole run lies before the large onset.
5. A site found by its errors SHALL list its steps when its onset jump is at least
   `SMALL_ERROR_FLOOR_PM`; revert evidence SHALL be measured against the same floor.
   Sites found by latency keep `MIN_STEP_PM`.

## FA — false alarms (measured, not assumed)
1. On the development recordings that contain no real fault in a service, the change
   SHALL add no fault site.
2. On healthy synthetic traffic the change SHALL keep false-alarm bundles at most
   about the old rate; the numbers are recorded in `design.md`.

## Data discipline
1. The rule SHALL be tuned only on the 100-user batch (`full-4`). The 400-user
   batches (`full-5-all`, `full-6`) SHALL be scored once, after the rule is frozen.
