# Design: 02 — `.autopsy` bundle format and synthetic incident generator

## Learn first (plain words)

**1. A file from a stranger is untrusted input.**
Anyone can hand you an `.autopsy` file, and the viewer opens it inside a
browser tab. A hostile or corrupt file must produce a polite error, never a
crash or a frozen tab. Two attacks matter here:
- *Gzip bomb*: a 1 KB file that expands to 1 GB. Naive code calls "decompress
  everything into memory" and the tab dies. We read through a counter that
  stops at a limit.
- *Lying data*: the file claims `errors = 50, count = 10`. serde happily builds
  that value, because serde only checks shapes, not meaning. So we check
  meaning ourselves.

**2. "Parse, don't validate."**
Instead of passing around a loosely-checked blob and re-checking it everywhere,
we turn raw data into a *different type* that can only exist if it is valid.
`RawBundle` = what the file says (unchecked). `Bundle` = checked. If a function
takes a `Bundle`, it never re-checks. This is the "make illegal states
unrepresentable" idea. In Rust it costs one extra struct and gives a compiler-enforced guarantee.

**3. Typed errors.**
A function that can fail returns `Result<T, E>`. We define `E` as an enum with
one variant per failure, using the `thiserror` crate, so callers (and tests)
can say "this must fail with `UnsupportedVersion`", not "it failed somehow".
`#[from]` lets the `?` operator convert a lower-level error into ours
automatically.

**4. A seed makes randomness repeatable.**
A pseudo-random number generator (PRNG) is a formula: same starting number
(the *seed*) gives the same sequence forever. We use one so that
"incident #7" is the same incident on your Mac, in CI and in the browser.

**5. Versioning.**
Files outlive programs. Version 1 files will meet version 2 programs and vice
versa. We put a number in the file and check it *first*, so the message is
"this file is version 2, I understand version 1" rather than a confusing
"missing field `foo`".

---

## Overview

New files in `crates/autopsy-core/src/`:

| File | Contents |
|---|---|
| `change.rs` | `ChangeId`, `ChangeKind`, `ChangeEvent`, `TraceId` |
| `bundle.rs` | `Window`, entry types, `Bundle`, `Bundle::new`, getters, limits |
| `codec.rs` | `encode`, `decode`, `decode_with_limit`, `to_json_pretty` |
| `error.rs` | `ValidationError`, `BundleError` |
| `synth.rs` | `SplitMix64` (private), `SynthConfig`, `Truth`, `SynthIncident`, `generate` |

Small additions to spec 01 files: `LogHistogram::is_consistent` and
`RedStats::is_consistent`.

New outside the library: `crates/autopsy-core/examples/synth.rs`.

New dependencies (all pure Rust, WASM-safe, latest versions checked on
crates.io today):

| Crate | Version | Why |
|---|---|---|
| `serde_json` | 1.0.154 | JSON text. No `unsafe` needed from us, works in WASM |
| `flate2` | 1.1 (latest 1.1.11) | gzip. Default backend `miniz_oxide` is pure Rust, so no C compiler is needed and it builds for WASM |
| `thiserror` | 2.0.21 | Derive `Error` + `Display` for our error enums |

`rand` is deliberately **not** added (see Decisions).

---

## Data model

### `change.rs`

```rust
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ChangeId(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind { FeatureFlag, Deploy, Config, Other }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeEvent {
    pub id: ChangeId,
    pub at_unix_secs: i64,       // whole seconds; changes don't need 10 s buckets
    pub services: Vec<ServiceId>, // services this change affects (1..=16, stored sorted)
    pub kind: ChangeKind,
    pub description: String,     // e.g. "paymentFailure: off -> on"
}

/// 32 lowercase hex characters, the form OTLP trace ids take as text.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct TraceId(String);
impl TraceId { pub fn parse(s: &str) -> Result<Self, ValidationError>; pub fn as_str(&self) -> &str; }
```
`ChangeEvent` has public fields: it is plain data, and `Bundle::new` checks
the things that matter (unique ids, lengths). `TraceId` validates when built
and when deserialized (`try_from`), so an invalid one can't exist in memory.
(`try_from` errors reach callers as a text message inside `BundleError::Json`,
which is fine for this one field.)

### `bundle.rs`

```rust
pub const BUNDLE_FORMAT_VERSION: u32 = 1;   // moves here from lib.rs (still re-exported)

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window { pub start: BucketTs, pub end: BucketTs }   // half-open [start, end)
impl Window { pub fn bucket_count(&self) -> u32; pub fn contains(&self, b: BucketTs) -> bool; }

pub struct SeriesEntry   { pub service: ServiceId, pub bucket: BucketTs, pub stats: RedStats }
pub struct EdgeEntry     { pub edge: EdgeKey,      pub bucket: BucketTs, pub stats: RedStats }
pub struct ExemplarEntry { pub service: ServiceId, pub bucket: BucketTs, pub error_traces: Vec<TraceId> }
// all three: Debug, Clone, PartialEq, Eq, Serialize, Deserialize

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]      // note: NO Deserialize
pub struct Bundle {
    version: u32,
    window: Window,
    series: Vec<SeriesEntry>,       // sorted by (service, bucket), unique
    edges: Vec<EdgeEntry>,          // sorted by (edge, bucket), unique
    changes: Vec<ChangeEvent>,      // sorted by (at_unix_secs, id), unique id
    exemplars: Vec<ExemplarEntry>,  // sorted by (service, bucket), unique
}

impl Bundle {
    pub fn new(window: Window, series: Vec<SeriesEntry>, edges: Vec<EdgeEntry>,
               changes: Vec<ChangeEvent>, exemplars: Vec<ExemplarEntry>)
               -> Result<Bundle, ValidationError>;
    pub fn window(&self) -> Window;
    pub fn series(&self) -> &[SeriesEntry];
    pub fn edges(&self) -> &[EdgeEntry];
    pub fn changes(&self) -> &[ChangeEvent];
    pub fn exemplars(&self) -> &[ExemplarEntry];
}
```

### Why vectors of entries, not maps?
The natural shape is `BTreeMap<ServiceId, BTreeMap<BucketTs, RedStats>>`, but
`serde_json` writes map keys as JSON object keys, and those must be strings.
`ServiceId` and `BucketTs` would survive (a string, and an integer written as
a string), but `EdgeKey` is a struct and fails at runtime with "key must be a
string". Sorted `Vec`s of entries avoid the problem, keep the file order
deterministic, and let `Bundle::new` enforce "sorted and unique" in one place.
Look-ups by key can be built by the analyzer in spec 03 (it will turn the
vectors into maps once).

(`LogHistogram` from spec 01 already uses `BTreeMap<u16, u64>`. Integer keys
are accepted by `serde_json`; task 1 includes a test that proves the round trip.)

### The `RawBundle` (private, in `codec.rs`)
```rust
#[derive(Deserialize)]
struct RawBundle {
    version: u32,
    window: Window,
    series: Vec<SeriesEntry>,
    edges: Vec<EdgeEntry>,
    changes: Vec<ChangeEvent>,
    exemplars: Vec<ExemplarEntry>,
}
```
It is the "what the file says" type. After reading it, `decode` calls
`Bundle::new(raw.window, raw.series, ...)`.

Why not `#[serde(try_from = "RawBundle")]` on `Bundle`? Because serde
converts our typed `ValidationError` into a plain `serde_json::Error` string,
and tests could then only say "it failed", not "it failed because of X".
Doing the two steps by hand keeps the error typed.

---

## Validation (`Bundle::new`)

Steps, in order. The first failure returns.

| # | Check | Error |
|---|---|---|
| 1 | `window.start < window.end`, both multiples of 10 s, and `bucket_count <= 2_880` (8 hours) | `EmptyWindow`, `UnalignedBucket`, `WindowTooLong` |
| 2 | Entry counts within limits (series, edges, changes) | `TooMany { what, count, max }` |
| 3 | Sort each vector by its key | — |
| 4 | Adjacent duplicates (after sorting) | `Duplicate { what }` |
| 5 | Every series, edge, exemplar bucket is a multiple of 10 s and inside the window | `UnalignedBucket { what }`, `OutsideWindow { what }` |
| 6 | `stats.is_consistent()` for every series and edge entry | `InconsistentStats { what }` |
| 7 | No edge has `caller == callee` | `SelfLoop` |
| 8 | Change ids unique; each change lists 1–16 distinct services (sorted on the way in) | `DuplicateChangeId`, `EmptyChangeServices`, `TooMany { what: "services per change", .. }`, `Duplicate { what: "change service" }` |
| 9 | Text lengths: service names ≤ 128 B, change ids ≤ 64 B, descriptions ≤ 200 B | `TooLong { what, max }` |
| 10 | Exemplar entries have ≤ 3 trace ids | `TooMany { what: "trace ids per exemplar entry", .. }` |

**Why sort first, then compare neighbours:** after sorting, any duplicates
sit side by side, so finding them is one pass: `O(n log n)` instead of
comparing every pair. Sorting also makes "same content, different order"
produce an equal `Bundle`, which also makes output deterministic.

**Why changes may be outside the window:** a deploy at 13:59 can cause a
failure starting at 14:02 in a window that opens at 14:00. Rejecting it would
hide the cause. (Their count is still capped.)

**Cycles are allowed.** Real systems have service A calling B and B calling A
(through different endpoints). We reject only self-loops, which are span
parent/child links inside one service and not real edges. **Note for spec 03:**
the analyzer must handle cycles. Our fake incidents have none, so a test with
a hand-built cyclic bundle is needed there.

---

## Errors (`error.rs`)

```rust
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ValidationError {
    #[error("window is empty or reversed")]                       EmptyWindow,
    #[error("window has {buckets} buckets, the maximum is {max}")] WindowTooLong { buckets: u32, max: u32 },
    #[error("too many {what}: {count} (maximum {max})")]          TooMany { what: &'static str, count: usize, max: usize },
    #[error("duplicate {what} entry")]                            Duplicate { what: &'static str },
    #[error("{what} entry lies outside the window")]              OutsideWindow { what: &'static str },
    #[error("{what} entry has inconsistent statistics")]          InconsistentStats { what: &'static str },
    #[error("an edge from a service to itself is not allowed")]   SelfLoop,
    #[error("duplicate change id")]                               DuplicateChangeId,
    #[error("{what} is longer than {max} bytes")]                 TooLong { what: &'static str, max: usize },
    #[error("a trace id must be 32 lowercase hex characters")]    InvalidTraceId,
    #[error("{what} is not a multiple of 10 seconds")]            UnalignedBucket { what: &'static str },
    #[error("a change event must affect at least one service")]   EmptyChangeServices,
}

#[derive(Debug, thiserror::Error)]
pub enum BundleError {
    #[error("could not decompress the file: {0}")]  Decompress(#[source] std::io::Error),
    #[error("file expands to more than {limit} bytes")] TooLarge { limit: usize },
    #[error("invalid JSON: {0}")]                    Json(#[from] serde_json::Error),
    #[error("unsupported bundle version {found} (this build reads version {supported})")]
                                                     UnsupportedVersion { found: u32, supported: u32 },
    #[error("invalid bundle: {0}")]                  Invalid(#[from] ValidationError),
    #[error("could not write the file: {0}")]       Encode(#[source] std::io::Error),
}
```
`ValidationError` can derive `PartialEq` (all fields are simple), so tests
can `assert_eq!(result, Err(ValidationError::SelfLoop))`. `BundleError`
cannot, because `std::io::Error` and `serde_json::Error` are not comparable;
tests use `matches!(..., Err(BundleError::TooLarge { .. }))`.

`&'static str` for `what` means "a string literal in the source code", such as
`"series"`: no allocation, and it can't contain user data.

---

## Codec (`codec.rs`)

```rust
pub const MAX_DECOMPRESSED_BYTES: usize = 64 * 1024 * 1024;   // 64 MiB

pub fn encode(bundle: &Bundle) -> Result<Vec<u8>, BundleError>;
pub fn decode(bytes: &[u8]) -> Result<Bundle, BundleError>;                       // uses the default limit
pub fn decode_with_limit(bytes: &[u8], limit: usize) -> Result<Bundle, BundleError>;
pub fn to_json_pretty(bundle: &Bundle) -> Result<String, BundleError>;
```
(Also re-exposed as `Bundle::encode`, `Bundle::decode`, `Bundle::to_json_pretty`
for tidier calling code.)

### Encode
1. `serde_json::to_vec(bundle)` gives the compact JSON bytes. Struct fields
   are written in declaration order and our vectors are sorted, so the bytes
   are the same on every run (R4.3).
2. Wrap a `Vec<u8>` in `flate2::write::GzEncoder` at the default level,
   `write_all` the JSON, `finish()` returns the gzip bytes.

### Decode (`decode_with_limit`)
1. **Bounded decompress.**
   ```rust
   let mut buf = Vec::new();
   GzDecoder::new(bytes).take(limit as u64 + 1).read_to_end(&mut buf)?;
   if buf.len() > limit { return Err(TooLarge { limit }) }
   ```
   `Read::take(n)` wraps a reader so it yields at most `n` bytes, then reports
   end of file. We ask for `limit + 1`: if we get that extra byte, the real
   data was bigger than the limit. Memory use is therefore at most
   `limit + 1` bytes, no matter what the compressed file claims.
2. **Version probe.**
   ```rust
   #[derive(Deserialize)] struct VersionProbe { version: u32 }
   let probe: VersionProbe = serde_json::from_slice(&buf)?;
   if probe.version != BUNDLE_FORMAT_VERSION { return Err(UnsupportedVersion { .. }) }
   ```
   serde ignores unknown fields by default, so this reads only `version` and
   works even if a future format changed everything else. (JSON is parsed
   twice. For files of this size that costs milliseconds.)
3. **Full parse.** `serde_json::from_slice::<RawBundle>(&buf)?`.
4. **Validate.** `Bundle::new(raw.window, raw.series, raw.edges, raw.changes, raw.exemplars)?`.

Because every step returns a `Result` and nothing uses `unwrap`, no input can
make `decode` panic (R5.5). Stack depth can't blow up either: `serde_json`
already limits JSON nesting to 128 levels.

**Not guaranteed:** the *compressed* bytes are not promised to be identical
across `flate2` versions (the compressor may change). Tests compare decoded
values and the uncompressed JSON, never gzip bytes. gzip headers written by
`flate2` carry a zero timestamp by default, so repeated runs on the same
library version do match.

**Trailing bytes** after the first gzip member are ignored by `GzDecoder`.
That is harmless here and noted so nobody is surprised.

### Size estimate (to be measured by a test, not trusted)
Each entry is ~200–350 bytes of JSON (a few histogram buckets plus field
names). The default synthetic bundle has about 700 series and 800 edge
entries, so roughly 0.3–0.5 MB of JSON. JSON with repeated field names
compresses very well, so I expect 40–100 KB of gzip. A real OTel Demo
recording (about 20 services, 40 edges, 90 buckets, ~5,400 entries) should be
well under 500 KB. If real files turn out larger, the first fix is a compact
column layout; JSON stays for now because you can unzip a file and read it.

---

## Spec 01 additions

```rust
impl LogHistogram {
    /// True if every bucket index < NUM_BUCKETS, no stored count is 0, and
    /// `total` equals the (saturating) sum of the counts.
    pub fn is_consistent(&self) -> bool;
}
impl RedStats {
    /// errors <= count, count == hist.count(), and the histogram is consistent.
    pub fn is_consistent(&self) -> bool;
}
```
The sum of counts is computed in `u128` and compared with `min(sum, u64::MAX)`,
the same way spec 01's test P8 does. This closes the gap noted in the spec 01
log: a hostile file saying `errors > count` is now rejected.

---

## Synthetic incident generator (`synth.rs`)

### Why a hand-written PRNG instead of `rand`
- `rand` is allowed to change its output between versions. A seed that
  produced incident #7 today might produce a different one after an update,
  breaking golden tests.
- `rand` needs an operating-system random source (`getrandom`), which does not
  exist on `wasm32-unknown-unknown` without extra setup. We would be fighting our
  own portability rule.
- SplitMix64 is five lines, passes common statistical tests, and has a
  published specification, so it is explainable on a whiteboard.

```rust
struct SplitMix64 { state: u64 }
impl SplitMix64 {
    fn new(seed: u64) -> Self { Self { state: seed } }
    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// A number in 0..n (0 when n == 0). Multiply-shift instead of `%`.
    fn below(&mut self, n: u64) -> u64 {
        ((u128::from(self.next_u64()) * u128::from(n)) >> 64) as u64
    }
    fn chance_per_mille(&mut self, p: u16) -> bool { self.below(1000) < u64::from(p) }
}
```
`wrapping_add`/`wrapping_mul` deliberately wrap around on overflow (the
algorithm needs that), unlike `saturating_*`. `below` multiplies by `n` and
keeps the top 64 bits, which maps the full range evenly onto `0..n` with
negligible bias for small `n` and avoids the slowness and bias of `%`.

### Cargo feature `synth` (decision: behind a feature)
```toml
[features]
synth = []                         # fake-incident generator; off by default

[[example]]
name = "synth"
required-features = ["synth"]
```
In `lib.rs`: `#[cfg(feature = "synth")] pub mod synth;`. A *feature* is a
named on/off switch for optional code. `cargo test --all-features` turns every
switch on, so the generator's tests run; a plain `cargo check` (and later the
`autopsy-wasm` crate) leaves it off, so the browser build does not carry the
generator. Consequences we handle: the test hook and CI use `--all-features`;
the WebAssembly check stays feature-less on purpose. Risk to remember: a plain
`cargo test` silently skips the synth tests, which is why the hook and CI never
use it.

Changes the generator makes use the list form: the truth change lists `[root]`,
the near-miss decoy lists services other than the root, and far decoys list one
or two random services (the root is allowed).

### Types
```rust
pub struct SynthConfig {
    pub seed: u64,
    pub services: u8,              // 3..=12
    pub buckets: u16,              // 30..=360
    pub fault_bucket: u16,         // 10 <= f <= buckets - 10
    pub requests_per_bucket: u32,  // 20..=2000, traffic entering the gateway
}
impl Default for SynthConfig { /* seed 1, 8 services, 90 buckets, fault at 60, 100 requests */ }

pub struct Truth { pub root_service: ServiceId, pub change_id: ChangeId, pub onset: BucketTs }
pub struct SynthIncident { pub bundle: Bundle, pub truth: Truth }

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SynthError { #[error("invalid config: {0}")] InvalidConfig(&'static str), #[error(transparent)] Bundle(#[from] ValidationError) }

pub fn generate(cfg: &SynthConfig) -> Result<SynthIncident, SynthError>;
```

### Algorithm (all integer math, no floats, no clock)
Constant start: `SYNTH_START_SECS = 1_700_000_000` (a multiple of 10, so already
a bucket start). Window = `[start, start + buckets × 10)`.

**1. Services.** Names come from a fixed list in order: `gateway, frontend,
cart, checkout, payment, shipping, catalog, email, ads, currency,
recommendation, quote`; take the first `services`. Index 0 is the entry point.

**2. Call graph.** For service `i` in `1..n`: pick a caller `p = rng.below(i)`,
add edge `p → i`. With 30% chance for `i >= 2`, add a second caller `q != p`
with `q < i`. Edges only go from lower to higher index, so the graph has no
cycles and every service is reachable from the gateway. The second caller
creates a "diamond", the case where blame is ambiguous, as in real systems.
Each edge gets a call share `pct = 30 + rng.below(71)` (30–100 %).

**3. Per-service constants** (drawn once): background error rate
`base_pm = 5 + below(11)` per-mille (0.5 – 1.5 %), base latency
`base_us = 2_000 + below(48_000)`.

**4. Traffic per bucket.** Gateway gets `requests_per_bucket`. For services in
index order, each edge `a → b` makes `calls = max(20, jitter(count[a] × pct / 100))`,
and `count[b]` is the sum of its incoming calls. The jitter is ±10 % per
bucket per edge. **The floor of 20 calls was added during implementation:**
with `max(1, …)` a service deep in the graph could see 1 request per bucket,
and a rate measured from a handful of requests is noise, which would have made
property B11 fail on unlucky seeds. 20 per bucket over at least 10 buckets
gives at least 200 samples on each side of the fault. Processing in index order works because every edge goes from
a lower index to a higher one.

**5. The fault.** `root` = a random service in `1..n` (never the gateway, so it
always has a caller above it). From `fault_bucket` on:
- distance `d` = shortest number of edges from an ancestor `a` to the root
  (breadth-first search backwards over the edges; `d = 0` for the root);
- `effect_pm(d)` = 400 for `d = 0`, then multiplied by 7/10 per hop
  (400, 280, 196, 137, …) for ancestors; services that cannot reach the root
  get 0;
- error probability of a service = `min(1000, base_pm + effect_pm)`;
- latency multiplier = `100 + effect_pm / 2` percent (root ×3.0, next ×2.4, …).

**6. Per request.** For each call on edge `a → b` in a bucket: latency
`= base_us[b] × mult[b] / 100 × (80 + below(40)) / 100`, with a 1-in-50 chance
of ×5 (an ordinary slow outlier); error `= chance_per_mille(prob[b])`. The
request is recorded into the **edge** `RedStats`. The **service** `RedStats`
for `b` is the `merge` of all its incoming edge stats. That means service and
edge numbers can never disagree, and it uses the merge we proved correct in
spec 01. The gateway has no incoming edge, so its stats are generated directly.

**7. Changes.**
- *Truth*: kind `FeatureFlag`, on `root`, 15–45 s before the onset (random),
  description `"<root>-fault: off -> on"`. Its id is `chg-<its position>`.
- *Near-miss decoy*: on a **different** service, **2–10 s before onset, i.e.
  closer in time than the truth** (changed after implementation: with the decoy
  *further* away, a time-only ranking also finds the truth, so a mutation test
  that deleted the service check passed all tests). Now only matching the
  *service* finds the cause.
- 1–2 *far decoys* on random services at random times at least 120 s from the
  onset, with random kinds (deploy / config / flag).
- Ids `chg-1`, `chg-2`, … are assigned in the order generated, so the id of
  the true cause doesn't sort first or last by accident.

**8. Exemplars.** For each series entry with `errors > 0`, up to 3 trace ids
of 32 hex digits are drawn from the PRNG (two `next_u64` values formatted as
`{:016x}`).

**9. Assemble.** `Bundle::new(...)?`, so the generator itself is checked by
the same validator as everything else.

### Example program: `examples/synth.rs`
```
cargo run -p autopsy-core --example synth -- --seed 7 --out synthetic.autopsy
cargo run -p autopsy-core --example synth -- --seed 7 --json | head -40
```
Uses `std::env::args` by hand (no `clap`: four flags don't need a dependency)
and `std::fs::write`. `main` returns `Result<(), Box<dyn std::error::Error>>`
so we need no `anyhow`. It prints seed, root service, the true change, onset
time, entry counts and compressed size. Examples are separate programs: the
library, and therefore the WASM build, never touches `std::fs`.

`.gitignore` already skips `*.autopsy` except `web/public/samples/`.

---

## Property tests (proptest) and examples

| # | Property / test | Requirement |
|---|---|---|
| B1 | For any valid bundle (from `generate` with random config and from a hand-built random-entry strategy): `decode(encode(b)) == b` | R4.2 |
| B2 | Shuffling the input vectors given to `Bundle::new` gives an equal bundle | R3.2 |
| B3 | `decode` on arbitrary random bytes never panics | R5.5 |
| B4 | Taking a valid encoding and flipping one random byte, or cutting it short, never panics | R5.5 |
| B5 | Any JSON `version` other than 1 gives `UnsupportedVersion`, even when other fields are garbage | R6.2 |
| B6 | Rewriting a valid bundle's JSON so one entry has `errors > count` is rejected with `Invalid(InconsistentStats { .. })` | R3.6, R7 |
| B7 | A highly compressible 1 MiB of zeros decoded with a 1 KiB limit gives `TooLarge`; a limit exactly equal to the data size passes the size check and one byte less fails | R5.1–5.2 |
| B8 | Two `generate` calls with the same config are equal; the JSON bytes are equal | R8.2, R4.3 |
| B9 | Every generated bundle passes validation (`generate` never returns `Bundle` error) for all valid configs | R8.11 |
| B10 | Ground truth is consistent: `change_id` is in the bundle, belongs to `root_service`, and happens before `onset`; onset is inside the window | R8.7 |
| B11 | Signal sanity (configs with ≥ 50 requests per bucket): the root's aggregate error rate from the fault on is ≥ 20 %, and every service's aggregate pre-fault error rate is ≤ 8 % (the configured rate is ≤ 1.5 %; the margin covers small-sample noise) | R8.5, R8.6 |
| B12 | Values built with the public stats API are always `is_consistent` | R7.3 |
| B13 | Out-of-range configs are rejected, in-range accepted (boundary values) | R8.10 |
| B14 | `TraceId::parse` accepts exactly 32 lowercase hex characters | R1.2–1.3 |

Example tests: window of 0 or 2,881 buckets; entry outside the window;
duplicate entry; self-loop; duplicate change id; 4 trace ids in one exemplar
entry; over-long names; a cycle `A→B→A` is **accepted**; `LogHistogram`
integer-keyed JSON round trip; default synthetic bundle encodes under
500 KB; gzip of a known JSON decodes.

---

## Decisions and why

| Decision | Alternatives | Why this one | What breaks if done naively |
|---|---|---|---|
| JSON + gzip | `bincode`/`postcard`/MessagePack; Protobuf | You can `gunzip` and read it; serde derive gives it free; gzip shrinks repeated field names ~8×; fine at our sizes | Binary formats are opaque and a debugging tax; uncompressed JSON would be 5–10× larger |
| Sorted `Vec` of entries | `BTreeMap` with struct keys | JSON map keys must be strings; `EdgeKey` is a struct | Serializing fails at runtime with "key must be a string" |
| `Bundle` has no `Deserialize`; parse via `RawBundle` | `#[serde(try_from)]` | Keeps `ValidationError` typed; can't skip validation | Anyone could deserialize an unchecked `Bundle` and the invariants would be wishes |
| Bounded decompression with `take(limit+1)` | `read_to_end` directly | Memory ≤ limit regardless of input | Gzip bomb freezes the browser tab |
| Version probe before full parse | Parse everything, check version after | Clear error for future formats | "missing field" for a perfectly good v2 file |
| Allow cycles between services | Require a DAG | Real systems have them; rejecting would refuse real data | A real incident can't be exported/opened |
| Changes may lie outside the window | Require inside | The cause often precedes the window | The true cause is cut off and the report blames something else |
| Hand-written SplitMix64 | `rand` crate | Reproducible forever; works on WASM; zero dependencies | Seeds break on upgrade; `getrandom` fails on `wasm32-unknown-unknown` |
| Service stats = merge of incoming edge stats in `synth` | Generate service and edge numbers separately | Cannot disagree; reuses proven `merge` | Edge says 10 errors, service says 3, and the analysis tests are meaningless |
| Generator in the library, example outside | Generator only in the example | Spec 03's property tests need `generate` | Duplicate generator code in tests, drifting apart |
| Near-miss decoy on a different service | Only far decoys | Forces the analyzer to match service, not just time | A "closest in time wins" rule would pass tests and fail real incidents |
| `thiserror` enums, `ValidationError: PartialEq` | `Box<dyn Error>` / strings | Tests and callers can match on the failure | "It failed" with no way to assert why |

---

## Decisions made in review (2026-11-20)
1. `synth` lives **behind a Cargo feature** (`--features synth`); the browser build stays lean.
2. A change event affects **a list of services** (1 to 16), stored sorted.
3. Limits and whole-second change times: **defaults accepted** (64 MiB, 8 hours, 100,000 entries per kind, 1,000 changes).

Review also added two checks the first draft missed: every bucket must be a
multiple of 10 s (a hostile file can contain any integer), and a change must
list at least one service.
