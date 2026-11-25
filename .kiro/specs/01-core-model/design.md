# Design: 01 — Core model and mergeable latency histogram

## Overview
Four small modules in `crates/autopsy-core/src/`:

| Module | Types | Purpose |
|---|---|---|
| `ids.rs` | `ServiceId`, `EdgeKey` | Typed, ordered names |
| `time.rs` | `BucketTs`, `BUCKET_SECS` | 10-second bucketing |
| `histogram.rs` | `LogHistogram`, `Permille` | Mergeable latency summary |
| `red.rs` | `RedStats` | count + errors + histogram |

New dependencies: `serde` 1.0.229 (`derive`) as a normal dependency;
`proptest` 1.12.0 as a dev-dependency. `thiserror` is not needed yet (no
fallible operations except `Permille::new`, which returns `Option`).

---

## `ids.rs`

```rust
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ServiceId(String);

impl ServiceId {
    pub fn new(name: impl Into<String>) -> Self;
    pub fn as_str(&self) -> &str;
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct EdgeKey { pub caller: ServiceId, pub callee: ServiceId }
```

**Why a newtype:** a function taking `(ServiceId, ServiceId)` can't be called
with a span name by accident. `serde(transparent)` keeps the JSON as a plain
string. Deriving `Ord` lets us use `BTreeMap<ServiceId, _>`, whose iteration
order is sorted. That is how we keep outputs deterministic later.

---

## `time.rs`

```rust
pub const BUCKET_SECS: i64 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BucketTs(i64); // bucket start, whole Unix seconds, multiple of 10

impl BucketTs {
    pub fn from_unix_nanos(ns: u64) -> Self;     // floor to 10 s
    pub fn from_unix_secs(secs: i64) -> Self;    // floor to 10 s (div_euclid for negatives)
    pub fn secs(self) -> i64;
    pub fn next(self) -> Self;                   // +10 s, saturating
}
```

OTLP spans carry `start_time_unix_nano: u64`. `u64` nanoseconds fit until the
year 2554, so `ns / 1_000_000_000` converted to `i64` cannot overflow.
`from_unix_secs` uses `div_euclid`, which rounds toward negative infinity, so
`-1` goes to bucket `-10`. Plain `/` would round toward zero and give `0`. That
is a classic bucketing bug, and a property test checks for it.

---

## `histogram.rs` — the interesting part

### How it works, in simple words
We can't keep every latency (memory would grow forever), and an average hides
the slow requests that matter. So we keep **counts per range of values**. The
ranges get wider as values get bigger, so each range is "about 12% wide"
whether we are at 10 µs or 10 seconds. That gives the same accuracy at every
scale with only a few hundred possible ranges.

### Bucket layout ("log-linear", integer only)
- Values `0..=7` each get their own exact bucket (indices 0–7).
- For `v >= 8`, let `e = 63 - v.leading_zeros()` (the position of the highest
  set bit, so `2^e <= v < 2^(e+1)`, with `e >= 3`).
  Split `[2^e, 2^(e+1))` into **8 equal sub-buckets** using the next 3 bits:
  `sub = (v >> (e - 3)) & 0b111`.
  `index = 8 + (e - 3) * 8 + sub`.
- Highest index: `e = 63, sub = 7` → `8 + 60*8 + 7 = 495`, so there are **496 buckets** and every `u64` fits.

Bucket bounds for `index >= 8`:
```
e      = (index - 8) / 8 + 3
sub    = (index - 8) % 8
width  = 1 << (e - 3)
lower  = (8 + sub) << (e - 3)
upper  = lower + (width - 1)          // inclusive
```
Relative width = `width / lower <= 1/8 = 12.5%`. We report the bucket
midpoint, `lower + width / 2`, so the reported value is within about 6.25% of
any true value in that bucket.

| Value | e | sub | index | range |
|---|---|---|---|---|
| 5 | – | – | 5 | [5, 5] |
| 8 | 3 | 0 | 8 | [8, 8] |
| 15 | 3 | 7 | 15 | [15, 15] |
| 100 | 6 | 4 | 36 | [96, 103] |
| 1_000_000 (1 s) | 19 | 7 | 143 | [983040, 1048575] |

**Why integer-only (the naive version breaks):** the textbook log histogram
computes `floor(ln(v) / ln(1.1))` with floats. `f64::ln` comes from different
math libraries on macOS, Linux and in WASM, and they can differ in the last
bit. A value right on a boundary can then land in bucket 41 natively and 42 in
the browser, so the viewer and the recorder disagree about p95. Using
`leading_zeros` and shifts gives the exact same answer everywhere.

### Storage
```rust
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogHistogram {
    counts: BTreeMap<u16, u64>, // bucket index -> count, only non-empty
    total: u64,                 // saturating sum of all counts
}
```
- **Sparse `BTreeMap`, not `[u64; 496]`.** A typical service uses 10–30
  buckets, so a fixed array would put about 490 zeros per bucket per service
  into every bundle. A `BTreeMap` also iterates in index order, which
  `quantile` needs.
- **`total` is cached** so `count()` is O(1). Invariant:
  `total == saturating sum of counts.values()`.

### API
```rust
pub const NUM_BUCKETS: u16 = 496;

pub fn bucket_index(v: u64) -> u16;
pub fn bucket_bounds(index: u16) -> (u64, u64); // inclusive [lower, upper]

impl LogHistogram {
    pub fn new() -> Self;
    pub fn record(&mut self, v_us: u64);           // saturating +1
    pub fn record_n(&mut self, v_us: u64, n: u64); // saturating +n
    pub fn merge(&mut self, other: &LogHistogram);
    pub fn count(&self) -> u64;
    pub fn is_empty(&self) -> bool;
    pub fn quantile(&self, q: Permille) -> Option<u64>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Permille(u16); // 0..=1000
impl Permille {
    pub const P50: Permille = Permille(500);
    pub const P95: Permille = Permille(950);
    pub const P99: Permille = Permille(990);
    pub fn new(v: u16) -> Option<Permille>; // None if v > 1000
}
```

### Quantile, in simple words
Line up all recorded values from smallest to largest. p95 is the value at
position ⌈95% of count⌉. We don't have the values, only bucket counts, so we
walk the buckets from smallest to largest, adding up counts until we reach
that position, and return that bucket's midpoint.

```
rank = ceil(total * q / 1000)          // computed as (total*q + 999) / 1000 in u128
rank = clamp(rank, 1, total)
walk buckets ascending, cum += count; first bucket with cum >= rank -> midpoint
```
**Why per-mille integers (the naive version breaks):** with floats,
`0.95 * 20.0 = 19.000000000000004`, and `ceil` turns that into 20 instead of
19, which is the wrong rank. Integers in per-mille avoid this. The
multiplication is done in `u128` because `total * 1000` can overflow `u64`
when `total` is near `u64::MAX`.

Edge cases:
- **q = 0:** rank clamps to 1, returns the smallest bucket.
- **Saturated `total`:** the sum of bucket counts may be below `u64::MAX`, so
  `cum` might never reach `rank`. In that case return the last bucket's
  midpoint.

### Merge
For each `(index, n)` in `other`: `counts[index] = counts[index].saturating_add(n)`,
then `total = total.saturating_add(other.total)`. Unsigned saturating addition
is commutative and associative (both give `min(a+b+c, MAX)`), so the merge
properties hold even when counts saturate.

---

## `red.rs`

```rust
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedStats {
    count: u64,
    errors: u64,
    hist: LogHistogram,
}

impl RedStats {
    pub fn record(&mut self, latency_us: u64, is_error: bool);
    pub fn merge(&mut self, other: &RedStats);
    pub fn count(&self) -> u64;
    pub fn errors(&self) -> u64;
    pub fn hist(&self) -> &LogHistogram;
    pub fn error_rate(&self) -> Option<f64>; // errors / count, None when count == 0
}
```
Fields are private so code outside the module can't break `errors <= count`
or `count == hist.count()`. `count` is technically redundant with
`hist.count()`, but keeping it makes the invariant explicit and testable. If
it turns out to be pure duplication during implementation, we will drop it.

Error rate uses `f64`. A single IEEE-754 division is exactly reproducible on
every target, so this does not threaten determinism the way `ln` does.

---

## Property tests (proptest)

All tests are in `#[cfg(test)]` modules next to the code. Strategy for values:
a mix of small (`0..1000`), mid (`0..10_000_000`) and any `u64`, so
boundaries and huge values are both exercised.

| # | Property | Requirement |
|---|---|---|
| P1 | For every `v`, `bucket_bounds(bucket_index(v))` contains `v` | R3.3 |
| P2 | `bucket_index` is monotonic: `a <= b` ⇒ `index(a) <= index(b)` | R3.2 |
| P3 | For every index ≥ 8, `(upper - lower + 1) * 8 <= lower` | R3.4 |
| P4 | `merge` is commutative | R4.2 |
| P5 | `merge` is associative | R4.3 |
| P6 | `merge` with empty is identity | R4.4 |
| P7 | record-all == record-split-then-merge | R4.5 |
| P8 | `count() == sum of bucket counts` after any sequence of records/merges | R3, R6.3 |
| P9 | `quantile(q)` is in the same bucket as the exact nearest-rank quantile of the raw values, for random `q` in 0..=1000 | R5.3, R5.4 |
| P10 | `RedStats`: `errors <= count` and `count == hist.count()` after any sequence of records and merges | R6.2, R6.3 |
| P11 | `BucketTs::from_unix_secs(s).secs() <= s < .secs() + 10`, including negative `s` | R2.2 |

Example tests: the table rows above (5, 8, 15, 100, 1 s), `Permille::new(1001)
== None`, quantile on empty is `None`, saturation at `u64::MAX` does not panic.

## Open questions for review
1. Microseconds as the latency unit: OTLP gives nanoseconds, but µs keeps
   numbers readable and loses nothing useful (we only have 12.5% resolution
   anyway). OK?
2. 10-second buckets: a 15-minute incident window means 90 buckets per
   service. Smaller buckets mean sharper anomaly start times but bigger
   bundles. OK to start with 10 s?
3. Keep the redundant `count` field in `RedStats`, or derive it from the histogram?
