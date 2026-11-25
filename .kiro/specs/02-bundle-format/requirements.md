# Requirements: 02 — `.autopsy` bundle format and synthetic incident generator

## Introduction
An incident must travel as one small file. The recorder writes it, and the
browser viewer (running the same Rust code as WebAssembly) reads it. Anyone can
open a bundle, including bundles from strangers, so reading one must be safe
even when the file is corrupt or hostile.

This spec also adds a deterministic generator that builds a fake incident with
a known cause. Later specs need it as test data: the analysis engine (spec 03)
can only be tested if we know in advance which change caused the failure.

Everything lives in `autopsy-core`: no tokio, no `std::fs`, no `std::net`, no
system clock. It must compile to `wasm32-unknown-unknown`.

## Glossary
- **Bundle**: the in-memory, validated incident (`Bundle`).
- **Window**: the half-open time range `[start, end)` an incident covers, made of whole 10-second buckets.
- **Series entry**: the `RedStats` of one service in one bucket.
- **Edge entry**: the `RedStats` of one call edge (caller → callee) in one bucket.
- **Change event**: a recorded alteration (feature-flag flip, deploy, config change) at a moment in time.
- **Exemplar**: a few example trace IDs of failed requests, kept as evidence.
- **Gzip bomb**: a tiny compressed file that expands to gigabytes.
- **Ground truth**: the known cause of a synthetic incident.

## Requirements

### R1 — Change events
**User story:** As the analyzer, I want change events as typed data so that I can rank them as suspects.
1. THE system SHALL provide `ChangeId` (a string newtype), `ChangeKind` (`FeatureFlag`, `Deploy`, `Config`, `Other`) and `ChangeEvent { id, at_unix_secs, services, kind, description }`, where `services` is the list of services the change affects (a deploy can touch several).
2. THE system SHALL provide `TraceId`, holding exactly 32 lowercase hexadecimal characters.
3. IF a `TraceId` is built from any other string, THEN construction SHALL fail with an error instead of accepting it.
4. THE time of a change event SHALL be stored as whole Unix seconds; it SHALL NOT be read from a clock.

### R2 — Bundle contents
**User story:** As the viewer, I want one value that holds everything about an incident.
1. THE `Bundle` SHALL contain: a format version, a window, series entries, edge entries, change events and exemplar entries.
2. THE bundle SHALL store collections as sorted vectors of entries. THE bundle SHALL NOT use maps keyed by structs, because JSON object keys must be strings.
3. THE bundle's fields SHALL be private; read access SHALL go through getter methods.
4. A series entry SHALL be identified by `(service, bucket)`, an edge entry by `(edge, bucket)`, and an exemplar entry by `(service, bucket)`.

### R3 — Validation ("parse, don't validate")
**User story:** As any code holding a `Bundle`, I want a guarantee that it is well-formed, so that I never re-check it.
1. THE only ways to obtain a `Bundle` SHALL be `Bundle::new` and the decode functions; `Bundle` SHALL NOT implement `Deserialize`.
2. WHEN `Bundle::new` receives entries in any order, THE system SHALL sort them by their identifying key, so equal content always gives an equal `Bundle`.
3. IF the window is empty (`start >= end`) or longer than 2,880 buckets, THEN `Bundle::new` SHALL return an error.
4. IF a series, edge or exemplar entry has a bucket outside the window, THEN `Bundle::new` SHALL return an error.
5. IF two entries share the same identifying key, THEN `Bundle::new` SHALL return an error.
6. IF any `RedStats` breaks `errors <= count` or `count == hist.count()`, or any histogram is internally inconsistent, THEN `Bundle::new` SHALL return an error.
7. IF an edge has the same service as caller and callee, THEN `Bundle::new` SHALL return an error. Cycles between different services SHALL be allowed.
8. IF two change events share an id, THEN `Bundle::new` SHALL return an error. Change events MAY lie outside the window, because a change just before the window can be the cause.
9. IF a change event lists no services, more than 16 services, or the same service twice, THEN `Bundle::new` SHALL return an error. WHEN it accepts a change event, THE system SHALL store its services sorted.
10. IF the window start or end, or any entry's bucket, is not a multiple of 10 seconds, THEN `Bundle::new` SHALL return an error. (A hostile file can contain any integer.)
11. IF any limit in R5 is exceeded, THEN `Bundle::new` SHALL return an error naming the limit.

### R4 — Encoding and decoding
**User story:** As the recorder and the viewer, I want to turn a bundle into bytes and back.
1. THE system SHALL encode a bundle as JSON compressed with gzip, and decode it back.
2. FOR ALL valid bundles, `decode(encode(b))` SHALL equal `b`.
3. THE JSON bytes produced for a given bundle SHALL be identical on every run and every platform.
4. THE system SHALL provide a function that returns the bundle as pretty-printed JSON for humans.
5. THE codec SHALL use only `std::io::Read` / `Write` on in-memory buffers, never files or sockets.

### R5 — Safe handling of untrusted input
**User story:** As a person opening a stranger's file, I want it to fail cleanly instead of crashing my browser tab.
1. THE decoder SHALL stop reading after 64 MiB of decompressed data and return a "too large" error.
2. THE decoder SHALL NOT produce more than the limit plus one byte of decompressed data. (The buffer's spare capacity can be larger than the data; peak memory is therefore a small multiple of the limit, not unbounded.)
3. THE system SHALL limit entries: at most 100,000 series entries, 100,000 edge entries, 1,000 change events, 3 trace IDs per exemplar entry.
4. THE system SHALL limit text: service names at most 128 bytes, change descriptions at most 200 bytes, change ids at most 64 bytes.
5. FOR ALL byte inputs, including random and corrupted ones, `decode` SHALL return `Ok` or `Err` and SHALL NOT panic.

### R6 — Versioning
**User story:** As a user with an old or new file, I want a clear message instead of a confusing parse error.
1. THE bundle format SHALL carry a `version` number; this spec defines version 1.
2. WHEN a file declares a version other than 1, THE decoder SHALL return an `UnsupportedVersion` error that states the version found and the version supported, even if the rest of the file would not parse.
3. THE version SHALL be checked before the rest of the file is interpreted.

### R7 — Consistency checks on the stats types
**User story:** As the bundle validator, I want the spec 01 types to tell me whether they are consistent, because serde can build an inconsistent one from a hostile file.
1. THE system SHALL provide `LogHistogram::is_consistent` returning true only if: every bucket index is below `NUM_BUCKETS`, no stored count is zero, and the cached total equals the saturating sum of the bucket counts.
2. THE system SHALL provide `RedStats::is_consistent` returning true only if `errors <= count`, `count == hist.count()`, and the histogram is consistent.
3. Values built through the public API SHALL always be consistent (checked by property test).

### R8 — Synthetic incident generator
**User story:** As an engine author, I want fake incidents with a known cause, so that I can test the engine automatically.
1. THE generator SHALL take a configuration `{ seed, services, buckets, fault_bucket, requests_per_bucket }` and return a bundle plus its ground truth `{ root_service, change_id, onset }`.
2. FOR the same configuration, THE generator SHALL produce an identical result on every run and every platform.
3. THE generator SHALL NOT use the `rand` crate, files, threads or the clock; it SHALL use a small hand-written integer random number generator.
4. THE generator SHALL build a call graph of 3 to 12 services in which every service is reachable from service 0 (`gateway`), including some services with two callers.
5. BEFORE the fault bucket, every service SHALL show only a low background error rate (configured between 0.5% and 1.5%; measured rates vary with sample size).
6. FROM the fault bucket, THE root service SHALL show a high error rate and higher latency, and its callers SHALL show a weaker, decaying effect with distance.
7. THE generator SHALL include one change event on the root service that happens 15 to 45 seconds before the fault bucket, which is the ground-truth cause. Its position among the changes and its id SHALL NOT reveal that it is the cause.
8. THE generator SHALL include decoy change events, including one near-miss decoy 2 to 10 seconds before the onset (CLOSER in time than the true cause) on services other than the root, and one or two far decoys at least 120 seconds from the onset (a far decoy MAY touch the root service and MAY touch two services).
9. THE generator SHALL attach exemplar trace IDs to entries that contain errors.
10. IF the configuration is out of range (services 3–12, buckets 30–360, fault_bucket 10 ≤ f ≤ buckets−10, requests_per_bucket 20–2,000), THEN `generate` SHALL return an error.
11. THE bundle returned SHALL always pass validation.
12. THE generator SHALL be compiled only when the Cargo feature `synth` is enabled. WITHOUT the feature (the default), the library and the WebAssembly build SHALL NOT contain it.

### R9 — Example program
**User story:** As a user, I want to create a `.autopsy` file from the command line and look inside it.
1. THE repository SHALL contain an example `synth` that writes a generated incident to a file (default `synthetic.autopsy`).
2. THE example SHALL accept `--seed`, `--services`, `--out` and `--json` (print the JSON instead of writing a file).
3. THE example SHALL print the ground truth and the compressed size.
4. THE example SHALL NOT be part of the library, so the library stays free of `std::fs`.
5. THE example SHALL declare `required-features = ["synth"]`, so it is built only when the feature is on.

### R10 — Portability and quality
1. THE crate SHALL still compile with `cargo check -p autopsy-core --target wasm32-unknown-unknown`.
2. THE crate SHALL contain no `.unwrap()`, `.expect()` or `unsafe` outside tests.
3. Errors SHALL be typed (`thiserror`); one error enum SHALL cover the codec and one SHALL cover validation.
4. THE default synthetic bundle (8 services, 90 buckets, 100 requests per bucket) SHALL encode to less than 500 KB.
5. Properties for R2–R8 SHALL be checked with `proptest`.
6. THE test hook and CI SHALL run tests and clippy with `--all-features` (so the `synth` tests run), and the WebAssembly check SHALL run WITHOUT features (to prove the lean build compiles).
