# Tasks: 03 — Deterministic analysis engine

- [x] 1. `analysis.rs`: baseline, detection, root candidates, ranking, evidence, report types
- [x] 2. Unit tests: median/MAD, persistence, score curve, integer rates
- [x] 3. Property tests against the generator (finds injected cause; deterministic; exclusion monotone)
- [x] 4. Mutation checks: persistence, service matching (found and fixed a weak decoy in `synth.rs`)
- [x] 5. Edge cases: healthy window, window shorter than the baseline
- [x] 6. Cycle tests with hand-built cyclic bundles (earliest onset wins; equal onsets name both)
- [ ] 7. Tune thresholds on real OTel Demo recordings (blocked on the recorder, spec 05)
