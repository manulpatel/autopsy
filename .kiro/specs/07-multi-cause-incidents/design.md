# Design: 07 — Multi-cause incidents

## How it works, in plain words
Today the engine answers one question: "which service broke first, and which
change landed just before it?" A real incident can have several answers at
once. The plan, in five steps:
1. **Find every fault site.** The engine already finds every service that broke on its own (the root candidates). Each becomes a *site* with its own onset and its own list of suspect changes.
2. **Score changes per site.** A change that touches three services is scored once for each broken service it touches, not once overall.
3. **Cut each site's error-rate curve into plateaus.** A lasting jump or drop is a *step*. The onset is the first step; a later step means something else changed.
4. **Link each step to the changes on that service shortly before it.** A step with no change nearby is reported as unexplained, which is useful on its own.
5. **Let claims talk about sites.** The checker gets kinds that say "X is *a* fault site" and "chg-N is the top suspect *for X*", next to the old "the one root cause".

Everything stays integer maths, sorted output, and bounded size. Everything new
is added next to the old fields, and for one-culprit incidents the old fields
do not change by one byte (proved with golden files, see "Compatibility proof").

## What breaks if done naively (one concrete failure)
Split every service's numbers at the single earliest onset. Two independent
faults: A breaks at bucket 60, B at bucket 80, in a 90-bucket window. B's true
error rate is 40% and its normal rate is 1%. Splitting B at bucket 60 pools 20
healthy buckets (about 1%) with 10 faulty ones (40%): (20 x 1 + 10 x 40) / 30
= 14% (equal traffic per bucket). A correct claim "B failed on 40% of requests
after the fault" is then marked contradicted by 26 points. The engine would call
a true statement false. Splitting B at its own onset gives 40%.

## New Rust concept: exhaustive `match`
The claim kinds are an `enum` (`Check`). Adding four variants does not just add
code: every `match` over `Check` (`check_one`, `check_wording`, the parser's
tolerance checks) stops compiling until it has an arm for each new variant.
The compiler lists every place you forgot. Contrast with a string `type` field
that falls into a default branch and is silently ignored. Tip while reading the
code: search for `match check` to see all the places a new kind must touch.

## What the code does today (verified against the code)
| Part | Today | Gap for several culprits |
|---|---|---|
| Root candidates | `candidate_onset: BTreeMap<service, onset>`; every anomalous service with no anomalous callee | None: several are found and each has its own onset |
| Ranking | For each change, loop its services; keep only the best-scoring candidate (`score > best`, so ties go to the alphabetically first service) | A change touching two broken services shows only one of them |
| Before / after | Every service is split at `incident_onset`, the earliest onset | A later fault's `after` is diluted (see above) |
| Onset | `detect()` returns the first run of 3 anomalous buckets | A second jump on the same service is invisible |
| `root_cause` claim | Supported only if the service is `top_service()` | A second true culprit is marked contradicted ("it is also a root candidate, but its changes score lower") |
| `top_change` claim | Supported only for rank #1 | Cannot say "chg-4 is the cause on checkout" |
| Generator | One root, one true change | No answer key for several culprits |

## Report additions (additive; nothing is renamed)
Illustrative JSON (numbers invented for the picture):
```json
{
  "...": "all existing fields unchanged",
  "ranking": [
    { "change": "chg-3", "service": "payment", "score": 666, "seconds_before_onset": 30,
      "touches": ["checkout", "payment", "shipping"], "explains": ["checkout", "payment"], "...": "..." }
  ],
  "sites": [
    { "service": "payment", "onset": 1700000600, "signal": "errors",
      "steps": [
        { "at": 1700000600, "from_per_mille": 12, "to_per_mille": 250, "rise_per_mille": 238, "explained_by": ["chg-3"] },
        { "at": 1700000780, "from_per_mille": 250, "to_per_mille": 410, "rise_per_mille": 160, "explained_by": ["chg-5"] }
      ],
      "suspects": [
        { "change": "chg-3", "seconds_before_onset": 30, "score": 666,
          "evidence": { "status": "no_revert", "reverted_by": null, "recovery_per_mille": null } },
        { "change": "chg-5", "seconds_before_onset": 210, "score": 222, "evidence": { "...": "..." } }
      ] }
  ]
}
```
Rust shapes (signatures only; bodies are written in the tasks):
```rust
pub const MAX_FAULT_SITES: usize = 16;
pub const MAX_STEPS_PER_SITE: usize = 8;
pub const MAX_SUSPECTS_PER_SITE: usize = 20;
pub const MIN_STEP_PM: u64 = 100;          // smallest lasting jump that counts: 10 points
pub const MIN_PLATEAU_BUCKETS: usize = 3;  // = PERSISTENCE; the onset run seeds the first plateau
pub const STEP_WINDOW_SECS: i64 = 120;     // how far before a step a change may sit and still explain it

pub struct FaultSite { pub service: ServiceId, pub onset: BucketTs, pub signal: Signal,
                       pub steps: Vec<Step>, pub suspects: Vec<SiteSuspect> }
pub struct Step { pub at: BucketTs, pub from_per_mille: u64, pub to_per_mille: u64,
                  pub rise_per_mille: i64, pub explained_by: Vec<ChangeId> }
pub struct SiteSuspect { pub change: ChangeId, pub seconds_before_onset: i64, pub score: u32,
                         pub evidence: RevertEvidence }
pub struct RevertEvidence { pub status: RevertStatus, pub reverted_by: Option<ChangeId>,
                            pub recovery_per_mille: Option<u64> }
pub enum RevertStatus { Confirmed, Partial, None_, NoData, NoRevert }   // JSON: snake_case
// RankedChange gains: touches: Vec<ServiceId>, explains: Vec<ServiceId>
// Report gains:       sites: Vec<FaultSite>
```
(`None_` is named `none` in JSON via `#[serde(rename = "none")]`; a Rust variant called `None` would be confusing next to `Option::None`.)

## Algorithms

### 1. Sites and per-site suspects
`root_candidates` is already sorted by (onset, name). Each of the first 16 becomes a `FaultSite`.
For every change and every service it names that is a fault site, compute `gap = onset + 10 - change_time`. A negative gap skips that pair (after the service broke). Otherwise `score = 1000 x 60 / (60 + gap)` as today. Keep every (change, site) pair.
- The global `ranking` keeps today's meaning: one entry per change, best pair wins, ties go to the alphabetically first service. `explains` lists every site with a valid pair; `touches` echoes the bundle's service list.
- Each site's `suspects` are its pairs, sorted by score descending then change id, at most 20.
- A change with no valid pair is `unranked` with the same reasons as today.

### 2. Before / after per site
For a service that is a fault site, split at its own onset. All other services keep the incident-onset split. With one site the two onsets are equal, so nothing changes.

### 3. Steps (error-rate level shifts)
Only for sites whose signal is `errors` or `both` (for those, the site onset equals the error onset). Latency-only sites get no steps and a note.
- Inputs: the judged per-bucket error rates from the onset to the end of the window (a bucket with fewer than 5 requests is unjudged), the baseline error rate, and the same median / MAD helpers as the rest of the engine.
- The first plateau is seeded with the 3 buckets of the onset run. Scan the following buckets with a `plateau` list and a `run` list.
  - Unjudged bucket: the run is flushed into the plateau and cleared (same rule as onset: a gap breaks persistence).
  - Judged bucket `r` with `level = median(plateau)` and `limit = max(MIN_STEP_PM, MAD_FACTOR x mad(plateau))`: if `|r - level| >= limit`, it is a deviation. A deviation on the same side as the run extends the run; on the other side it flushes the old run into the plateau and starts a new one.
  - Not a deviation: flush the run into the plateau, then add `r`.
  - A run of `PERSISTENCE` (3) deviations makes a new step at the run's first bucket. The run becomes the new plateau.
- Step k: `at` = its first bucket, `from` = previous plateau's median (the baseline for the first step), `to` = its own plateau's median, `rise = to - from` (signed). Up and down steps both count.
- At most 8 steps; further ones are dropped with a note. Sorting a plateau at every bucket is quadratic in the window length; with at most 360 buckets that is trivial. Revisit if windows grow.

### 4. Attribution
A step at time T is explained by every change that touches the site's service and has `T - 120 <= t <= T + 10` (the +10 is the bucket's end, as in the gap rule). A change explains only the earliest step whose window contains it. For the first step this means "the changes close enough to be a plausible direct cause"; farther suspects remain suspects with lower scores. A later step with no change in its window is flagged `unexplained` in the report notes. Two changes in one window explain the step jointly; the engine does not split the effect between them.

### 5. Revert evidence (task 10.6)
For a suspect T at site S that a change R undid (`R.reverts = T`): `before` = the plateau level at R's bucket; `after` = the `to` level of the first down step within `[R - 10, R + 120]`, or, if there is none, the median of the first 6 judged buckets after R. `recovery = (before - after) x 1000 / (before - baseline)`, clamped to 0..=1000.
`confirmed` needs `recovery >= 800` and `after` below the anomaly limit. `partial` is 200 to 799, `none` below 200. `no_data`: R is outside the window or fewer than 3 judged buckets follow it. `no_revert`: nothing undid T.
Order inside a site: `confirmed`, `partial`, then `no_revert` and `no_data` together, then `none`; inside a tier by score. With no reverts in the bundle the order is exactly today's.

### 6. Claims
New kinds, all additive (old postmortems still parse): `fault_site`, `site_cause`, `step_rise`, `recovered_after_revert` (definitions in R6). `root_cause` and `top_change` keep their exact meaning. Wording rules for the new kinds follow the existing ones: the service and the change id must be named; `step_rise` compares the percentage with the rise, tolerance plus half the figure's precision.

## Synthetic scenarios with answer keys
The generator describes a fault as a list of `FaultStep { root, from_bucket, magnitude_pm: i64 }`. The effect of one step on service `i` is `magnitude x 0.7^hops(i -> root)`, in the same integer way as today (`effect * 7 / 10` per hop; zero if `i` cannot reach `root`). The error rate of service `i` in bucket `b` is `clamp(base + sum of effects of steps with from_bucket <= b, 0, 1000)`. One step of magnitude 400 at `fault_bucket` is exactly today's arithmetic, so `Single` is unchanged. Extra random draws happen only for the other scenarios, after the existing draws.
| Scenario | Steps | True changes |
|---|---|---|
| `Single` (default) | one, 400 | one, as today |
| `TwoSites` | root A at `fault_bucket`, root B at `fault_bucket + 20`; A and B cannot reach each other | one per root, plus decoys |
| `Stepwise` | one root: +250 at `fault_bucket`, +150 at `fault_bucket + 15` | two on the root service, 15 to 45 s before each step |
| `SharedChange` | two independent roots, same bucket | ONE change touching both roots |
| `RevertedFull` / `RevertedPartial` | one root; a revert at `fault_bucket + 12` removes 100% / 60% of the effect | the cause, and a change with `reverts = cause` |
`TwoSites` and `SharedChange` need two services that cannot reach each other; the generator picks the first such pair in index order and returns an error if the graph has none (small graphs can be a chain), so those scenarios need at least 5 services. The answer key lists every site, its true changes, its steps and, for reverts, the recovery.

## Task 10.2 design note (written before the code, 2026-11-27)
**How it works.** A fault becomes data: a *plan* is a list of `FaultStep { root, from_bucket, magnitude_pm }`. For every service and bucket the generator adds up the effect of every step that has started (each step spreads to the callers of its root, shrinking by 30% per hop, as today). `Single` is a plan with one step of 400, so the arithmetic is the original one. A scenario only decides the plan and the changes: `TwoSites` (two independent services, 20 buckets apart), `Stepwise` (+250 then +150 on one service, 15 buckets apart), `SharedChange` (two independent services in the same bucket, one change touching both). The answer key lists every site, its steps, and the change that caused each step.
**What breaks if done naively.** Choosing the second culprit with the same random stream would shift every later draw, and the two shipped sample incidents would no longer regenerate (their test would fail). So the extra choices come from a second stream (`seed XOR a fixed salt`) and `Single` never touches it. The same care applies to noise: with `noise_pm = 0` no random number is drawn at all.
**Decisions made while designing.**
- *Independent* means neither service calls the other, directly or through others. Otherwise one fault would make the other service a victim and it would stop being a culprit.
- Noise is **isolated blips**, not smooth wobble: with probability 15% a service-bucket gets `+noise_pm` of errors. Smooth noise raises the MAD and the engine adapts; blips are what the 3-in-a-row rule and the jump threshold exist for, so that is what a test of those thresholds needs.
- The near-miss decoy (2 to 10 s before the onset) may not sit on a broken service in the new scenarios, and a far decoy may not land within 120 s before any step of a service it touches. Otherwise a decoy could outrank a true change and the answer key would be ambiguous.
- Magnitudes are `u64` for now; a negative step (a revert) arrives with task 10.6.
- `RevertedFull` and `RevertedPartial` are built in task 10.6, not here.
**New Rust concepts.** `#[derive(Default)]` on an `enum` with `#[default]` on one variant (so `Scenario::default()` is `Single`); a *plan* value (a `Vec` of small structs) instead of `if scenario == ...` scattered through the loop; two independent `SplitMix64` streams.

## Baseline: what today's engine says about the new scenarios (measured 2026-11-27)
Recipe: `synth --seed 4 --services 10 --buckets 100 --fault-bucket 40 --scenario <name>`, then `autopsy-recorder analyze`. These are the gaps tasks 10.3 and 10.4 must close.
| Scenario | Truth | Today's engine | Gap |
|---|---|---|---|
| `two-sites` | currency breaks at bucket 40 (+400), shipping at bucket 60 (+400), a true change each | Both are root candidates and both true changes are ranked (#1 and #2). But shipping's "after" error rate is **27.0%**, not about 40%, because every service is split at the earlier onset | Dilution (10.3: split at each site's own onset). The ranking is a single mixed list (10.3: per-site suspects) |
| `stepwise` | currency +250 at bucket 40, +150 at bucket 55, a true change each | One root, one suspect (the first change). The second stage's change is listed as **AfterOnset**, "not a suspect" | The second step is invisible (10.4: steps and attribution) |
| `shared-change` | currency and shipping both break at bucket 40 because of one change touching both | Both roots found; the change is ranked once, **"on currency" only**; shipping is never mentioned in its row | `explains` / `touches` (10.3) |
A single-culprit incident already works, and the golden test keeps it that way.

## Compatibility proof
- Before any engine change, save `analyze --json` output and the claim results of the shipped postmortems for both sample bundles as golden files under `crates/autopsy-core/tests/golden/`.
- After the change, a test removes the new keys (`sites`, and `touches` / `explains` in each ranking entry) from the new report and requires equality with the golden. The same test requires identical verdict and detail for every existing sample claim.
- `Single` must regenerate the two shipped bundles byte for byte (decoded JSON equal), as the `reverts` task already does for re-encoding.

## Property-based invariants (proptest)
- M1 Determinism: shuffling the order of changes, services and series never changes the report.
- M2 Consistency: a ranked change's `score` equals the maximum score over its `explains` sites; it appears in the `suspects` of every site in `explains` and in no other.
- M3 Steps: sorted by time; the first is at the onset; later ones are at least 3 buckets apart; each non-first rise has size at least `MIN_STEP_PM`; at most 8.
- M4 Attribution: a change explains at most one step per site.
- M5 Bounds: sites <= 16, suspects <= 20 per site.
- M6 Single regression: for every `Single` config the report has one site, `sites[0].service == root_candidates[0]`, and `sites[0].suspects` is ordered like `ranking` restricted to that site.
- M7 Answer keys: `TwoSites` finds exactly the two true sites, each with its true change first; `Stepwise` finds two steps each explained by its own change; `SharedChange` lists the change in `explains` for both roots; `RevertedFull` is `confirmed`, `RevertedPartial` is `partial`.
- M8 The sentence never changes a verdict still holds for the new kinds.
- Mutation checks to run by hand: ignore the per-site split (dilution returns), take the best service only again, drop the unjudged-bucket reset, widen the attribution window to infinity, remove the tier order.

## Viewer, command line, WebAssembly
- `types.ts` mirrors every new field. WebAssembly needs no new code: the JSON gains the fields.
- Suspects panel: with two or more sites, one section per site, each with its own list and "rule out"; with one site, unchanged. A change that explains several sites shows all of them.
- Timeline: steps are marked on the chart of the selected service, with the explaining change.
- Command line: print each site, its steps and its suspects.
- A shipped complex sample (two sites, one multi-service change, one stepwise site) with honest, tampered and wording-lie postmortems.

## Honest limits (also in the requirements)
- A culprit hidden behind a victim is not found. The sketch for a future fix: for a victim Y with an anomalous callee X, compare Y's errors with the errors on its edge to X. Errors beyond what the edge explains point to a fault of Y's own. It needs generated data where failures really propagate (today's generator draws every service's failures independently) and real recordings to tune. Not built.
- Steps use error rates only. Latency steps are not detected.
- Attribution is timing on the same service. Two changes in one window share a step.
- Interaction effects are not modelled.
- Thresholds (100 per mille, 120 s, 800 / 200 recovery) are guesses tuned on synthetic data; the real recording is the first honest test.

## Open questions (answer with real data)
1. Do real flag flips in the demo produce clean steps, or ramps? A ramp could look like several small steps or none.
2. Is 120 s the right window when the demo's metrics lag?
3. Can one recording hold two flags flipped at different times without them interfering (shared services)?
4. Do victims need their own onset split after all (the dilution limit above)?

## Amendment (2026-11-28): step detection uses a z-test, not MAD

The plateau/MAD detector described above was replaced. On real-looking data it missed +150 steps and invented steps. The shipped detector (`steps.rs`) uses binary segmentation: split the judged buckets where a two-proportion z-test on pooled (errors, requests) is largest, keep a split if the jump is at least `MIN_STEP_PM` (100) and z squared is at least `STEP_Z_SQUARED` (16), with at least 3 judged buckets on each side, at most `MAX_STEPS_PER_SITE` (8) steps, integer maths only. Requirement 40's "MAD_FACTOR" text is superseded by this.

A new generator scenario, `Complex`, combines everything: site A in two stages, site B broken by a deploy that also touches a healthy service, and a rollback of that deploy.
