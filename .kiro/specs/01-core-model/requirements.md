# Requirements: 01 — Core model and mergeable latency histogram

## Introduction
`autopsy-core` needs a small set of plain data types that every later part of
Autopsy builds on: who a service is, which 10-second time bucket an event
belongs to, and the RED statistics (Rate, Errors, Duration) for that service
in that bucket. The latency part is a histogram that can be merged, so stats
from many spans, buckets or files can be combined without keeping raw spans.

All types live in the pure core: no tokio, no filesystem, no network, no
system clock, and they must compile to `wasm32-unknown-unknown`.

## Glossary
- **Span**: one timed step of a request inside one service (has start, end, status).
- **RED stats**: request count, error count, and latency distribution.
- **Bucket**: a fixed 10-second time window, identified by its start second.
- **Quantile / pN**: the value below which N% of observations fall (p95 = 95%).
- **Merge**: combine two summaries so the result equals the summary of all
  observations from both.

## Requirements

### R1 — Service identity
**User story:** As the aggregator, I want a typed service identifier so that
service names cannot be confused with other strings.
1. THE system SHALL provide a `ServiceId` type wrapping the OTel `service.name` string.
2. THE `ServiceId` type SHALL have a total ordering, so collections of services sort deterministically.
3. THE system SHALL provide an `EdgeKey { caller, callee }` type made of two `ServiceId`s, also totally ordered.

### R2 — Time buckets
**User story:** As the aggregator, I want every span assigned to exactly one 10-second bucket so that stats line up across services.
1. THE system SHALL provide a `BucketTs` type holding the bucket start as whole Unix seconds (`i64`).
2. WHEN given a timestamp in Unix nanoseconds, THE system SHALL return the bucket whose start is that time rounded down to a multiple of 10 seconds.
3. THE bucket width SHALL be a single named constant (`BUCKET_SECS = 10`).
4. THE system SHALL NOT read the system clock; time is always an input.

### R3 — Recording latencies
**User story:** As the aggregator, I want to record a span's latency into a fixed-size summary so that memory does not grow with traffic.
1. THE system SHALL provide a `LogHistogram` that records latencies in microseconds (`u64`).
2. THE histogram SHALL use fixed bucket boundaries computed with integer arithmetic only (no floating point), so native and WASM builds place every value in the same bucket.
3. THE histogram SHALL represent every `u64` value (0 through `u64::MAX`) without error or panic.
4. THE relative width of every bucket SHALL be at most 12.5% of its lower bound (values below 8 µs are exact).
5. WHEN a count would overflow `u64`, THE histogram SHALL saturate at `u64::MAX` instead of wrapping or panicking.
6. THE histogram SHALL store only non-empty buckets, so an idle service costs almost nothing in a bundle.

### R4 — Merging
**User story:** As the exporter and analyzer, I want to merge histograms and RED stats so that I can combine buckets, edges or files.
1. THE system SHALL provide `merge(&mut self, other: &Self)` for `LogHistogram` and `RedStats`.
2. Merging SHALL be commutative: `a ⊕ b == b ⊕ a`.
3. Merging SHALL be associative: `(a ⊕ b) ⊕ c == a ⊕ (b ⊕ c)`.
4. Merging with an empty summary SHALL leave the summary unchanged.
5. Recording values into one histogram SHALL give the same result as recording them into two histograms and merging.

### R5 — Quantiles
**User story:** As the analyzer, I want p50/p95/p99 latency for a bucket so that I can detect latency anomalies.
1. THE system SHALL provide `quantile(q)` where `q` is given in per-mille (thousandths) as an integer type, e.g. p95 = 950.
2. IF the histogram is empty, THEN `quantile` SHALL return `None`.
3. THE quantile SHALL use the nearest-rank definition: rank = ⌈count × q / 1000⌉, clamped to [1, count], computed with integer arithmetic that cannot overflow.
4. THE returned value SHALL lie in the same histogram bucket as the exact nearest-rank quantile of the raw values.
5. IF `q` is greater than 1000, THEN construction of the per-mille value SHALL fail rather than silently clamp.

### R6 — RED stats
**User story:** As the aggregator, I want one value that holds count, errors and latency for a service in a bucket.
1. THE system SHALL provide `RedStats { count, errors, hist }` with `record(latency_us, is_error)`.
2. THE invariant `errors <= count` SHALL always hold.
3. THE invariant `count == hist.count()` SHALL always hold.
4. THE system SHALL provide `error_rate()` returning `None` when `count == 0`.

### R7 — Portability and quality
1. THE crate SHALL compile with `cargo check -p autopsy-core --target wasm32-unknown-unknown`.
2. THE crate SHALL contain no `.unwrap()`, `.expect()` or `unsafe` outside tests.
3. All types SHALL derive `serde::Serialize`/`Deserialize` so later specs can put them in bundles.
4. Requirements R3–R6 invariants SHALL be checked by `proptest` property tests.
