# Requirements: 07 — Multi-cause incidents

## Introduction
Real incidents rarely have one culprit. Two independent services can break in
the same window, one service can get worse in stages as several changes land,
and one deploy can touch several services at once. Today the engine finds
several root candidates, but the rest of the pipeline (the before/after
numbers, one score per change, the claim checker) assumes a single story.
This spec makes every layer say the right thing when there are several
culprits, without changing a single answer for single-culprit incidents.

## Glossary
- **Fault site**: a service that broke on its own: anomalous, with no anomalous callee. (The code calls it a root candidate; a site is the richer view of one.)
- **Suspect**: a change that touches a fault site and happened before that site's onset.
- **Step**: a lasting jump (or drop) in a fault site's error rate. The onset is the first step.
- **Plateau**: the stretch of buckets between two steps, where the rate stays about level.
- **Explained by**: the change(s) on that service close enough before a step to be its candidate cause.
- **Golden file**: a saved copy of today's output, used to prove nothing changed by accident.

## Requirements

### R1 — Fault sites
1. The report SHALL list every fault site, sorted by onset then name, at most `MAX_FAULT_SITES` (16). If there are more, the first 16 are listed and a note says so.
2. Each site SHALL carry: service, onset, signal, steps (R3) and suspects (R2).
3. For a service that is a fault site, `before` and `after` in `services` SHALL be split at its own onset. For every other service they SHALL stay split at the incident onset, as today.
4. All existing report fields (`incident_onset`, `root_candidates`, `ranking`, `unranked`, `services`, `notes`) SHALL keep their meaning. New fields are only added.
5. With exactly one fault site, every existing field SHALL equal today's value (checked against golden files, R8).

### R2 — Several changes, several services
1. A change that touches several services SHALL be scored separately at every fault site it touches.
2. A `RankedChange` SHALL keep its best match in `service`, `seconds_before_onset` and `score` (as today) and gain `touches` (every service it names) and `explains` (every fault site it is a suspect for), both sorted.
3. Each site SHALL list its own `suspects`, best first (score at that site, then change id), at most `MAX_SUSPECTS_PER_SITE` (20).
4. A change SHALL be `unranked` only if it is a suspect for no site (same reasons as today).
5. Several suspects on one site SHALL all be listed. A lower score never removes a change.

### R3 — Steps: several causes on one service
1. For a fault site whose signal is errors or both, the engine SHALL find steps in the per-bucket error rate. A new step needs 3 judged buckets in a row on the same side of the current plateau, each at least `max(MIN_STEP_PM, MAD_FACTOR x plateau wobble)` away from the plateau level. Up and down steps both count.
2. A step SHALL carry: start time, `from` and `to` levels in per mille, the signed rise, and `explained_by`.
3. The first step is the onset. At most `MAX_STEPS_PER_SITE` (8) steps per site; extra steps are dropped with a note.
4. A latency-only site SHALL have no steps and a note.
5. Integer maths only; levels use the same lower-middle median as the rest of the engine.

### R4 — Attribution of steps
1. A step at time T is explained by every change that touches the site and lies in `[T - STEP_WINDOW_SECS, T + 10]`.
2. A change SHALL explain at most one step per site: the earliest step whose window holds it.
3. A step with no change in its window SHALL have an empty `explained_by`. For steps after the first, a note says "unexplained step".
4. Attribution is a hypothesis from timing on the same service. Two changes inside one window explain the step jointly; the engine does not split the effect.

### R5 — Revert evidence
1. For a suspect T at site S that was undone by a change R (`R.reverts = T`), the engine SHALL measure recovery: the drop in plateau level across R, as a share of the rise above baseline, in per mille (0 to 1000).
2. Evidence on each suspect SHALL be one of: `confirmed` (recovery >= 800 and the level after is not anomalous), `partial` (200 to 799), `none` (< 200), `no_data` (revert outside the window, or fewer than 3 judged buckets after it), `no_revert`.
3. Within a site, order SHALL be: `confirmed`, `partial`, then `no_revert` and `no_data` together, then `none`; inside a tier by score. Incidents without reverts are therefore ordered exactly as today.
4. Revert evidence is a coincidence-prone hypothesis and the viewer SHALL say so.

### R6 — Claims
1. New check kinds (additive; old postmortems still parse):
   - `fault_site { service }`: supported if the service is a fault site; contradicted if it exists and is not, saying why (healthy, or a victim of a named callee); unverifiable if unknown or no incident.
   - `site_cause { service, change_id }`: supported if the change is first in that site's suspects; contradicted if another is first, or the change is not a suspect there; unverifiable if the change or service is unknown.
   - `step_rise { service, change_id, per_mille, tolerance_per_mille }`: supported if the change explains an up step at that site whose rise is within tolerance; contradicted if it explains a step with another rise, or no step; unverifiable if the service is not a site, the change is unknown, or the site has no steps.
   - `recovered_after_revert { change_id }`: change_id is the change that was undone. Supported on `confirmed`; contradicted on `partial` or `none`, with the recovery shown; unverifiable on `no_revert`, `no_data` or an unknown change.
2. `root_cause` and `top_change` SHALL keep their exact meaning (the top service, the top change overall).
3. Tolerances are capped at parse time as today (error-rate points 100 per mille).
4. The wording check SHALL cover the new kinds: the service and the change id must be named; `step_rise` also compares the percentage.

### R7 — Synthetic incidents with answer keys
1. `SynthConfig` gains `scenario`, default `Single`. `Single` SHALL produce exactly today's incident for every config (checked against the two shipped sample files).
2. New scenarios: `TwoSites` (two independent faults, different services and times), `Stepwise` (one service, two changes, two steps), `SharedChange` (one change touches two services, both fault), `Reverted` (a fault, then a revert with full or partial recovery).
3. Every scenario SHALL return an answer key: the sites, each site's true change(s), the steps, and (for `Reverted`) the recovery.
4. Same config, same bytes.

### R8 — Compatibility proof
1. A golden report is saved from today's engine for both shipped samples BEFORE any engine change. After the change, the report minus the new fields SHALL equal the golden.
2. Existing sample postmortems SHALL give the same verdicts and details as today.

### R9 — Surfaces
1. `web/src/types.ts` mirrors the new fields; the WebAssembly output carries them.
2. The viewer groups suspects by site when there are two or more sites, and draws steps on the timeline. With one site it looks as today.
3. A shipped complex sample (two sites, one multi-service change, one stepwise site) with honest, tampered and wording-lie postmortems.
4. The command-line tool prints the sites and steps.

### R10 — Bounds and determinism
Sites <= 16, steps per site <= 8, suspects per site <= 20. Every collection is sorted or a `BTreeMap`. Input order of changes, services and buckets never changes the report.

### Known limits (must appear in the README)
- A culprit hidden behind a victim is NOT found. If service Y is anomalous only because its callee X broke, but Y also has its own fault, Y is not a fault site. Finding it needs residual analysis on edge statistics and data where failures really propagate. Not built.
- Steps use the error rate only. Latency-only sites get one onset and no steps.
- Interaction effects (A harmless alone, harmful together with B) are not modelled.
- The step window and thresholds are tuned on synthetic data.
- Two changes inside one window explain a step jointly; the effect is not split.
- Victims of a later fault keep the incident-onset split, so their before/after numbers can be diluted.
