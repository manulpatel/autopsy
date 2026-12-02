//! The bundle: one validated incident.
//!
//! Idea ("parse, don't validate"): the only ways to get a `Bundle` are
//! `Bundle::new` and the decode functions, and both check every rule. Any
//! code that holds a `Bundle` can trust it without checking again. `Bundle`
//! deliberately does not implement `Deserialize`, so nobody can build an
//! unchecked one straight from JSON.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::change::{ChangeEvent, ChangeId, TraceId};
use crate::claims::{parse_postmortem, Postmortem, PostmortemError};
use crate::error::{BundleError, ValidationError};
use crate::ids::{EdgeKey, ServiceId};
use crate::red::RedStats;
use crate::time::{BucketTs, BUCKET_SECS};

/// Version of the `.autopsy` format this crate reads and writes.
pub const BUNDLE_FORMAT_VERSION: u32 = 1;

// ----- limits (one place, easy to change) -----
/// Longest window we accept: 8 hours of 10-second buckets.
pub const MAX_WINDOW_BUCKETS: u32 = 2_880;
pub const MAX_SERIES_ENTRIES: usize = 100_000;
pub const MAX_EDGE_ENTRIES: usize = 100_000;
pub const MAX_EXEMPLAR_ENTRIES: usize = 100_000;
pub const MAX_CHANGES: usize = 1_000;
pub const MAX_EXEMPLARS_PER_ENTRY: usize = 3;
pub const MAX_SERVICES_PER_CHANGE: usize = 16;
pub const MAX_NAME_BYTES: usize = 128;
pub const MAX_CHANGE_ID_BYTES: usize = 64;
pub const MAX_DESCRIPTION_BYTES: usize = 200;

/// The time range an incident covers: `[start, end)`, whole 10-second buckets.
/// "Half-open" means `start` is inside and `end` is the first bucket after.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    pub start: BucketTs,
    pub end: BucketTs,
}

impl Window {
    /// How many 10-second buckets fit in the window (0 if reversed).
    pub fn bucket_count(&self) -> u32 {
        // saturating_sub: a hostile file could hold i64::MIN and i64::MAX.
        let secs = self.end.secs().saturating_sub(self.start.secs());
        if secs <= 0 {
            return 0;
        }
        u32::try_from(secs / BUCKET_SECS).unwrap_or(u32::MAX)
    }

    pub fn contains(&self, bucket: BucketTs) -> bool {
        self.start <= bucket && bucket < self.end
    }
}

/// The RED stats of one service in one bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeriesEntry {
    pub service: ServiceId,
    pub bucket: BucketTs,
    pub stats: RedStats,
}

impl SeriesEntry {
    /// What identifies this entry. Used for sorting and duplicate checks.
    fn key(&self) -> (&ServiceId, BucketTs) {
        (&self.service, self.bucket)
    }
}

/// The RED stats of one call edge (caller -> callee) in one bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeEntry {
    pub edge: EdgeKey,
    pub bucket: BucketTs,
    pub stats: RedStats,
}

impl EdgeEntry {
    fn key(&self) -> (&EdgeKey, BucketTs) {
        (&self.edge, self.bucket)
    }
}

/// A few example trace ids of failed requests: the evidence behind the numbers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExemplarEntry {
    pub service: ServiceId,
    pub bucket: BucketTs,
    pub error_traces: Vec<TraceId>,
}

impl ExemplarEntry {
    fn key(&self) -> (&ServiceId, BucketTs) {
        (&self.service, self.bucket)
    }
}

/// A validated incident. Fields are private; read them with the getters.
///
/// Every vector is sorted by its key and has no duplicate keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Bundle {
    version: u32,
    window: Window,
    series: Vec<SeriesEntry>,
    edges: Vec<EdgeEntry>,
    changes: Vec<ChangeEvent>,
    exemplars: Vec<ExemplarEntry>,
    /// Calls as their CALLERS saw them (spec 13): caller -> callee counts from the
    /// caller's own CLIENT spans. They keep arriving when the callee's own telemetry
    /// stops, which is how a dropout is told apart from an outage. Empty in bundles
    /// written before spec 13; an empty list is not written, so those stay byte-identical.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    client_calls: Vec<EdgeEntry>,
    /// Optional AI-written claims. Not evidence: only checked against it. Absent means
    /// the key is not written, so old bundles stay byte-identical.
    #[serde(skip_serializing_if = "Option::is_none")]
    postmortem: Option<Postmortem>,
}

impl Bundle {
    /// Check every rule and build a bundle. Entries may arrive in any order;
    /// they are sorted, so equal content always gives an equal `Bundle`.
    pub fn new(
        window: Window,
        mut series: Vec<SeriesEntry>,
        mut edges: Vec<EdgeEntry>,
        mut changes: Vec<ChangeEvent>,
        mut exemplars: Vec<ExemplarEntry>,
    ) -> Result<Self, ValidationError> {
        // 1. The window itself.
        check_window(&window)?;

        // 2. Sizes first, so we never sort something enormous.
        check_count("series entries", series.len(), MAX_SERIES_ENTRIES)?;
        check_count("edge entries", edges.len(), MAX_EDGE_ENTRIES)?;
        check_count("exemplar entries", exemplars.len(), MAX_EXEMPLAR_ENTRIES)?;
        check_count("change events", changes.len(), MAX_CHANGES)?;

        // 3. Sort by key. After sorting, equal keys sit next to each other.
        series.sort_by(|a, b| a.key().cmp(&b.key()));
        edges.sort_by(|a, b| a.key().cmp(&b.key()));
        exemplars.sort_by(|a, b| a.key().cmp(&b.key()));

        // 4. Duplicates: compare each entry with its neighbour (one pass).
        if series.windows(2).any(|w| w[0].key() == w[1].key()) {
            return Err(ValidationError::Duplicate { what: "series" });
        }
        if edges.windows(2).any(|w| w[0].key() == w[1].key()) {
            return Err(ValidationError::Duplicate { what: "edge" });
        }
        if exemplars.windows(2).any(|w| w[0].key() == w[1].key()) {
            return Err(ValidationError::Duplicate { what: "exemplar" });
        }

        // 5. Per-entry rules.
        for entry in &series {
            check_bucket(&window, entry.bucket, "series")?;
            check_name(&entry.service)?;
            if !entry.stats.is_consistent() {
                return Err(ValidationError::InconsistentStats { what: "series" });
            }
        }
        for entry in &edges {
            check_bucket(&window, entry.bucket, "edge")?;
            check_name(&entry.edge.caller)?;
            check_name(&entry.edge.callee)?;
            if entry.edge.caller == entry.edge.callee {
                return Err(ValidationError::SelfLoop);
            }
            if !entry.stats.is_consistent() {
                return Err(ValidationError::InconsistentStats { what: "edge" });
            }
        }
        for entry in &exemplars {
            check_bucket(&window, entry.bucket, "exemplar")?;
            check_name(&entry.service)?;
            check_count(
                "trace ids per exemplar entry",
                entry.error_traces.len(),
                MAX_EXEMPLARS_PER_ENTRY,
            )?;
        }

        // 6. Change events (also sorts each change's service list).
        check_changes(&mut changes)?;

        Ok(Self {
            client_calls: Vec::new(),
            postmortem: None,
            version: BUNDLE_FORMAT_VERSION,
            window,
            series,
            edges,
            changes,
            exemplars,
        })
    }

    pub fn version(&self) -> u32 {
        self.version
    }

    /// The attached postmortem, if any.
    pub fn postmortem(&self) -> Option<&Postmortem> {
        self.postmortem.as_ref()
    }

    /// The same bundle with a postmortem attached (replacing any earlier one). The
    /// postmortem is validated by the same rules `parse_postmortem` applies to a file, so
    /// a bundle can never hold one the checker would refuse. The evidence is untouched.
    pub fn with_postmortem(mut self, postmortem: Postmortem) -> Result<Self, PostmortemError> {
        // Round-trip through the parser: it enforces the size, claim-count and tolerance limits.
        let bytes =
            serde_json::to_vec(&postmortem).map_err(|e| PostmortemError::Json(e.to_string()))?;
        self.postmortem = Some(parse_postmortem(&bytes)?);
        Ok(self)
    }

    /// The same bundle with caller-side call counts (spec 13), checked by the same
    /// rules as `edges`: sorted, no duplicates, inside the window, consistent stats.
    pub fn with_client_calls(mut self, mut calls: Vec<EdgeEntry>) -> Result<Self, ValidationError> {
        check_count("client call entries", calls.len(), MAX_EDGE_ENTRIES)?;
        calls.sort_by(|a, b| a.key().cmp(&b.key()));
        if calls.windows(2).any(|w| w[0].key() == w[1].key()) {
            return Err(ValidationError::Duplicate {
                what: "client call",
            });
        }
        for entry in &calls {
            check_bucket(&self.window, entry.bucket, "client call")?;
            check_name(&entry.edge.caller)?;
            check_name(&entry.edge.callee)?;
            if entry.edge.caller == entry.edge.callee {
                return Err(ValidationError::SelfLoop);
            }
            if !entry.stats.is_consistent() {
                return Err(ValidationError::InconsistentStats {
                    what: "client call",
                });
            }
        }
        self.client_calls = calls;
        Ok(self)
    }

    /// Caller-side call counts (spec 13). Empty for bundles without them.
    pub fn client_calls(&self) -> &[EdgeEntry] {
        &self.client_calls
    }

    /// The same bundle without a postmortem.
    pub fn without_postmortem(mut self) -> Self {
        self.postmortem = None;
        self
    }

    pub fn window(&self) -> Window {
        self.window
    }

    pub fn series(&self) -> &[SeriesEntry] {
        &self.series
    }

    pub fn edges(&self) -> &[EdgeEntry] {
        &self.edges
    }

    pub fn changes(&self) -> &[ChangeEvent] {
        &self.changes
    }

    pub fn exemplars(&self) -> &[ExemplarEntry] {
        &self.exemplars
    }

    /// JSON, then gzip. See `codec.rs`.
    pub fn encode(&self) -> Result<Vec<u8>, BundleError> {
        crate::codec::encode(self)
    }

    /// Read and fully validate a `.autopsy` file's bytes. See `codec.rs`.
    pub fn decode(bytes: &[u8]) -> Result<Self, BundleError> {
        crate::codec::decode(bytes)
    }

    /// Human-readable JSON (not compressed).
    pub fn to_json_pretty(&self) -> Result<String, BundleError> {
        crate::codec::to_json_pretty(self)
    }
}

// ----- small checking helpers -----

fn check_window(window: &Window) -> Result<(), ValidationError> {
    if !window.start.is_aligned() || !window.end.is_aligned() {
        return Err(ValidationError::UnalignedBucket { what: "window" });
    }
    if window.start >= window.end {
        return Err(ValidationError::EmptyWindow);
    }
    let buckets = window.bucket_count();
    if buckets > MAX_WINDOW_BUCKETS {
        return Err(ValidationError::WindowTooLong {
            buckets,
            max: MAX_WINDOW_BUCKETS,
        });
    }
    Ok(())
}

pub(crate) fn check_count(
    what: &'static str,
    count: usize,
    max: usize,
) -> Result<(), ValidationError> {
    if count > max {
        Err(ValidationError::TooMany { what, count, max })
    } else {
        Ok(())
    }
}

fn check_bucket(
    window: &Window,
    bucket: BucketTs,
    what: &'static str,
) -> Result<(), ValidationError> {
    if !bucket.is_aligned() {
        return Err(ValidationError::UnalignedBucket { what });
    }
    if !window.contains(bucket) {
        return Err(ValidationError::OutsideWindow { what });
    }
    Ok(())
}

pub(crate) fn check_name(name: &ServiceId) -> Result<(), ValidationError> {
    if name.as_str().len() > MAX_NAME_BYTES {
        Err(ValidationError::TooLong {
            what: "service name",
            max: MAX_NAME_BYTES,
        })
    } else {
        Ok(())
    }
}

/// Checks every change event and puts the list in its final order.
/// Changes may lie outside the window on purpose: a deploy just before the
/// window can be the cause of what happens inside it.
fn check_changes(changes: &mut [ChangeEvent]) -> Result<(), ValidationError> {
    let mut seen_ids: BTreeSet<ChangeId> = BTreeSet::new();
    for change in changes.iter_mut() {
        // `insert` returns false when the id was already in the set.
        if !seen_ids.insert(change.id.clone()) {
            return Err(ValidationError::DuplicateChangeId);
        }
        // Per-change rules (lengths, services). Shared with the recorder's
        // `POST /changes`, so a bad change is refused when it arrives.
        change.validate()?;
        change.services.sort();
    }
    check_reverts(changes)?;
    // Ids are unique, so (time, id) is a total order: the result is deterministic.
    changes.sort_by(|a, b| (a.at_unix_secs, &a.id).cmp(&(b.at_unix_secs, &b.id)));
    Ok(())
}

/// Rules for `reverts`. Ids are already known to be unique.
///
/// A target must be STRICTLY earlier in time. Time only goes up along a
/// revert link, so a cycle (A undoes B, B undoes A) cannot exist, and no
/// separate cycle search is needed.
fn check_reverts(changes: &[ChangeEvent]) -> Result<(), ValidationError> {
    let times: BTreeMap<&ChangeId, i64> = changes.iter().map(|c| (&c.id, c.at_unix_secs)).collect();
    let mut already_reverted: BTreeSet<&ChangeId> = BTreeSet::new();
    for change in changes {
        let Some(target) = &change.reverts else {
            continue;
        };
        if target == &change.id {
            return Err(ValidationError::RevertsItself);
        }
        let Some(target_time) = times.get(target) else {
            return Err(ValidationError::UnknownRevertTarget);
        };
        if *target_time >= change.at_unix_secs {
            return Err(ValidationError::RevertNotEarlier);
        }
        // `insert` returns false when something already reverted this target.
        if !already_reverted.insert(target) {
            return Err(ValidationError::RevertedTwice);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::change::ChangeKind;
    use crate::test_support::arb_parts;
    use proptest::prelude::*;

    // ----- tiny builders so tests read like sentences -----

    const BASE: i64 = 1_000;

    fn t(bucket_index: i64) -> BucketTs {
        BucketTs::from_unix_secs(BASE + bucket_index * BUCKET_SECS)
    }

    fn win(buckets: i64) -> Window {
        Window {
            start: t(0),
            end: t(buckets),
        }
    }

    fn svc(name: &str) -> ServiceId {
        ServiceId::new(name)
    }

    fn stats(count: u64, errors: u64) -> RedStats {
        let mut s = RedStats::new();
        for i in 0..count {
            s.record(1_000, i < errors);
        }
        s
    }

    fn series(name: &str, bucket_index: i64) -> SeriesEntry {
        SeriesEntry {
            service: svc(name),
            bucket: t(bucket_index),
            stats: stats(3, 1),
        }
    }

    fn edge(caller: &str, callee: &str, bucket_index: i64) -> EdgeEntry {
        EdgeEntry {
            edge: EdgeKey {
                caller: svc(caller),
                callee: svc(callee),
            },
            bucket: t(bucket_index),
            stats: stats(2, 0),
        }
    }

    fn change(id: &str, at: i64, services: &[&str]) -> ChangeEvent {
        ChangeEvent {
            id: ChangeId::new(id),
            at_unix_secs: at,
            services: services.iter().map(|s| svc(s)).collect(),
            kind: ChangeKind::Deploy,
            description: "test change".to_owned(),
            reverts: None,
            source: None,
        }
    }

    /// A change that undoes `target`.
    fn reverting(id: &str, at: i64, target: &str) -> ChangeEvent {
        let mut c = change(id, at, &["a"]);
        c.reverts = Some(ChangeId::new(target));
        c
    }

    fn changes_only(changes: Vec<ChangeEvent>) -> Result<Bundle, ValidationError> {
        build(vec![], vec![], changes, vec![])
    }

    fn exemplar(name: &str, bucket_index: i64, how_many: usize) -> ExemplarEntry {
        ExemplarEntry {
            service: svc(name),
            bucket: t(bucket_index),
            error_traces: (0..how_many)
                .map(|i| TraceId::parse(&format!("{i:032x}")).expect("valid hex id"))
                .collect(),
        }
    }

    /// Build with a 10-bucket window and no other pieces unless given.
    fn build(
        series: Vec<SeriesEntry>,
        edges: Vec<EdgeEntry>,
        changes: Vec<ChangeEvent>,
        exemplars: Vec<ExemplarEntry>,
    ) -> Result<Bundle, ValidationError> {
        Bundle::new(win(10), series, edges, changes, exemplars)
    }

    fn only_series(s: Vec<SeriesEntry>) -> Result<Bundle, ValidationError> {
        build(s, vec![], vec![], vec![])
    }

    // ----- the happy path -----

    #[test]
    fn a_valid_bundle_builds_and_is_sorted() {
        let b = build(
            vec![series("payment", 2), series("cart", 5), series("cart", 1)],
            vec![edge("cart", "payment", 3)],
            vec![change("b", 50, &["cart"]), change("a", 50, &["cart"])],
            vec![exemplar("cart", 1, 2)],
        )
        .expect("valid");
        let keys: Vec<(&str, i64)> = b
            .series()
            .iter()
            .map(|e| (e.service.as_str(), e.bucket.secs()))
            .collect();
        assert_eq!(keys, [("cart", 1_010), ("cart", 1_050), ("payment", 1_020)]);
        // Same time, so ordered by id.
        assert_eq!(b.changes()[0].id.as_str(), "a");
        assert_eq!(b.version(), BUNDLE_FORMAT_VERSION);
    }

    #[test]
    fn changes_may_lie_outside_the_window() {
        let before = change("early", -5_000, &["cart"]);
        let after = change("late", 99_999_999, &["cart"]);
        assert!(build(vec![], vec![], vec![before, after], vec![]).is_ok());
    }

    #[test]
    fn cycles_between_different_services_are_allowed() {
        let edges = vec![edge("a", "b", 0), edge("b", "a", 0)];
        assert!(build(vec![], edges, vec![], vec![]).is_ok());
    }

    #[test]
    fn a_change_keeps_its_services_sorted() {
        let b = build(
            vec![],
            vec![],
            vec![change("x", 0, &["payment", "cart", "email"])],
            vec![],
        )
        .expect("valid");
        let names: Vec<&str> = b.changes()[0]
            .services
            .iter()
            .map(ServiceId::as_str)
            .collect();
        assert_eq!(names, ["cart", "email", "payment"]);
    }

    // ----- window rules -----

    #[test]
    fn window_must_not_be_empty_or_reversed() {
        let empty = Window {
            start: t(3),
            end: t(3),
        };
        let reversed = Window {
            start: t(5),
            end: t(2),
        };
        for w in [empty, reversed] {
            let r = Bundle::new(w, vec![], vec![], vec![], vec![]);
            assert_eq!(r.err(), Some(ValidationError::EmptyWindow));
        }
    }

    #[test]
    fn window_length_is_capped_at_2880_buckets() {
        assert!(Bundle::new(win(2_880), vec![], vec![], vec![], vec![]).is_ok());
        let r = Bundle::new(win(2_881), vec![], vec![], vec![], vec![]);
        assert_eq!(
            r.err(),
            Some(ValidationError::WindowTooLong {
                buckets: 2_881,
                max: 2_880
            })
        );
    }

    #[test]
    fn window_ends_must_be_multiples_of_ten_seconds() {
        let five: BucketTs = serde_json::from_str("1005").expect("integer parses");
        let w = Window {
            start: five,
            end: t(10),
        };
        let r = Bundle::new(w, vec![], vec![], vec![], vec![]);
        assert_eq!(
            r.err(),
            Some(ValidationError::UnalignedBucket { what: "window" })
        );
    }

    #[test]
    fn extreme_window_values_do_not_overflow() {
        let w = Window {
            start: BucketTs::from_unix_secs(i64::MIN),
            end: BucketTs::from_unix_secs(i64::MAX),
        };
        // Must be an error, not a panic.
        assert!(Bundle::new(w, vec![], vec![], vec![], vec![]).is_err());
    }

    #[test]
    fn window_helpers() {
        let w = win(10);
        assert_eq!(w.bucket_count(), 10);
        assert!(w.contains(t(0)));
        assert!(w.contains(t(9)));
        assert!(!w.contains(t(10))); // end is exclusive
        assert!(!w.contains(t(-1)));
    }

    // ----- entry rules -----

    #[test]
    fn entries_outside_the_window_are_rejected() {
        let outside = || ValidationError::OutsideWindow { what: "series" };
        assert_eq!(only_series(vec![series("a", 10)]).err(), Some(outside()));
        assert_eq!(only_series(vec![series("a", -1)]).err(), Some(outside()));

        let r = build(vec![], vec![edge("a", "b", 10)], vec![], vec![]);
        assert_eq!(
            r.err(),
            Some(ValidationError::OutsideWindow { what: "edge" })
        );
        let r = build(vec![], vec![], vec![], vec![exemplar("a", 10, 1)]);
        assert_eq!(
            r.err(),
            Some(ValidationError::OutsideWindow { what: "exemplar" })
        );
    }

    #[test]
    fn unaligned_entry_buckets_are_rejected() {
        let mut entry = series("a", 1);
        entry.bucket = serde_json::from_str("1015").expect("integer parses");
        assert_eq!(
            only_series(vec![entry]).err(),
            Some(ValidationError::UnalignedBucket { what: "series" })
        );
    }

    #[test]
    fn duplicate_entries_are_rejected() {
        assert_eq!(
            only_series(vec![series("a", 1), series("a", 1)]).err(),
            Some(ValidationError::Duplicate { what: "series" })
        );
        let r = build(
            vec![],
            vec![edge("a", "b", 1), edge("a", "b", 1)],
            vec![],
            vec![],
        );
        assert_eq!(r.err(), Some(ValidationError::Duplicate { what: "edge" }));
        let r = build(
            vec![],
            vec![],
            vec![],
            vec![exemplar("a", 1, 1), exemplar("a", 1, 1)],
        );
        assert_eq!(
            r.err(),
            Some(ValidationError::Duplicate { what: "exemplar" })
        );
        // Same service, different bucket: not a duplicate.
        assert!(only_series(vec![series("a", 1), series("a", 2)]).is_ok());
    }

    #[test]
    fn lying_statistics_are_rejected() {
        // Valid JSON shape, but errors > count. serde alone accepts this.
        let liar: RedStats =
            serde_json::from_str(r#"{"count":1,"errors":5,"hist":{"counts":{"3":1},"total":1}}"#)
                .expect("shape is valid");
        let mut entry = series("a", 1);
        entry.stats = liar.clone();
        assert_eq!(
            only_series(vec![entry]).err(),
            Some(ValidationError::InconsistentStats { what: "series" })
        );
        let mut e = edge("a", "b", 1);
        e.stats = liar;
        assert_eq!(
            build(vec![], vec![e], vec![], vec![]).err(),
            Some(ValidationError::InconsistentStats { what: "edge" })
        );
    }

    #[test]
    fn an_edge_from_a_service_to_itself_is_rejected() {
        let r = build(vec![], vec![edge("a", "a", 1)], vec![], vec![]);
        assert_eq!(r.err(), Some(ValidationError::SelfLoop));
    }

    #[test]
    fn at_most_three_trace_ids_per_exemplar_entry() {
        assert!(build(vec![], vec![], vec![], vec![exemplar("a", 1, 3)]).is_ok());
        let r = build(vec![], vec![], vec![], vec![exemplar("a", 1, 4)]);
        assert_eq!(
            r.err(),
            Some(ValidationError::TooMany {
                what: "trace ids per exemplar entry",
                count: 4,
                max: 3
            })
        );
    }

    // ----- change rules -----

    #[test]
    fn change_ids_must_be_unique() {
        let r = build(
            vec![],
            vec![],
            vec![change("x", 1, &["a"]), change("x", 2, &["b"])],
            vec![],
        );
        assert_eq!(r.err(), Some(ValidationError::DuplicateChangeId));
    }

    #[test]
    fn a_change_needs_between_one_and_sixteen_distinct_services() {
        let none = build(vec![], vec![], vec![change("x", 1, &[])], vec![]);
        assert_eq!(none.err(), Some(ValidationError::EmptyChangeServices));

        let many: Vec<String> = (0..17).map(|i| format!("s{i}")).collect();
        let many_refs: Vec<&str> = many.iter().map(String::as_str).collect();
        let r = build(vec![], vec![], vec![change("x", 1, &many_refs)], vec![]);
        assert_eq!(
            r.err(),
            Some(ValidationError::TooMany {
                what: "services per change",
                count: 17,
                max: 16
            })
        );

        let dup = build(vec![], vec![], vec![change("x", 1, &["a", "a"])], vec![]);
        assert_eq!(
            dup.err(),
            Some(ValidationError::Duplicate {
                what: "change service"
            })
        );
    }

    // ----- reverts -----

    #[test]
    fn a_change_can_undo_an_earlier_change() {
        let b = changes_only(vec![change("on", 100, &["a"]), reverting("off", 200, "on")])
            .expect("valid");
        let off = b.changes().iter().find(|c| c.id.as_str() == "off");
        assert_eq!(
            off.and_then(|c| c.reverts.as_ref()).map(ChangeId::as_str),
            Some("on")
        );
    }

    #[test]
    fn a_chain_of_reverts_is_allowed() {
        // C undoes B, which undid A: "revert the revert".
        let r = changes_only(vec![
            change("a", 100, &["a"]),
            reverting("b", 200, "a"),
            reverting("c", 300, "b"),
        ]);
        assert!(r.is_ok());
    }

    #[test]
    fn a_revert_of_an_unknown_change_is_rejected() {
        let r = changes_only(vec![reverting("off", 200, "nope")]);
        assert_eq!(r.err(), Some(ValidationError::UnknownRevertTarget));
    }

    #[test]
    fn a_change_cannot_revert_itself() {
        let r = changes_only(vec![reverting("x", 200, "x")]);
        assert_eq!(r.err(), Some(ValidationError::RevertsItself));
    }

    #[test]
    fn the_target_must_be_strictly_earlier() {
        let same_time = changes_only(vec![change("on", 100, &["a"]), reverting("off", 100, "on")]);
        assert_eq!(same_time.err(), Some(ValidationError::RevertNotEarlier));
        let target_later =
            changes_only(vec![change("on", 300, &["a"]), reverting("off", 200, "on")]);
        assert_eq!(target_later.err(), Some(ValidationError::RevertNotEarlier));
    }

    #[test]
    fn a_cycle_cannot_be_built() {
        // A undoes B and B undoes A. Whichever is later in time would have
        // to undo something later than itself, so one link always fails.
        let r = changes_only(vec![reverting("a", 100, "b"), reverting("b", 200, "a")]);
        assert_eq!(r.err(), Some(ValidationError::RevertNotEarlier));
    }

    #[test]
    fn a_change_cannot_be_undone_twice() {
        let r = changes_only(vec![
            change("on", 100, &["a"]),
            reverting("off-1", 200, "on"),
            reverting("off-2", 300, "on"),
        ]);
        assert_eq!(r.err(), Some(ValidationError::RevertedTwice));
    }

    // ----- size and text limits -----

    #[test]
    fn too_many_entries_are_rejected_before_any_sorting() {
        let many: Vec<SeriesEntry> = (0..=MAX_SERIES_ENTRIES).map(|_| series("a", 1)).collect();
        assert_eq!(
            only_series(many).err(),
            Some(ValidationError::TooMany {
                what: "series entries",
                count: MAX_SERIES_ENTRIES + 1,
                max: MAX_SERIES_ENTRIES
            })
        );
    }

    #[test]
    fn long_text_is_rejected() {
        let long_name = "x".repeat(MAX_NAME_BYTES + 1);
        assert_eq!(
            only_series(vec![series(&long_name, 1)]).err(),
            Some(ValidationError::TooLong {
                what: "service name",
                max: MAX_NAME_BYTES
            })
        );
        assert!(only_series(vec![series(&"x".repeat(MAX_NAME_BYTES), 1)]).is_ok());

        let long_id = "i".repeat(MAX_CHANGE_ID_BYTES + 1);
        let r = build(vec![], vec![], vec![change(&long_id, 1, &["a"])], vec![]);
        assert_eq!(
            r.err(),
            Some(ValidationError::TooLong {
                what: "change id",
                max: MAX_CHANGE_ID_BYTES
            })
        );

        let mut c = change("x", 1, &["a"]);
        c.description = "d".repeat(MAX_DESCRIPTION_BYTES + 1);
        let r = build(vec![], vec![], vec![c], vec![]);
        assert_eq!(
            r.err(),
            Some(ValidationError::TooLong {
                what: "change description",
                max: MAX_DESCRIPTION_BYTES
            })
        );
    }

    // ----- properties -----

    proptest! {
        // B2: the order the pieces arrive in never changes the bundle.
        #[test]
        fn input_order_does_not_change_the_bundle(
            (parts, series, edges, exemplars, changes) in arb_parts().prop_flat_map(|p| (
                Just(p.clone()),
                Just(p.series.clone()).prop_shuffle(),
                Just(p.edges.clone()).prop_shuffle(),
                Just(p.exemplars.clone()).prop_shuffle(),
                Just(p.changes.clone()).prop_shuffle(),
            ))
        ) {
            let in_given_order = parts.clone().build();
            let shuffled = Bundle::new(parts.window, series, edges, changes, exemplars)
                .expect("a shuffle of valid parts is valid");
            prop_assert_eq!(in_given_order, shuffled);
        }

        // R1: in every valid bundle, a revert points at a change that exists
        // and is strictly earlier, and no change is undone twice. (So a
        // cycle is impossible: time only goes up along a revert link.)
        #[test]
        fn reverts_always_point_to_an_earlier_change(parts in arb_parts()) {
            let b = parts.build();
            let mut targets = BTreeSet::new();
            for c in b.changes() {
                if let Some(t) = &c.reverts {
                    let target_time = b.changes().iter().find(|x| &x.id == t).map(|x| x.at_unix_secs);
                    let earlier = target_time.is_some_and(|tt| tt < c.at_unix_secs);
                    let first_time = targets.insert(t.clone());
                    prop_assert!(earlier);
                    prop_assert!(first_time);
                }
            }
        }

        // Every bundle the strategy builds has its vectors sorted and unique.
        #[test]
        fn built_bundles_are_sorted_and_unique(parts in arb_parts()) {
            let b = parts.build();
            prop_assert!(b.series().windows(2).all(|w| w[0].key() < w[1].key()));
            prop_assert!(b.edges().windows(2).all(|w| w[0].key() < w[1].key()));
            prop_assert!(b.exemplars().windows(2).all(|w| w[0].key() < w[1].key()));
        }
    }
}
