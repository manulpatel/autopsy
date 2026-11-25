# Tasks: 01 — Core model and mergeable latency histogram

Defaults chosen for the design's open questions: latency in microseconds,
10-second buckets, keep the explicit `count` field in `RedStats`.

- [x] 1. Add dependencies to `autopsy-core`: `serde` (derive), `proptest` (dev). _Req: R7.3, R7.4_
- [x] 2. `ids.rs`: `ServiceId`, `EdgeKey` with ordering and serde. _Req: R1_
- [x] 3. `time.rs`: `BUCKET_SECS`, `BucketTs`, floor-to-bucket from secs and nanos. _Req: R2_
  - [x] 3.1 Property test P11 (bucket contains the timestamp, negatives included)
- [x] 4. `histogram.rs`: `bucket_index`, `bucket_bounds`, `LogHistogram::{record, record_n, merge, count}`. _Req: R3, R4_
  - [x] 4.1 Property tests P1, P2, P3 (+ buckets tile the whole `u64` range)
  - [x] 4.2 Property tests P4–P8 (merge laws, split/merge equivalence, count)
- [x] 5. `Permille` and `LogHistogram::quantile`. _Req: R5_
  - [x] 5.1 Property test P9 (same bucket as exact nearest-rank quantile)
- [x] 6. `red.rs`: `RedStats::{record, merge, error_rate}` with private fields. _Req: R6_
  - [x] 6.1 Property test P10 (`errors <= count`, `count == hist.count()`)
- [x] 7. Wire up `lib.rs`; run fmt, clippy `-D warnings`, tests, wasm32 check. _Req: R7_
