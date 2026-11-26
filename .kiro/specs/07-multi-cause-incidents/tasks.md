# Tasks: 07 — Multi-cause incidents

Estimates are rough guesses,
not measurements. Each task ends with: fmt, clippy `-D warnings`, tests with
`--all-features`, the wasm32 check without features and a
local commit. Hand-mutate the new rules (commit first, restore from a copy).

- [x] 10.1 **Goldens first (done 2026-11-26).** `crates/autopsy-core/tests/golden/{shop-outage,big-outage}.json` hold today's report and the claim results of the three shipped postmortems per sample, written by the engine before any spec 07 change. `tests/golden.rs` compares today's output (minus the new fields) with them, and `synth.rs` has a test that the default scenario still regenerates both shipped bundles. Mutation results: a changed score and a changed claim sentence are caught by the goldens; a looser `PERSISTENCE` is caught only by a unit test; a looser `MIN_ERROR_JUMP_PM` (150 to 100) is caught by NOTHING, because the samples are too clean (see 10.2 and 10.4).
- [ ] 10.2 **Generator scenarios and answer keys.** `FaultStep`, `Scenario`, `TruthSite`, `TruthStep`; scenarios `TwoSites`, `Stepwise`, `SharedChange`; `Single` unchanged byte for byte. Properties: determinism, valid bundles, the answer key matches the data (the faults really show in the numbers), independent pairs are independent. Add a `noise` option (extra random wobble on each bucket's error rate; `Single` with noise 0 stays byte-identical) so threshold rules are tested against messy data.
- [ ] 10.3 **Fault sites and per-site suspects.** `sites`, per-site split of before/after, `touches`, `explains`, caps, notes. The golden test must still pass. Update the command-line output and `types.ts`. Properties M2, M5, M6; scenario tests for `TwoSites` and `SharedChange`.
- [ ] 10.4 **Steps and attribution.** Step detection and attribution as designed; `Stepwise` tests; properties M3, M4; mutation checks. Required: changing `MIN_STEP_PM` AND the existing `MIN_ERROR_JUMP_PM` (150 to 100) must each make at least one test fail, using noisy scenarios. Today nothing catches the second one.
- [ ] 10.5 **Claims.** `fault_site`, `site_cause`, `step_rise` and their wording rules; parser limits; wasm test; property M8.
- [ ] 10.6 **Revert evidence.** `RevertEvidence`, recovery maths, tier order, `RecoveredAfterRevert`; `RevertedFull` / `RevertedPartial` scenarios; sample with a revert.
- [ ] 10.7 **Viewer and complex sample.** Suspects grouped by site, steps on the timeline, shipped complex sample with three postmortems, extend `scripts/browser-check.mjs`.
- [ ] 10.8 **README limits and write-up lines.**

## Cut order if time runs short
1. 10.7 viewer polish (keep the data in the JSON and the command line).
2. 10.6 partial/none tiers (keep a plain `confirmed` / `no_revert` split), then 10.6 entirely.
3. Never cut 10.1, 10.2, 10.3, 10.4, 10.5: sites, steps and claims are the point of this spec.
