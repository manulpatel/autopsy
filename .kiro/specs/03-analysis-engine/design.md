# Design: 03 — Deterministic analysis engine

Code: [`crates/autopsy-core/src/analysis.rs`](../../../crates/autopsy-core/src/analysis.rs)

## Pipeline

```
Bundle ──► baseline (first 10 buckets, per service)
       ──► detect: flag buckets (errors OR latency), need 3 in a row → onset
       ──► root candidates: anomalous AND no anomalous callee
       ──► rank changes: touches a candidate, before its onset, closer = higher
       ──► Report (services, candidates, ranking, unranked, notes)
```

## Why these choices

| Choice | Alternatives | Why | What breaks naively |
|---|---|---|---|
| Median latency (p50) as the latency signal | p95 | A few 5x outliers make a bucket's p95 jump; the median ignores them | False "latency anomalies" in ~1 of 5 healthy incidents (worked out on paper before coding) |
| Error jump = max(15 points, 4 x MAD) | fixed 15 points; mean + 3 sigma | MAD is robust: one freak bucket cannot widen the "normal" range | A noisy baseline either hides real jumps or flags noise |
| 3 consecutive buckets | 1 bucket | Filters single-bucket blips | One noisy bucket becomes an "incident" |
| Root = no anomalous callee | highest error rate | Callers inherit errors from callees; the origin has healthy dependencies | The gateway (most errors, 30%) would be blamed |
| Cycle fallback: earliest onset | give up | Real call graphs have cycles | No answer on real data |
| Score `1000*60/(60+gap)` | exp decay, floats | Integers only (same in WASM), easy to explain: half score at 60 s | Float rounding differences across platforms |
| Gap measured to END of onset bucket | start | Buckets are 10 s wide; a change 7 s into the onset bucket is not "after" | Real causes inside the onset bucket get rejected |
| `BTreeMap`/sorted everywhere | `HashMap` | Output order never varies | Reports differ run to run |

## Data flow types
`Report { window, incident_onset, services[], root_candidates[], ranking[], unranked[], notes[] }`
(see `analysis.rs`; mirrored by hand in `web/src/types.ts`).

## What the mutation tests found (this is the useful part)
Two deliberate bugs were injected to check the tests can fail:
1. **Persistence 3 → 1** was caught only by one small unit test, not by the
   end-to-end properties. Synthetic noise is too clean to need persistence.
   Open item: noisier synthetic data, or real recordings.
2. **"Rank by time only, ignore the service"** passed ALL 119 tests. Cause: the
   generator put the true change 3 s before onset and the decoy 20-60 s before,
   so the true change was also the closest in time. The decoy could never win.
   Fix (in `synth.rs`): the true change is now 15-45 s before onset and the
   near-miss decoy 2-10 s before, i.e. **the decoy is closer**. The same
   mutation is now caught by 6 tests. A guard test
   (`the_decoy_really_is_closer_in_time_than_the_truth`) keeps the test data honest.

## Tests
Unit: median/MAD, persistence, score curve, integer rates. Properties (40
random incidents each): the engine finds the injected cause; analysis is
deterministic; excluding never raises another change's score. Examples: default
incident, healthy window, window shorter than the baseline, exclusion.
