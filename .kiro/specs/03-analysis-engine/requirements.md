# Requirements: 03 — Deterministic analysis engine

## Introduction
Given a validated `Bundle`, find which service broke first and rank the change
events that could have caused it. Deterministic, integer-based, no clock, so the
recorder and the browser (WebAssembly) produce identical reports.

## Requirements

### R1 — Baseline
1. THE engine SHALL treat the first 10 buckets of the window as the normal baseline.
2. IF a service has fewer than 20 baseline requests, THEN it SHALL be reported as `no_baseline` and never flagged.

### R2 — Detection
1. A bucket SHALL be anomalous if its error rate (per mille) is at least the baseline rate plus max(150, 4 x MAD of the baseline bucket rates), OR its median latency is at least 150% of the baseline median.
2. Buckets with fewer than 5 requests, or missing buckets, SHALL count as not anomalous.
3. A service's onset SHALL be the first bucket of the first run of at least 3 consecutive anomalous buckets.

### R3 — Root candidates
1. A root candidate SHALL be an anomalous service none of whose callees is anomalous.
2. IF every anomalous service has an anomalous callee (a call cycle), THEN the services with the earliest onset SHALL be the candidates and the report SHALL say so in `notes`.
3. The incident onset SHALL be the earliest onset among root candidates.

### R4 — Ranking changes
1. A change SHALL be a suspect only if it touches a root candidate and happened no later than the end of that service's onset bucket.
2. Its score SHALL be `1000 * 60 / (60 + seconds_before_onset)`, an integer in 0..=1000.
3. Suspects SHALL be sorted by score descending, then by change id.
4. Every non-suspect SHALL be listed with a reason: `excluded`, `no_matching_service`, `after_onset`.
5. Changes named in `excluded` SHALL never be ranked, and excluding SHALL NOT change any other change's score.

### R5 — Evidence
1. FOR every service the report SHALL give pooled requests, errors, error rate, p50 and p95 latency before and from the incident onset.
2. FOR every service the report SHALL list up to 3 example failed trace ids from the incident period.

### R6 — Robustness and determinism
1. `analyze` SHALL NOT panic on any valid `Bundle`, including windows shorter than the baseline, empty bundles and call cycles.
2. The same bundle and exclusions SHALL always produce the same report.
3. All thresholds SHALL be named constants in one place.

### R7 — Accuracy on known incidents
1. FOR any generated incident (3-12 services, 30-60 buckets, 20-200 requests per bucket, any fault bucket), THE engine SHALL name exactly the injected root service, find the true onset bucket, and rank the true change first.
2. A decoy change on another service that is CLOSER in time than the true change SHALL NOT outrank it.

### Known limits (documented, not fixed)
- The window must begin with at least 10 healthy buckets.
- Two unrelated simultaneous faults are not separated (both become candidates).
- Changes with no telemetry footprint cannot be ranked.
- Fixed thresholds: tuned on synthetic data, not yet on real OTel Demo recordings.
