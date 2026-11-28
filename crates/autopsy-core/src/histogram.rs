//! A mergeable latency histogram with fixed memory use.
//!
//! Instead of keeping every latency, we count how many fall into each value
//! range. Ranges get wider as values grow, so every range is at most 12.5% of
//! its lower bound wide. Everything here is integer math, so native and
//! WebAssembly builds always agree.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Total number of buckets. Indices run 0..=495 and cover every `u64`.
pub const NUM_BUCKETS: u16 = 496;

/// Which bucket does latency `v` (microseconds) belong to?
///
/// Layout: 0..=7 get one exact bucket each. From 8 upward, each power-of-two
/// range `[2^e, 2^(e+1))` is split into 8 equal sub-buckets.
pub fn bucket_index(v: u64) -> u16 {
    if v < 8 {
        return v as u16; // v < 8, so it always fits.
    }
    // Position of the highest set bit: 2^e <= v < 2^(e+1), and e >= 3 here.
    let e = 63 - v.leading_zeros();
    // The 3 bits just below the top bit pick one of 8 sub-buckets.
    let sub = ((v >> (e - 3)) & 0b111) as u32;
    // 8 exact buckets, then 8 per earlier power of two, then our sub-bucket.
    (8 + (e - 3) * 8 + sub) as u16 // max is 8 + 60*8 + 7 = 495.
}

/// Inclusive `(lower, upper)` value range of a bucket.
///
/// An out-of-range index is treated as the last bucket.
pub fn bucket_bounds(index: u16) -> (u64, u64) {
    let index = index.min(NUM_BUCKETS - 1);
    if index < 8 {
        let v = u64::from(index);
        return (v, v);
    }
    let i = u32::from(index) - 8;
    let shift = i / 8; // this is `e - 3`
    let sub = u64::from(i % 8);
    let lower = (8 + sub) << shift;
    let width = 1_u64 << shift; // how many values the bucket holds
    (lower, lower + (width - 1)) // never exceeds u64::MAX (see test)
}

/// The value we report for a bucket: its middle.
fn midpoint(index: u16) -> u64 {
    let (lo, hi) = bucket_bounds(index);
    lo + (hi - lo) / 2
}

/// A percentile in thousandths: 950 means p95. Integers avoid float rounding
/// surprises such as `0.95 * 20.0 == 19.000000000000004`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Permille(u16);

impl Permille {
    pub const P50: Permille = Permille(500);
    pub const P95: Permille = Permille(950);
    pub const P99: Permille = Permille(990);

    /// `None` if `v` is above 1000, rather than silently clamping.
    pub fn new(v: u16) -> Option<Self> {
        if v <= 1000 {
            Some(Self(v))
        } else {
            None
        }
    }

    pub fn get(self) -> u16 {
        self.0
    }
}

/// Counts of latencies per bucket. Only non-empty buckets are stored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogHistogram {
    /// bucket index -> how many values fell in it. A BTreeMap iterates in
    /// index order, which `quantile` relies on.
    counts: BTreeMap<u16, u64>,
    /// Cached total, so `count()` is O(1).
    total: u64,
}

impl LogHistogram {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one latency in microseconds.
    pub fn record(&mut self, v_us: u64) {
        self.record_n(v_us, 1);
    }

    /// Record `n` identical latencies. Counts stop at `u64::MAX` instead of
    /// wrapping around.
    pub fn record_n(&mut self, v_us: u64, n: u64) {
        if n == 0 {
            return; // never store empty buckets
        }
        let slot = self.counts.entry(bucket_index(v_us)).or_insert(0);
        *slot = slot.saturating_add(n);
        self.total = self.total.saturating_add(n);
    }

    /// Fold `other` into `self`. The result equals recording both sets of
    /// values into one histogram.
    pub fn merge(&mut self, other: &LogHistogram) {
        for (&index, &n) in &other.counts {
            let slot = self.counts.entry(index).or_insert(0);
            *slot = slot.saturating_add(n);
        }
        self.total = self.total.saturating_add(other.total);
    }

    /// Every non-empty range as `(bucket index, how many values)`, smallest
    /// range first. Use `bucket_bounds` to turn an index into a value range.
    pub fn buckets(&self) -> impl Iterator<Item = (u16, u64)> + '_ {
        self.counts.iter().map(|(&index, &n)| (index, n))
    }
    /// Total number of recorded values.
    pub fn count(&self) -> u64 {
        self.total
    }

    /// Is this histogram internally consistent?
    ///
    /// Values built through `record`/`merge` always are. A value read from a
    /// file might not be, because serde only checks the shape of the data. We
    /// require: every bucket index is below `NUM_BUCKETS`, no stored count is
    /// zero (empty buckets are never stored), and `total` equals the sum of
    /// the counts (capped at `u64::MAX`, because counts saturate).
    pub fn is_consistent(&self) -> bool {
        // u128 cannot overflow here: at most 65,536 u64 values are added.
        let mut sum: u128 = 0;
        for (&index, &n) in &self.counts {
            if index >= NUM_BUCKETS || n == 0 {
                return false;
            }
            sum += u128::from(n);
        }
        u128::from(self.total) == sum.min(u128::from(u64::MAX))
    }

    pub fn is_empty(&self) -> bool {
        self.total == 0
    }

    /// Nearest-rank quantile: sort all values, take position `ceil(count * q)`.
    /// We don't have the values, only bucket counts, so we walk the buckets
    /// smallest to largest until we've passed that position and return that
    /// bucket's midpoint. `None` when empty.
    pub fn quantile(&self, q: Permille) -> Option<u64> {
        if self.total == 0 {
            return None;
        }
        // ceil(total * q / 1000) in u128 so `total * 1000` can't overflow.
        let wide = (u128::from(self.total) * u128::from(q.get())).div_ceil(1000);
        let rank = u64::try_from(wide).unwrap_or(u64::MAX).clamp(1, self.total);

        let mut seen: u64 = 0;
        let mut last_index = None;
        for (&index, &n) in &self.counts {
            seen = seen.saturating_add(n);
            last_index = Some(index);
            if seen >= rank {
                return Some(midpoint(index));
            }
        }
        // Only reachable if counts saturated; the last bucket is the best answer.
        last_index.map(midpoint)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// Mix of small, medium and arbitrary values so boundaries and huge
    /// values are both exercised.
    fn any_value() -> impl Strategy<Value = u64> {
        prop_oneof![0_u64..1000, 0_u64..10_000_000, any::<u64>()]
    }

    fn hist_of(values: &[u64]) -> LogHistogram {
        let mut h = LogHistogram::new();
        for &v in values {
            h.record(v);
        }
        h
    }

    fn any_hist() -> impl Strategy<Value = LogHistogram> {
        proptest::collection::vec(any_value(), 0..50).prop_map(|vs| hist_of(&vs))
    }

    fn any_permille() -> impl Strategy<Value = Permille> {
        (0_u16..=1000).prop_map(Permille)
    }

    // ----- examples straight from design.md -----

    #[test]
    fn known_bucket_indices() {
        assert_eq!(bucket_index(0), 0);
        assert_eq!(bucket_index(5), 5);
        assert_eq!(bucket_index(8), 8);
        assert_eq!(bucket_index(15), 15);
        assert_eq!(bucket_index(16), 16);
        assert_eq!(bucket_index(100), 36);
        assert_eq!(bucket_index(1_000_000), 143);
        assert_eq!(bucket_index(u64::MAX), 495);
    }

    #[test]
    fn known_bucket_bounds() {
        assert_eq!(bucket_bounds(5), (5, 5));
        assert_eq!(bucket_bounds(36), (96, 103));
        assert_eq!(bucket_bounds(143), (983_040, 1_048_575));
        assert_eq!(bucket_bounds(495).1, u64::MAX);
    }

    #[test]
    fn empty_histogram_has_no_quantile() {
        assert_eq!(LogHistogram::new().quantile(Permille::P95), None);
    }

    #[test]
    fn permille_rejects_values_above_1000() {
        assert!(Permille::new(1000).is_some());
        assert!(Permille::new(1001).is_none());
    }

    #[test]
    fn p95_of_twenty_values_is_the_nineteenth() {
        // 1..=20 us: rank = ceil(20 * 950 / 1000) = 19, and values < 8 are
        // exact while 19 sits in bucket [18, 19]; midpoint 18.
        let h = hist_of(&(1..=20).collect::<Vec<u64>>());
        assert_eq!(h.quantile(Permille::P95), Some(18));
    }

    #[test]
    fn counts_saturate_instead_of_wrapping() {
        let mut h = LogHistogram::new();
        h.record_n(5, u64::MAX);
        h.record_n(5, 10);
        assert_eq!(h.count(), u64::MAX);
        let mut other = LogHistogram::new();
        other.record_n(5, u64::MAX);
        h.merge(&other);
        assert_eq!(h.count(), u64::MAX);
        assert!(h.quantile(Permille::P99).is_some());
    }

    #[test]
    fn consistency_check_catches_broken_histograms() {
        // Valid: built through the API.
        assert!(hist_of(&[1, 5, 100, 1_000_000]).is_consistent());
        assert!(LogHistogram::new().is_consistent());

        // Each of these is valid JSON that serde accepts but that breaks a rule.
        let parse = |s: &str| serde_json::from_str::<LogHistogram>(s).expect("shape is valid");
        assert!(!parse(r#"{"counts":{"3":2},"total":5}"#).is_consistent()); // total wrong
        assert!(!parse(r#"{"counts":{"3":0},"total":0}"#).is_consistent()); // stored zero
        assert!(!parse(r#"{"counts":{"496":1},"total":1}"#).is_consistent()); // index too big
        assert!(parse(r#"{"counts":{"3":2,"9":1},"total":3}"#).is_consistent());
    }

    #[test]
    fn histogram_survives_a_json_round_trip() {
        // BTreeMap<u16, u64> becomes a JSON object with numeric-string keys.
        let h = hist_of(&[0, 7, 8, 100, 1_000_000, u64::MAX]);
        let json = serde_json::to_string(&h).expect("serializes");
        let back: LogHistogram = serde_json::from_str(&json).expect("parses");
        assert_eq!(back, h);
    }

    #[test]
    fn recording_zero_times_stores_nothing() {
        let mut h = LogHistogram::new();
        h.record_n(42, 0);
        assert!(h.is_empty());
        assert_eq!(h, LogHistogram::new());
    }

    // ----- bucket layout -----

    #[test]
    fn buckets_tile_the_whole_u64_range_without_gaps() {
        assert_eq!(bucket_bounds(0).0, 0);
        for i in 0..NUM_BUCKETS - 1 {
            let (_, hi) = bucket_bounds(i);
            let (next_lo, _) = bucket_bounds(i + 1);
            assert_eq!(hi + 1, next_lo, "gap or overlap after bucket {i}");
        }
        assert_eq!(bucket_bounds(NUM_BUCKETS - 1).1, u64::MAX);
    }

    // P3: relative width is at most 12.5%.
    #[test]
    fn buckets_are_at_most_an_eighth_wide() {
        for i in 8..NUM_BUCKETS {
            let (lo, hi) = bucket_bounds(i);
            let width = u128::from(hi - lo) + 1;
            assert!(width * 8 <= u128::from(lo), "bucket {i} too wide");
        }
    }

    proptest! {
        // P1: the value is inside the bucket it is assigned to.
        #[test]
        fn value_is_inside_its_bucket(v in any_value()) {
            let (lo, hi) = bucket_bounds(bucket_index(v));
            prop_assert!(lo <= v && v <= hi);
            prop_assert!(bucket_index(v) < NUM_BUCKETS);
        }

        // P2: bigger values never land in an earlier bucket.
        #[test]
        fn bucket_index_is_monotonic(a in any_value(), b in any_value()) {
            let (small, big) = if a <= b { (a, b) } else { (b, a) };
            prop_assert!(bucket_index(small) <= bucket_index(big));
        }

        // P4: merge order doesn't matter.
        #[test]
        fn merge_is_commutative(a in any_hist(), b in any_hist()) {
            let mut ab = a.clone();
            ab.merge(&b);
            let mut ba = b.clone();
            ba.merge(&a);
            prop_assert_eq!(ab, ba);
        }

        // P5: grouping doesn't matter.
        #[test]
        fn merge_is_associative(a in any_hist(), b in any_hist(), c in any_hist()) {
            let mut left = a.clone();
            left.merge(&b);
            left.merge(&c);
            let mut bc = b.clone();
            bc.merge(&c);
            let mut right = a.clone();
            right.merge(&bc);
            prop_assert_eq!(left, right);
        }

        // P6: merging an empty histogram changes nothing.
        #[test]
        fn merge_with_empty_is_identity(a in any_hist()) {
            let mut merged = a.clone();
            merged.merge(&LogHistogram::new());
            prop_assert_eq!(&merged, &a);
            let mut from_empty = LogHistogram::new();
            from_empty.merge(&a);
            prop_assert_eq!(from_empty, a);
        }

        // P7: record-all equals record-in-two-halves-then-merge.
        #[test]
        fn recording_split_then_merging_equals_recording_all(
            values in proptest::collection::vec(any_value(), 0..100),
            cut in 0_usize..100,
        ) {
            let cut = cut.min(values.len());
            let (left, right) = values.split_at(cut);
            let mut merged = hist_of(left);
            merged.merge(&hist_of(right));
            prop_assert_eq!(merged, hist_of(&values));
        }

        // B12 (part): anything built through the API is consistent.
        #[test]
        fn api_built_histograms_are_consistent(a in any_hist(), b in any_hist()) {
            prop_assert!(a.is_consistent());
            let mut m = a;
            m.merge(&b);
            prop_assert!(m.is_consistent());
        }

        // P8: the cached total equals the sum of the buckets.
        #[test]
        fn count_equals_sum_of_buckets(a in any_hist(), b in any_hist()) {
            let mut m = a;
            m.merge(&b);
            let sum: u128 = m.counts.values().map(|&n| u128::from(n)).sum();
            prop_assert_eq!(u128::from(m.count()), sum.min(u128::from(u64::MAX)));
        }

        // P9: the quantile lands in the same bucket as the exact answer
        // computed from the raw, sorted values.
        #[test]
        fn quantile_matches_exact_nearest_rank_bucket(
            values in proptest::collection::vec(any_value(), 1..200),
            q in any_permille(),
        ) {
            let mut sorted = values.clone();
            sorted.sort_unstable();
            let total = sorted.len() as u128;
            let rank = (total * u128::from(q.get())).div_ceil(1000).clamp(1, total) as usize;
            let exact = sorted[rank - 1];

            let approx = hist_of(&values).quantile(q);
            prop_assert_eq!(approx.map(bucket_index), Some(bucket_index(exact)));
        }
    }
}
