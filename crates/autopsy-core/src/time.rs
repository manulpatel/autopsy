//! Time buckets. Every span belongs to exactly one fixed 10-second window.
//!
//! This module never reads the clock. Time always comes in as a value, which
//! keeps the crate portable to WebAssembly and makes tests deterministic.

use serde::{Deserialize, Serialize};

/// Width of one bucket in seconds.
pub const BUCKET_SECS: i64 = 10;

const NANOS_PER_SEC: u64 = 1_000_000_000;

/// Start of a 10-second window, in whole Unix seconds. Always a multiple of 10
/// (except at the extreme ends of `i64`, which real timestamps never reach).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BucketTs(i64);

impl BucketTs {
    /// Round `secs` DOWN to the start of its bucket.
    ///
    /// `div_euclid` rounds toward negative infinity, so -1 s lands in the
    /// bucket starting at -10. Plain `/` rounds toward zero and would put it
    /// in the bucket starting at 0, which is wrong.
    pub fn from_unix_secs(secs: i64) -> Self {
        Self(secs.div_euclid(BUCKET_SECS).saturating_mul(BUCKET_SECS))
    }

    /// OTLP gives span times as nanoseconds since 1970 in a `u64`.
    pub fn from_unix_nanos(ns: u64) -> Self {
        // u64::MAX ns is only ~1.8e10 seconds, which always fits an i64;
        // the fallback exists so we never need `.unwrap()`.
        let secs = i64::try_from(ns / NANOS_PER_SEC).unwrap_or(i64::MAX);
        Self::from_unix_secs(secs)
    }

    /// The bucket start, in Unix seconds.
    pub fn secs(self) -> i64 {
        self.0
    }

    /// The bucket right after this one.
    pub fn next(self) -> Self {
        Self(self.0.saturating_add(BUCKET_SECS))
    }

    /// True if this really is a bucket start (a multiple of 10 seconds).
    ///
    /// Values made through `from_unix_secs` are aligned (except at the very
    /// ends of `i64`), but `Deserialize` accepts any integer, so a hostile
    /// file can hold `BucketTs(5)`. Validation code uses this to catch that.
    /// `rem_euclid` is the remainder that is never negative, so -10 is aligned
    /// and -5 is not.
    pub fn is_aligned(self) -> bool {
        self.0.rem_euclid(BUCKET_SECS) == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn rounds_down_to_ten_seconds() {
        assert_eq!(BucketTs::from_unix_secs(0).secs(), 0);
        assert_eq!(BucketTs::from_unix_secs(9).secs(), 0);
        assert_eq!(BucketTs::from_unix_secs(10).secs(), 10);
        assert_eq!(
            BucketTs::from_unix_secs(1_700_000_005).secs(),
            1_700_000_000
        );
    }

    #[test]
    fn negative_times_round_toward_minus_infinity() {
        assert_eq!(BucketTs::from_unix_secs(-1).secs(), -10);
        assert_eq!(BucketTs::from_unix_secs(-10).secs(), -10);
        assert_eq!(BucketTs::from_unix_secs(-11).secs(), -20);
    }

    #[test]
    fn nanoseconds_convert_to_the_right_bucket() {
        let ns = 1_700_000_005_999_999_999_u64; // 1_700_000_005.999... s
        assert_eq!(BucketTs::from_unix_nanos(ns).secs(), 1_700_000_000);
        assert_eq!(BucketTs::from_unix_nanos(u64::MAX).secs() % BUCKET_SECS, 0);
    }

    #[test]
    fn next_moves_forward_one_bucket() {
        assert_eq!(BucketTs::from_unix_secs(40).next().secs(), 50);
    }

    #[test]
    fn alignment_detects_non_multiples_of_ten() {
        assert!(BucketTs::from_unix_secs(1_700_000_000).is_aligned());
        assert!(BucketTs::from_unix_secs(-10).is_aligned());
        // Deserialize accepts any integer, so a file can contain these.
        let five: BucketTs = serde_json::from_str("5").expect("integer parses");
        let minus_five: BucketTs = serde_json::from_str("-5").expect("integer parses");
        assert!(!five.is_aligned());
        assert!(!minus_five.is_aligned());
    }

    proptest! {
        // P11: the bucket contains the timestamp, including negative times.
        #[test]
        fn bucket_contains_timestamp(s in -1_000_000_000_000_i64..1_000_000_000_000_i64) {
            let b = BucketTs::from_unix_secs(s).secs();
            prop_assert!(b <= s && s < b + BUCKET_SECS);
            prop_assert_eq!(b % BUCKET_SECS, 0);
        }

        // Anything built by from_unix_secs is aligned.
        #[test]
        fn constructed_buckets_are_aligned(s in -1_000_000_000_000_i64..1_000_000_000_000_i64) {
            prop_assert!(BucketTs::from_unix_secs(s).is_aligned());
        }
    }
}
