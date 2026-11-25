//! RED stats: Rate (count), Errors, Duration (latency histogram).

use serde::{Deserialize, Serialize};

use crate::histogram::LogHistogram;

/// Everything we keep about one service (or one call edge) in one time bucket.
///
/// Fields are private so no outside code can break the two invariants:
/// `errors <= count` and `count == hist.count()`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedStats {
    count: u64,
    errors: u64,
    hist: LogHistogram,
}

impl RedStats {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one finished request.
    pub fn record(&mut self, latency_us: u64, is_error: bool) {
        self.count = self.count.saturating_add(1);
        if is_error {
            self.errors = self.errors.saturating_add(1);
        }
        self.hist.record(latency_us);
    }

    /// Fold `other` into `self`.
    pub fn merge(&mut self, other: &RedStats) {
        self.count = self.count.saturating_add(other.count);
        self.errors = self.errors.saturating_add(other.errors);
        self.hist.merge(&other.hist);
    }

    pub fn count(&self) -> u64 {
        self.count
    }

    pub fn errors(&self) -> u64 {
        self.errors
    }

    pub fn hist(&self) -> &LogHistogram {
        &self.hist
    }

    /// Are the two promised rules true, and is the histogram consistent?
    ///
    /// Always true for values built with `record`/`merge`. Can be false for a
    /// value read from a file, so bundle validation calls this.
    pub fn is_consistent(&self) -> bool {
        self.errors <= self.count && self.count == self.hist.count() && self.hist.is_consistent()
    }

    /// Fraction of requests that failed, or `None` if there were none.
    pub fn error_rate(&self) -> Option<f64> {
        if self.count == 0 {
            None
        } else {
            Some(self.errors as f64 / self.count as f64)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn stats_of(ops: &[(u64, bool)]) -> RedStats {
        let mut s = RedStats::new();
        for &(lat, err) in ops {
            s.record(lat, err);
        }
        s
    }

    fn holds_invariants(s: &RedStats) -> bool {
        s.errors() <= s.count() && s.count() == s.hist().count()
    }

    #[test]
    fn consistency_check_catches_lying_stats() {
        let parse = |s: &str| serde_json::from_str::<RedStats>(s).expect("shape is valid");
        // errors > count
        let a = r#"{"count":1,"errors":5,"hist":{"counts":{"3":1},"total":1}}"#;
        assert!(!parse(a).is_consistent());
        // count disagrees with the histogram
        let b = r#"{"count":9,"errors":0,"hist":{"counts":{"3":1},"total":1}}"#;
        assert!(!parse(b).is_consistent());
        // fine
        let c = r#"{"count":1,"errors":1,"hist":{"counts":{"3":1},"total":1}}"#;
        assert!(parse(c).is_consistent());
    }

    #[test]
    fn error_rate_is_none_when_empty() {
        assert_eq!(RedStats::new().error_rate(), None);
    }

    #[test]
    fn error_rate_counts_failures() {
        let s = stats_of(&[(10, false), (20, true), (30, false), (40, true)]);
        assert_eq!(s.count(), 4);
        assert_eq!(s.errors(), 2);
        assert_eq!(s.error_rate(), Some(0.5));
    }

    proptest! {
        // P10: invariants hold after any records and merges.
        #[test]
        fn invariants_hold_after_records_and_merges(
            a in proptest::collection::vec((any::<u64>(), any::<bool>()), 0..60),
            b in proptest::collection::vec((any::<u64>(), any::<bool>()), 0..60),
        ) {
            let sa = stats_of(&a);
            let sb = stats_of(&b);
            prop_assert!(holds_invariants(&sa));
            prop_assert!(holds_invariants(&sb));
            prop_assert!(sa.is_consistent() && sb.is_consistent());

            let mut merged = sa.clone();
            merged.merge(&sb);
            prop_assert!(holds_invariants(&merged));

            // Merging equals recording everything into one.
            let all: Vec<(u64, bool)> = a.iter().chain(b.iter()).copied().collect();
            prop_assert_eq!(merged, stats_of(&all));
        }
    }
}
