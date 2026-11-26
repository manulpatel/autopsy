# Tasks: 07 — Multi-cause incidents

Estimates are rough guesses,
not measurements. Each task ends with: fmt, clippy `-D warnings`, tests with
`--all-features`, the wasm32 check without features and a
local commit. Hand-mutate the new rules (commit first, restore from a copy).

- [ ] 10.1 **Goldens first.** Save the current engine's `analyze --json` report and the claim results of every shipped sample postmortem for both sample bundles under `crates/autopsy-core/tests/golden/`. Add `tests/golden.rs` that compares today's output to them (it passes now, before any change). Add the "Single regenerates the shipped samples" test.
- [ ] 10.2 **Generator scenarios and answer keys.** `FaultStep`, `Scenario`, `TruthSite`, `TruthStep`; scenarios `TwoSites`, `Stepwise`, `SharedChange`; `Single` unchanged byte for byte. Properties: determinism, valid bundles, the answer key matches the data (the faults really show in the numbers), independent pairs are independent.
- [ ] 10.3 **Fault sites and per-site suspects.** `sites`, per-site split of before/after, `touches`, `explains`, caps, notes. The golden test must still pass. Update the command-line output and `types.ts`. Properties M2, M5, M6; scenario tests for `TwoSites` and `SharedChange`.
- [ ] 10.4 **Steps and attribution.** Step detection and attribution as designed; `Stepwise` tests; properties M3, M4; mutation checks.
- [ ] 10.5 **Claims.** `fault_site`, `site_cause`, `step_rise` and their wording rules; parser limits; wasm test; property M8.
- [ ] 10.6 **Revert evidence.** `RevertEvidence`, recovery maths, tier order, `RecoveredAfterRevert`; `RevertedFull` / `RevertedPartial` scenarios; sample with a revert.
- [ ] 10.7 **Viewer and complex sample.** Suspects grouped by site, steps on the timeline, shipped complex sample with three postmortems, extend `scripts/browser-check.mjs`.
- [ ] 10.8 **README limits and write-up lines.**

## Cut order if time runs short
1. 10.7 viewer polish (keep the data in the JSON and the command line).
2. 10.6 partial/none tiers (keep a plain `confirmed` / `no_revert` split), then 10.6 entirely.
3. Never cut 10.1, 10.2, 10.3, 10.4, 10.5: sites, steps and claims are the point of this spec.
