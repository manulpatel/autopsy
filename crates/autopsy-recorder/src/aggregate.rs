//! The aggregator: turns observations into 10-second RED statistics.
//!
//! This file is the attribution input of the whole product, so it is pure and
//! synchronous on purpose: no tokio, no sockets, no clock (time arrives as a
//! plain `now_secs` argument). One task owns an `Aggregator` and nobody else
//! touches it, so it needs no lock. That also makes it property-testable.
//!
//! How to read it: `ingest` (spans in), `add_change` (changes in),
//! `build_bundle` (the file out). Every structure that grows with traffic has
//! a cap from `Limits` and an eviction rule, listed in `docs/RECEIVER.md`.
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use autopsy_core::bundle::{
    EdgeEntry, ExemplarEntry, SeriesEntry, Window, MAX_EXEMPLARS_PER_ENTRY, MAX_NAME_BYTES,
};
use autopsy_core::{
    BucketTs, Bundle, ChangeEvent, ChangeId, ChangeKind, ChangeSource, EdgeKey, RedStats,
    ServiceId, TraceId, ValidationError, BUCKET_SECS,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::config::Limits;
use crate::export::ExportError;
use crate::otlp::ConvertCounts;

/// What kind of span it was (OTLP `SpanKind`, reduced to what we use).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The service handled a request. Counts.
    Server,
    /// The service handled a message. Counts.
    Consumer,
    /// INTERNAL, CLIENT, PRODUCER or unspecified. Only remembered so a child
    /// can find its parent.
    Other,
}

impl Kind {
    /// Does a span of this kind feed service and edge statistics?
    ///
    /// Why only the receiving side: a call A -> B is seen twice, as A's CLIENT
    /// span and as B's SERVER span. Counting both would double every call.
    pub fn counts(self) -> bool {
        matches!(self, Kind::Server | Kind::Consumer)
    }
}

/// One span reduced to what we need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    pub service: ServiceId,
    pub kind: Kind,
    pub trace_id: [u8; 16],
    pub span_id: [u8; 8],
    pub parent_span_id: Option<[u8; 8]>,
    /// Unix seconds of the span's END (decides the bucket).
    pub end_secs: i64,
    pub latency_us: u64,
    pub is_error: bool,
}

/// A span is identified by its trace id plus its span id.
type SpanKey = ([u8; 16], [u8; 8]);

/// A child span whose parent has not been seen yet.
#[derive(Debug)]
struct Waiting {
    parent: SpanKey,
    callee: ServiceId,
    bucket: BucketTs,
    latency_us: u64,
    is_error: bool,
}

/// Every counter. Property A2 says no span disappears without one of these.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Stats {
    /// Spans that fed service statistics (SERVER and CONSUMER).
    pub spans_counted: u64,
    /// Accepted spans of other kinds (only used to find parents).
    pub spans_lookup_only: u64,
    pub spans_out_of_range: u64,
    pub spans_service_cap: u64,
    pub spans_name_too_long: u64,
    pub spans_bad_ids: u64,
    /// The same trace id + span id seen twice (a retried batch): second copy dropped.
    pub spans_duplicate: u64,
    /// Not a drop: the span was kept with latency 0.
    pub spans_bad_times: u64,
    pub edges_recorded: u64,
    pub edges_cap: u64,
    /// The edge's bucket was already evicted when the parent arrived.
    pub edges_late: u64,
    pub orphans_expired: u64,
    pub changes_recorded: u64,
}

/// How full each structure is. Shown by `GET /status`, checked by property A4.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Sizes {
    pub services: usize,
    pub edge_keys: usize,
    pub series_entries: usize,
    pub edge_entries: usize,
    pub span_index: usize,
    pub orphans: usize,
    pub changes: usize,
}

/// A copy of the numbers, cheap enough to publish after every batch.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Snapshot {
    pub stats: Stats,
    pub sizes: Sizes,
}

/// A change as it arrives over HTTP. Missing id and time are filled in.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeDraft {
    #[serde(default)]
    pub id: Option<ChangeId>,
    #[serde(default)]
    pub at_unix_secs: Option<i64>,
    pub services: Vec<ServiceId>,
    pub kind: ChangeKind,
    pub description: String,
    #[serde(default)]
    pub reverts: Option<ChangeId>,
    /// `manual` or `flag_watcher`. A change posted by hand without it is `manual`.
    /// `trace_version` is refused: only the recorder itself derives those.
    #[serde(default)]
    pub source: Option<ChangeSource>,
}

/// Why a change was refused.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ChangeError {
    /// Breaks one of the bundle rules (lengths, services, `reverts`, ids).
    #[error("invalid change: {0}")]
    Invalid(#[from] ValidationError),
    /// The cap on stored changes is reached.
    #[error("the recorder already holds {max} changes")]
    Full { max: usize },
    /// The id or the source belongs to changes the recorder derives from the traces.
    #[error("ids starting with \"dep-\" and the source \"trace_version\" are reserved for deploys the recorder detects itself")]
    Reserved,
}

/// Change ids starting with this are reserved for deploys derived from the traces.
pub const RESERVED_ID_PREFIX: &str = "dep-";

/// Owns every statistic. See the module docs.
#[derive(Debug)]
pub struct Aggregator {
    limits: Limits,
    // Keys start with the bucket on purpose: the oldest bucket is the FIRST
    // entry of a BTreeMap, so retention is "remove from the front while old".
    series: BTreeMap<(BucketTs, ServiceId), RedStats>,
    edges: BTreeMap<(BucketTs, EdgeKey), RedStats>,
    /// The (at most 3) smallest error trace ids per service and bucket.
    exemplars: BTreeMap<(BucketTs, ServiceId), BTreeSet<[u8; 16]>>,
    services: BTreeSet<ServiceId>,
    edge_keys: BTreeSet<EdgeKey>,
    /// span -> service, for finding a child's parent. HashMap order is never read.
    index: HashMap<SpanKey, ServiceId>,
    /// Insertion order of `index`, to remove the oldest first.
    index_order: VecDeque<SpanKey>,
    /// Waiting children by arrival number (oldest = smallest number).
    orphans: BTreeMap<u64, Waiting>,
    /// parent -> arrival numbers of the children waiting for it.
    orphans_by_parent: HashMap<SpanKey, Vec<u64>>,
    next_orphan: u64,
    changes: Vec<ChangeEvent>,
    /// Bucket of the newest accepted span. Retention is measured from here.
    newest: Option<BucketTs>,
    stats: Stats,
}

impl Aggregator {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            series: BTreeMap::new(),
            edges: BTreeMap::new(),
            exemplars: BTreeMap::new(),
            services: BTreeSet::new(),
            edge_keys: BTreeSet::new(),
            index: HashMap::new(),
            index_order: VecDeque::new(),
            orphans: BTreeMap::new(),
            orphans_by_parent: HashMap::new(),
            next_orphan: 0,
            changes: Vec::new(),
            newest: None,
            stats: Stats::default(),
        }
    }

    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            stats: self.stats.clone(),
            sizes: Sizes {
                services: self.services.len(),
                edge_keys: self.edge_keys.len(),
                series_entries: self.series.len(),
                edge_entries: self.edges.len(),
                span_index: self.index.len(),
                orphans: self.orphans.len(),
                changes: self.changes.len(),
            },
        }
    }

    /// Add what the converter noticed in one request (see `ConvertCounts`).
    ///
    /// Spans dropped by the converter never become observations, so this is
    /// the only place their counters reach `Stats`.
    pub fn note_conversion(&mut self, counts: &ConvertCounts) {
        self.stats.spans_bad_ids += counts.spans_bad_ids;
        self.stats.spans_name_too_long += counts.spans_name_too_long;
        self.stats.spans_bad_times += counts.spans_bad_times;
    }

    /// Take in one batch. `now_secs` is the arrival time chosen by the caller.
    pub fn ingest(&mut self, now_secs: i64, spans: Vec<Observation>) {
        for span in spans {
            self.ingest_one(now_secs, span);
        }
    }

    fn ingest_one(&mut self, now_secs: i64, span: Observation) {
        // 0. Names must fit the bundle. The converter checks this too, early,
        // to avoid cloning huge names; this check keeps A3 true for any input.
        if span.service.as_str().len() > MAX_NAME_BYTES {
            self.stats.spans_name_too_long += 1;
            return;
        }
        // 1. Range check. A sender with a wrong clock must not erase history.
        let bucket = BucketTs::from_unix_secs(span.end_secs);
        let too_new = span.end_secs > now_secs.saturating_add(self.limits.future_slack_secs);
        if too_new || self.is_expired(bucket, now_secs) {
            self.stats.spans_out_of_range += 1;
            return;
        }
        let key: SpanKey = (span.trace_id, span.span_id);
        // 2. Duplicate: a client that did not see our 200 sends the batch again.
        if self.index.contains_key(&key) {
            self.stats.spans_duplicate += 1;
            return;
        }
        // 3. Service slot (cardinality cap).
        if !self.services.contains(&span.service) {
            if self.services.len() >= self.limits.max_services {
                self.stats.spans_service_cap += 1;
                return;
            }
            self.services.insert(span.service.clone());
        }
        // 4. Remember the span, then connect children that were waiting for it.
        self.remember(key, span.service.clone());
        self.resolve_waiting(key, &span.service);
        // 5. Count it, but only the receiving side of a call.
        if span.kind.counts() {
            self.count(&span, bucket, key);
        } else {
            self.stats.spans_lookup_only += 1;
        }
        self.advance(bucket);
    }

    fn count(&mut self, span: &Observation, bucket: BucketTs, key: SpanKey) {
        self.stats.spans_counted += 1;
        self.series
            .entry((bucket, span.service.clone()))
            .or_default()
            .record(span.latency_us, span.is_error);
        if span.is_error {
            let traces = self
                .exemplars
                .entry((bucket, span.service.clone()))
                .or_default();
            traces.insert(span.trace_id);
            // Keep the smallest ones: the choice then does not depend on the
            // order in which spans arrived (property A6).
            while traces.len() > MAX_EXEMPLARS_PER_ENTRY {
                traces.pop_last();
            }
        }
        let Some(parent_id) = span.parent_span_id else {
            return;
        };
        let parent_key: SpanKey = (key.0, parent_id);
        match self.index.get(&parent_key).cloned() {
            Some(parent_service) if parent_service != span.service => self.record_edge(
                parent_service,
                span.service.clone(),
                bucket,
                span.latency_us,
                span.is_error,
            ),
            // Same service: a call inside one service is not an edge.
            Some(_) => {}
            // The parent may simply be slower. Wait for it (bounded).
            None => self.wait_for_parent(Waiting {
                parent: parent_key,
                callee: span.service.clone(),
                bucket,
                latency_us: span.latency_us,
                is_error: span.is_error,
            }),
        }
    }

    /// Insert into the span index; remove the oldest entry if it is full.
    fn remember(&mut self, key: SpanKey, service: ServiceId) {
        // `key` is known to be new here (duplicates were dropped), so
        // `index_order` never holds the same key twice.
        self.index.insert(key, service);
        self.index_order.push_back(key);
        while self.index_order.len() > self.limits.max_span_index {
            if let Some(oldest) = self.index_order.pop_front() {
                self.index.remove(&oldest);
            }
        }
    }

    fn wait_for_parent(&mut self, waiting: Waiting) {
        while self.orphans.len() >= self.limits.max_orphans {
            self.expire_oldest_orphan();
        }
        let number = self.next_orphan;
        self.next_orphan += 1;
        self.orphans_by_parent
            .entry(waiting.parent)
            .or_default()
            .push(number);
        self.orphans.insert(number, waiting);
    }

    fn expire_oldest_orphan(&mut self) {
        let Some((number, waiting)) = self.orphans.pop_first() else {
            return;
        };
        self.stats.orphans_expired += 1;
        if let Some(numbers) = self.orphans_by_parent.get_mut(&waiting.parent) {
            numbers.retain(|n| *n != number);
            if numbers.is_empty() {
                self.orphans_by_parent.remove(&waiting.parent);
            }
        }
    }

    /// A span with this key just arrived: finish the edges of its waiting children.
    fn resolve_waiting(&mut self, parent: SpanKey, parent_service: &ServiceId) {
        let Some(numbers) = self.orphans_by_parent.remove(&parent) else {
            return;
        };
        for number in numbers {
            let Some(child) = self.orphans.remove(&number) else {
                continue;
            };
            if &child.callee != parent_service {
                self.record_edge(
                    parent_service.clone(),
                    child.callee,
                    child.bucket,
                    child.latency_us,
                    child.is_error,
                );
            }
        }
    }

    fn record_edge(
        &mut self,
        caller: ServiceId,
        callee: ServiceId,
        bucket: BucketTs,
        latency_us: u64,
        is_error: bool,
    ) {
        if self.is_evicted(bucket) {
            self.stats.edges_late += 1;
            return;
        }
        let edge = EdgeKey { caller, callee };
        if !self.edge_keys.contains(&edge) {
            if self.edge_keys.len() >= self.limits.max_edges {
                self.stats.edges_cap += 1;
                return;
            }
            self.edge_keys.insert(edge.clone());
        }
        self.edges
            .entry((bucket, edge))
            .or_default()
            .record(latency_us, is_error);
        self.stats.edges_recorded += 1;
    }

    // ----- retention -----

    /// Oldest bucket start (Unix seconds) we still keep, given the newest.
    fn oldest_kept_secs(&self, newest: BucketTs) -> i64 {
        let span = i64::try_from(self.limits.retained_buckets.saturating_sub(1))
            .unwrap_or(i64::MAX)
            .saturating_mul(BUCKET_SECS);
        // Saturating: a hostile timestamp near i64::MIN must not overflow.
        newest.secs().saturating_sub(span)
    }

    /// Is this bucket older than retention allows?
    fn is_evicted(&self, bucket: BucketTs) -> bool {
        match self.newest {
            Some(newest) => bucket.secs() < self.oldest_kept_secs(newest),
            None => false,
        }
    }

    /// The range rule for a NEW span. Before any span was accepted there is no
    /// newest bucket, so the arrival time stands in (otherwise the very first
    /// span could be from 1970 and make every later export too long).
    fn is_expired(&self, bucket: BucketTs, now_secs: i64) -> bool {
        let reference = self
            .newest
            .unwrap_or_else(|| BucketTs::from_unix_secs(now_secs));
        bucket.secs() < self.oldest_kept_secs(reference)
    }

    /// A span was accepted in `bucket`: move the newest mark and evict.
    fn advance(&mut self, bucket: BucketTs) {
        if self.newest.is_some_and(|newest| newest >= bucket) {
            return;
        }
        self.newest = Some(bucket);
        let cutoff = self.oldest_kept_secs(bucket);
        drop_old(&mut self.series, |k| k.0.secs() < cutoff);
        drop_old(&mut self.edges, |k| k.0.secs() < cutoff);
        drop_old(&mut self.exemplars, |k| k.0.secs() < cutoff);
    }

    // ----- changes -----

    /// Record one change event, checking the same rules as `Bundle::new`.
    ///
    /// Rules that need the other changes (`reverts`) are checked here because
    /// this struct owns the list. Because every change passes these checks on
    /// arrival, the export cannot fail on them later.
    pub fn add_change(
        &mut self,
        now_secs: i64,
        draft: ChangeDraft,
    ) -> Result<ChangeEvent, ChangeError> {
        if self.changes.len() >= self.limits.max_changes {
            return Err(ChangeError::Full {
                max: self.limits.max_changes,
            });
        }
        // Changes derived from the traces are made by the recorder itself at export
        // (spec 08, DEP). A poster may not claim that source, or take the `dep-` ids.
        if draft.source == Some(ChangeSource::TraceVersion)
            || draft
                .id
                .as_ref()
                .is_some_and(|id| id.as_str().starts_with(RESERVED_ID_PREFIX))
        {
            return Err(ChangeError::Reserved);
        }
        let id = match draft.id {
            Some(id) => id,
            None => self.next_free_change_id(),
        };
        let mut services = draft.services;
        services.sort();
        let change = ChangeEvent {
            id,
            at_unix_secs: draft.at_unix_secs.unwrap_or(now_secs),
            services,
            kind: draft.kind,
            description: draft.description,
            reverts: draft.reverts,
            source: Some(draft.source.unwrap_or(ChangeSource::Manual)),
        };
        change.validate()?;
        if self.changes.iter().any(|c| c.id == change.id) {
            return Err(ValidationError::DuplicateChangeId.into());
        }
        self.check_revert(&change)?;
        self.changes.push(change.clone());
        self.stats.changes_recorded += 1;
        Ok(change)
    }

    /// `chg-<n>` with the smallest n not yet used.
    fn next_free_change_id(&self) -> ChangeId {
        let mut n = self.changes.len() + 1;
        loop {
            let candidate = ChangeId::new(format!("chg-{n}"));
            if self.changes.iter().all(|c| c.id != candidate) {
                return candidate;
            }
            n += 1;
        }
    }

    /// The `reverts` rules, one new change at a time. The target must exist,
    /// be strictly earlier, and not be undone already. "Strictly earlier"
    /// also rules out cycles, as in `Bundle::new`.
    fn check_revert(&self, change: &ChangeEvent) -> Result<(), ValidationError> {
        let Some(target_id) = &change.reverts else {
            return Ok(());
        };
        if target_id == &change.id {
            return Err(ValidationError::RevertsItself);
        }
        let Some(target) = self.changes.iter().find(|c| &c.id == target_id) else {
            return Err(ValidationError::UnknownRevertTarget);
        };
        if target.at_unix_secs >= change.at_unix_secs {
            return Err(ValidationError::RevertNotEarlier);
        }
        if self
            .changes
            .iter()
            .any(|c| c.reverts.as_ref() == Some(target_id))
        {
            return Err(ValidationError::RevertedTwice);
        }
        Ok(())
    }

    // ----- export -----

    /// Build the bundle: whole COMPLETE buckets, from the oldest retained one
    /// up to (not including) the bucket of the newest span, which is still
    /// filling. Changes are all exported, even older than the window: a deploy
    /// just before the window can be the cause of what happens inside it.
    pub fn build_bundle(&self) -> Result<Bundle, ExportError> {
        let end = self.newest.ok_or(ExportError::NothingRecorded)?;
        let start = self
            .series
            .keys()
            .next()
            .map(|(bucket, _)| *bucket)
            .ok_or(ExportError::NothingRecorded)?;
        if end <= start {
            return Err(ExportError::NothingRecorded);
        }
        let series = self
            .series
            .iter()
            .filter(|((bucket, _), _)| *bucket < end)
            .map(|((bucket, service), stats)| SeriesEntry {
                service: service.clone(),
                bucket: *bucket,
                stats: stats.clone(),
            })
            .collect();
        let edges = self
            .edges
            .iter()
            .filter(|((bucket, _), _)| *bucket < end)
            .map(|((bucket, edge), stats)| EdgeEntry {
                edge: edge.clone(),
                bucket: *bucket,
                stats: stats.clone(),
            })
            .collect();
        let mut exemplars = Vec::new();
        for ((bucket, service), traces) in &self.exemplars {
            if *bucket >= end {
                continue;
            }
            let mut error_traces = Vec::new();
            for id in traces {
                error_traces.push(TraceId::parse(&hex(id))?);
            }
            exemplars.push(ExemplarEntry {
                service: service.clone(),
                bucket: *bucket,
                error_traces,
            });
        }
        let bundle = Bundle::new(
            Window { start, end },
            series,
            edges,
            self.changes.clone(),
            exemplars,
        )?;
        Ok(bundle)
    }
}

/// Remove entries from the FRONT of a sorted map while `is_old` says so.
fn drop_old<K: Ord, V>(map: &mut BTreeMap<K, V>, is_old: impl Fn(&K) -> bool) {
    while let Some(entry) = map.first_entry() {
        if is_old(entry.key()) {
            entry.remove();
        } else {
            break;
        }
    }
}

/// 16 bytes -> 32 lowercase hex characters (the text form of a trace id).
fn hex(bytes: &[u8; 16]) -> String {
    let mut text = String::with_capacity(32);
    for byte in bytes {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

#[cfg(test)]
mod tests {
    use proptest::collection::vec;
    use proptest::prelude::*;
    use proptest::sample::Index;

    use super::*;

    const T0: i64 = 1_700_000_000;
    /// "Now" for tests: after every generated span.
    const NOW: i64 = T0 + 1_000;

    fn svc(n: usize) -> ServiceId {
        ServiceId::new(format!("svc{n}"))
    }

    fn obs(service: usize, kind: Kind, span: u8, parent: Option<u8>, end: i64) -> Observation {
        Observation {
            service: svc(service),
            kind,
            trace_id: [7; 16],
            span_id: [span; 8],
            parent_span_id: parent.map(|p| [p; 8]),
            end_secs: end,
            latency_us: 1_000,
            is_error: false,
        }
    }

    fn draft(id: Option<&str>, at: Option<i64>, reverts: Option<&str>) -> ChangeDraft {
        ChangeDraft {
            id: id.map(ChangeId::new),
            at_unix_secs: at,
            services: vec![svc(0)],
            kind: ChangeKind::FeatureFlag,
            description: "flag on".to_owned(),
            reverts: reverts.map(ChangeId::new),
            source: None,
        }
    }

    // ----- examples -----

    #[test]
    fn only_server_and_consumer_spans_are_counted() {
        let mut agg = Aggregator::new(Limits::default());
        agg.ingest(
            NOW,
            vec![
                obs(0, Kind::Server, 1, None, T0 + 5),
                obs(0, Kind::Consumer, 2, None, T0 + 6),
                obs(0, Kind::Other, 3, None, T0 + 7),
                // A later bucket, so the first one is complete and exported.
                obs(0, Kind::Server, 4, None, T0 + 25),
            ],
        );
        assert_eq!(agg.stats().spans_counted, 3);
        assert_eq!(agg.stats().spans_lookup_only, 1);
        let bundle = agg.build_bundle().expect("exportable");
        // Bucket T0+20 holds the newest span and is still filling: not exported.
        assert_eq!(bundle.series().len(), 1);
        assert_eq!(bundle.series()[0].stats.count(), 2);
    }

    #[test]
    fn bucketing_uses_the_end_time() {
        let mut agg = Aggregator::new(Limits::default());
        agg.ingest(
            NOW,
            vec![
                obs(0, Kind::Server, 1, None, T0 + 9),
                obs(0, Kind::Server, 2, None, T0 + 10),
                obs(0, Kind::Server, 3, None, T0 + 30),
            ],
        );
        let bundle = agg.build_bundle().expect("exportable");
        let counts: Vec<(i64, u64)> = bundle
            .series()
            .iter()
            .map(|e| (e.bucket.secs(), e.stats.count()))
            .collect();
        assert_eq!(counts, vec![(T0, 1), (T0 + 10, 1)]);
    }

    #[test]
    fn a_child_arriving_before_its_parent_still_makes_the_edge() {
        let child = obs(1, Kind::Server, 2, Some(1), T0 + 5);
        let parent = obs(0, Kind::Other, 1, None, T0 + 5);
        let tick = obs(0, Kind::Server, 9, None, T0 + 25);
        let mut child_first = Aggregator::new(Limits::default());
        child_first.ingest(NOW, vec![child.clone()]);
        child_first.ingest(NOW, vec![parent.clone(), tick.clone()]);
        let mut parent_first = Aggregator::new(Limits::default());
        parent_first.ingest(NOW, vec![parent, child, tick]);
        let a = child_first.build_bundle().expect("exportable");
        let b = parent_first.build_bundle().expect("exportable");
        assert_eq!(a, b);
        assert_eq!(a.edges().len(), 1);
        assert_eq!(a.edges()[0].edge.caller, svc(0));
        assert_eq!(a.edges()[0].edge.callee, svc(1));
    }

    #[test]
    fn a_call_inside_one_service_makes_no_edge() {
        let mut agg = Aggregator::new(Limits::default());
        agg.ingest(
            NOW,
            vec![
                obs(0, Kind::Server, 1, None, T0 + 5),
                obs(0, Kind::Server, 2, Some(1), T0 + 5),
                obs(0, Kind::Server, 3, None, T0 + 25),
            ],
        );
        assert!(agg.build_bundle().expect("exportable").edges().is_empty());
    }

    #[test]
    fn only_the_three_smallest_error_traces_are_kept_whatever_the_order() {
        let spans = |ids: [u8; 5]| -> Vec<Observation> {
            ids.iter()
                .enumerate()
                .map(|(i, trace)| {
                    let mut s = obs(0, Kind::Server, i as u8 + 1, None, T0 + 5);
                    s.trace_id = [*trace; 16];
                    s.is_error = true;
                    s
                })
                .chain([obs(0, Kind::Server, 99, None, T0 + 25)])
                .collect()
        };
        for ids in [[5, 1, 4, 2, 3], [1, 2, 3, 4, 5], [5, 4, 3, 2, 1]] {
            let mut agg = Aggregator::new(Limits::default());
            agg.ingest(NOW, spans(ids));
            let bundle = agg.build_bundle().expect("exportable");
            let kept: Vec<&str> = bundle.exemplars()[0]
                .error_traces
                .iter()
                .map(|t| t.as_str())
                .collect();
            let want: Vec<String> = (1..=3_u8).map(|b| hex(&[b; 16])).collect();
            assert_eq!(kept, want.iter().map(String::as_str).collect::<Vec<_>>());
        }
    }

    #[test]
    fn a_duplicate_span_is_counted_once() {
        let mut agg = Aggregator::new(Limits::default());
        let span = obs(0, Kind::Server, 1, None, T0 + 5);
        agg.ingest(NOW, vec![span.clone(), span]);
        assert_eq!(agg.stats().spans_counted, 1);
        assert_eq!(agg.stats().spans_duplicate, 1);
    }

    #[test]
    fn spans_from_the_future_or_the_distant_past_are_dropped() {
        let mut agg = Aggregator::new(Limits::default());
        agg.ingest(
            NOW,
            vec![
                obs(0, Kind::Server, 1, None, NOW + 61),
                obs(0, Kind::Server, 2, None, NOW + 60),
                obs(0, Kind::Server, 3, None, 5),
            ],
        );
        assert_eq!(agg.stats().spans_out_of_range, 2);
        assert_eq!(agg.stats().spans_counted, 1);
    }

    #[test]
    fn one_wrong_clock_cannot_erase_history() {
        let mut agg = Aggregator::new(Limits::default());
        agg.ingest(NOW, vec![obs(0, Kind::Server, 1, None, T0 + 5)]);
        // A sender whose clock is a day ahead.
        agg.ingest(NOW, vec![obs(0, Kind::Server, 2, None, T0 + 86_400)]);
        assert_eq!(agg.snapshot().sizes.series_entries, 1);
        assert_eq!(agg.stats().spans_out_of_range, 1);
    }

    #[test]
    fn old_buckets_are_evicted_with_their_edges_and_exemplars() {
        let limits = Limits {
            retained_buckets: 3,
            ..Limits::default()
        };
        let mut agg = Aggregator::new(limits);
        let mut error = obs(1, Kind::Server, 2, Some(1), T0 + 5);
        error.is_error = true;
        // "now" is close to the spans: with 3 retained buckets, a span from
        // far in the past would (rightly) be refused as out of range.
        let now = T0 + 20;
        agg.ingest(now, vec![obs(0, Kind::Other, 1, None, T0 + 5), error]);
        assert_eq!(agg.snapshot().sizes.edge_entries, 1);
        // Newest bucket is now T0+30: keeps T0+10..=T0+30, so T0 is evicted.
        agg.ingest(now, vec![obs(0, Kind::Server, 3, None, T0 + 35)]);
        let sizes = agg.snapshot().sizes;
        assert_eq!(sizes.series_entries, 1);
        assert_eq!(sizes.edge_entries, 0);
        assert!(agg.exemplars.is_empty());
    }

    #[test]
    fn the_service_cap_drops_new_services_and_counts_them() {
        let limits = Limits {
            max_services: 2,
            ..Limits::default()
        };
        let mut agg = Aggregator::new(limits);
        agg.ingest(
            NOW,
            vec![
                obs(0, Kind::Server, 1, None, T0 + 5),
                obs(1, Kind::Server, 2, None, T0 + 5),
                obs(2, Kind::Server, 3, None, T0 + 5),
                obs(0, Kind::Server, 4, None, T0 + 5),
            ],
        );
        assert_eq!(agg.stats().spans_service_cap, 1);
        assert_eq!(agg.stats().spans_counted, 3);
    }

    #[test]
    fn the_orphan_cap_expires_the_oldest_waiting_child() {
        let limits = Limits {
            max_orphans: 2,
            ..Limits::default()
        };
        let mut agg = Aggregator::new(limits);
        let batch = (1..=3)
            .map(|i| obs(1, Kind::Server, i, Some(100 + i), T0 + 5))
            .collect();
        agg.ingest(NOW, batch);
        assert_eq!(agg.stats().orphans_expired, 1);
        assert_eq!(agg.snapshot().sizes.orphans, 2);
        // The parent of the expired child (101) arrives: no edge appears.
        agg.ingest(NOW, vec![obs(0, Kind::Other, 101, None, T0 + 5)]);
        assert_eq!(agg.stats().edges_recorded, 0);
        // The parent of a surviving child (102) does make one.
        agg.ingest(NOW, vec![obs(0, Kind::Other, 102, None, T0 + 5)]);
        assert_eq!(agg.stats().edges_recorded, 1);
    }

    #[test]
    fn the_span_index_cap_forgets_the_oldest_span() {
        let limits = Limits {
            max_span_index: 2,
            ..Limits::default()
        };
        let mut agg = Aggregator::new(limits);
        agg.ingest(
            NOW,
            vec![
                obs(0, Kind::Other, 1, None, T0 + 5),
                obs(0, Kind::Other, 2, None, T0 + 5),
                obs(0, Kind::Other, 3, None, T0 + 5),
            ],
        );
        assert_eq!(agg.snapshot().sizes.span_index, 2);
        // Parent 1 was forgotten, so this child waits instead of making an edge.
        agg.ingest(NOW, vec![obs(1, Kind::Server, 4, Some(1), T0 + 5)]);
        assert_eq!(agg.snapshot().sizes.orphans, 1);
    }

    #[test]
    fn nothing_recorded_is_an_error_and_so_is_one_unfinished_bucket() {
        let mut agg = Aggregator::new(Limits::default());
        assert!(matches!(
            agg.build_bundle(),
            Err(ExportError::NothingRecorded)
        ));
        agg.ingest(NOW, vec![obs(0, Kind::Server, 1, None, T0 + 5)]);
        assert!(matches!(
            agg.build_bundle(),
            Err(ExportError::NothingRecorded)
        ));
    }

    #[test]
    fn changes_get_ids_and_times_and_obey_the_revert_rules() {
        let mut agg = Aggregator::new(Limits::default());
        let a = agg.add_change(NOW, draft(None, None, None)).expect("ok");
        assert_eq!(a.id.as_str(), "chg-1");
        assert_eq!(a.at_unix_secs, NOW);
        // Explicit id equal to the next generated one: the generator skips it.
        agg.add_change(NOW, draft(Some("chg-2"), Some(NOW + 5), None))
            .expect("ok");
        let c = agg
            .add_change(NOW, draft(None, Some(NOW + 6), None))
            .expect("ok");
        assert_eq!(c.id.as_str(), "chg-3");
        let unknown = agg.add_change(NOW, draft(None, Some(NOW + 9), Some("nope")));
        assert_eq!(
            unknown,
            Err(ChangeError::Invalid(ValidationError::UnknownRevertTarget))
        );
        let not_earlier = agg.add_change(NOW, draft(None, Some(NOW), Some("chg-1")));
        assert_eq!(
            not_earlier,
            Err(ChangeError::Invalid(ValidationError::RevertNotEarlier))
        );
        let itself = agg.add_change(NOW, draft(Some("x"), Some(NOW + 9), Some("x")));
        assert_eq!(
            itself,
            Err(ChangeError::Invalid(ValidationError::RevertsItself))
        );
        agg.add_change(NOW, draft(Some("undo"), Some(NOW + 10), Some("chg-1")))
            .expect("ok");
        let twice = agg.add_change(NOW, draft(Some("undo2"), Some(NOW + 11), Some("chg-1")));
        assert_eq!(
            twice,
            Err(ChangeError::Invalid(ValidationError::RevertedTwice))
        );
        let same_id = agg.add_change(NOW, draft(Some("undo"), Some(NOW + 12), None));
        assert_eq!(
            same_id,
            Err(ChangeError::Invalid(ValidationError::DuplicateChangeId))
        );
    }

    #[test]
    fn a_bad_change_is_refused_at_once_and_the_cap_gives_full() {
        let limits = Limits {
            max_changes: 1,
            ..Limits::default()
        };
        let mut agg = Aggregator::new(limits);
        let mut no_services = draft(None, None, None);
        no_services.services.clear();
        assert_eq!(
            agg.add_change(NOW, no_services),
            Err(ChangeError::Invalid(ValidationError::EmptyChangeServices))
        );
        agg.add_change(NOW, draft(None, None, None)).expect("ok");
        assert_eq!(
            agg.add_change(NOW, draft(None, None, None)),
            Err(ChangeError::Full { max: 1 })
        );
    }

    #[test]
    fn a_change_draft_reads_from_json_and_rejects_unknown_fields() {
        let ok: Result<ChangeDraft, _> = serde_json::from_str(
            r#"{"services":["payment"],"kind":"feature_flag","description":"x"}"#,
        );
        assert!(ok.is_ok());
        let typo: Result<ChangeDraft, _> = serde_json::from_str(
            r#"{"services":["payment"],"kind":"deploy","description":"x","revert":"a"}"#,
        );
        assert!(typo.is_err());
    }

    // ----- properties -----

    /// One generated span before it gets ids: the model the properties check against.
    #[derive(Debug, Clone)]
    struct Model {
        obs: Vec<Observation>,
        /// For span i: index of its parent span in `obs`, if any.
        parents: Vec<Option<usize>>,
    }

    fn model_strategy() -> impl Strategy<Value = Model> {
        let one = (
            0_usize..3,
            0_u8..4,
            0_u8..10,
            proptest::option::of(any::<Index>()),
            0_i64..60,
            0_u64..5_000_000,
            any::<bool>(),
        );
        vec(one, 1..120).prop_map(|rows| {
            let mut obs: Vec<Observation> = Vec::new();
            let mut parents = Vec::new();
            for (i, (service, kind, trace, parent, offset, latency_us, is_error)) in
                rows.into_iter().enumerate()
            {
                // A parent is always an EARLIER span of the list, so there are no
                // cycles; the child joins the parent's trace.
                let parent_index = if i == 0 {
                    None
                } else {
                    parent.map(|p| p.index(i))
                };
                let trace_byte = match parent_index {
                    Some(p) => obs[p].trace_id[0],
                    None => trace,
                };
                let kind = match kind {
                    0 | 1 => Kind::Server,
                    2 => Kind::Consumer,
                    _ => Kind::Other,
                };
                obs.push(Observation {
                    service: svc(service),
                    kind,
                    trace_id: [trace_byte; 16],
                    span_id: (i as u64 + 1).to_be_bytes(),
                    parent_span_id: parent_index.map(|p| obs[p].span_id),
                    end_secs: T0 + offset,
                    latency_us,
                    is_error,
                });
                parents.push(parent_index);
            }
            Model { obs, parents }
        })
    }

    /// Deterministic shuffle (Fisher-Yates with a tiny generator), so a failing
    /// case can be shrunk and replayed.
    fn shuffled<T>(mut items: Vec<T>, mut seed: u64) -> Vec<T> {
        for i in (1..items.len()).rev() {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let j = usize::try_from(seed >> 33).unwrap_or(0) % (i + 1);
            items.swap(i, j);
        }
        items
    }

    fn run_in_chunks(spans: Vec<Observation>, chunk: usize, limits: Limits) -> Aggregator {
        let mut agg = Aggregator::new(limits);
        let mut rest = spans;
        while !rest.is_empty() {
            let take = chunk.min(rest.len());
            let batch: Vec<Observation> = rest.drain(..take).collect();
            agg.ingest(NOW, batch);
        }
        agg
    }

    fn exported(agg: &Aggregator) -> Option<Bundle> {
        agg.build_bundle().ok()
    }

    proptest! {
        // A1: any order and any batch split gives an equal bundle.
        #[test]
        fn a1_order_and_batching_do_not_matter(
            model in model_strategy(),
            seed in any::<u64>(),
            chunk in 1_usize..20,
        ) {
            let in_order = run_in_chunks(model.obs.clone(), 1_000, Limits::default());
            let mixed = run_in_chunks(shuffled(model.obs, seed), chunk, Limits::default());
            prop_assert_eq!(exported(&in_order), exported(&mixed));
            prop_assert_eq!(in_order.stats().spans_counted, mixed.stats().spans_counted);
        }

        // A2: every offered span is in exactly one counter.
        #[test]
        fn a2_no_span_vanishes_without_a_counter(
            model in model_strategy(),
            shift in -100_000_i64..100_000,
            max_services in 1_usize..5,
        ) {
            // Shifting the times pushes some spans out of range.
            let spans: Vec<Observation> = model
                .obs
                .into_iter()
                .enumerate()
                .map(|(i, mut s)| {
                    if i % 3 == 0 {
                        s.end_secs += shift;
                    }
                    s
                })
                .collect();
            let offered = spans.len() as u64;
            let limits = Limits { max_services, ..Limits::default() };
            let agg = run_in_chunks(spans, 7, limits);
            let s = agg.stats();
            let accounted = s.spans_counted
                + s.spans_lookup_only
                + s.spans_out_of_range
                + s.spans_service_cap
                + s.spans_name_too_long
                + s.spans_duplicate;
            prop_assert_eq!(accounted, offered);
        }

        // A3: hostile input still exports, or says there is nothing.
        #[test]
        fn a3_hostile_input_always_exports_or_says_nothing(
            rows in vec((any::<i64>(), 0_usize..200, any::<u8>(), any::<u8>(), any::<bool>()), 0..60),
            now in any::<i64>(),
        ) {
            let spans: Vec<Observation> = rows
                .into_iter()
                .map(|(end, name_len, span, parent, is_error)| Observation {
                    service: ServiceId::new("s".repeat(name_len)),
                    kind: Kind::Server,
                    trace_id: [1; 16],
                    span_id: [span; 8],
                    parent_span_id: Some([parent; 8]),
                    end_secs: end,
                    latency_us: u64::MAX,
                    is_error,
                })
                .collect();
            let agg = run_in_chunks(spans, 9, Limits::default());
            match agg.build_bundle() {
                Ok(bundle) => {
                    // Re-reading our own file must work (full validation).
                    let bytes = bundle.encode().map_err(|e| TestCaseError::fail(e.to_string()))?;
                    prop_assert!(Bundle::decode(&bytes).is_ok());
                }
                Err(e) => prop_assert!(matches!(e, ExportError::NothingRecorded)),
            }
            // `now` is unused above on purpose for ingest; this checks extreme `now` too.
            let mut extreme = Aggregator::new(Limits::default());
            extreme.ingest(now, vec![obs(0, Kind::Server, 1, None, now)]);
            let _ = extreme.build_bundle();
        }

        // A4: after anything, every structure is at or under its cap.
        #[test]
        fn a4_every_structure_stays_under_its_cap(
            model in model_strategy(),
            seed in any::<u64>(),
        ) {
            let limits = Limits {
                queue_capacity: 1,
                max_services: 3,
                max_edges: 2,
                retained_buckets: 4,
                max_span_index: 10,
                max_orphans: 5,
                max_changes: 3,
                ..Limits::default()
            };
            let agg = run_in_chunks(shuffled(model.obs, seed), 6, limits.clone());
            let sizes = agg.snapshot().sizes;
            prop_assert!(sizes.services <= limits.max_services);
            prop_assert!(sizes.edge_keys <= limits.max_edges);
            prop_assert!(sizes.span_index <= limits.max_span_index);
            prop_assert!(sizes.orphans <= limits.max_orphans);
            prop_assert!(sizes.series_entries <= limits.retained_buckets * limits.max_services);
            prop_assert!(sizes.edge_entries <= limits.retained_buckets * limits.max_edges);
            let by_parent: usize = agg.orphans_by_parent.values().map(Vec::len).sum();
            prop_assert_eq!(by_parent, sizes.orphans);
            prop_assert_eq!(agg.index.len(), agg.index_order.len());
        }

        // A5: counts and errors per (service, bucket) equal the generator's tally.
        #[test]
        fn a5_counts_are_exact(model in model_strategy(), seed in any::<u64>()) {
            let mut expected: BTreeMap<(i64, ServiceId), (u64, u64)> = BTreeMap::new();
            for s in model.obs.iter().filter(|s| s.kind.counts()) {
                let bucket = BucketTs::from_unix_secs(s.end_secs).secs();
                let slot = expected.entry((bucket, s.service.clone())).or_insert((0, 0));
                slot.0 += 1;
                slot.1 += u64::from(s.is_error);
            }
            let agg = run_in_chunks(shuffled(model.obs, seed), 11, Limits::default());
            if let Ok(bundle) = agg.build_bundle() {
                let end = bundle.window().end.secs();
                let wanted: BTreeMap<_, _> =
                    expected.into_iter().filter(|((b, _), _)| *b < end).collect();
                let got: BTreeMap<(i64, ServiceId), (u64, u64)> = bundle
                    .series()
                    .iter()
                    .map(|e| ((e.bucket.secs(), e.service.clone()), (e.stats.count(), e.stats.errors())))
                    .collect();
                prop_assert_eq!(got, wanted);
            }
        }

        // A6: the exemplars are the 3 smallest error trace ids, whatever the order.
        #[test]
        fn a6_exemplars_are_the_smallest_error_traces(model in model_strategy(), seed in any::<u64>()) {
            let mut expected: BTreeMap<(i64, ServiceId), BTreeSet<String>> = BTreeMap::new();
            for s in model.obs.iter().filter(|s| s.kind.counts() && s.is_error) {
                let bucket = BucketTs::from_unix_secs(s.end_secs).secs();
                expected
                    .entry((bucket, s.service.clone()))
                    .or_default()
                    .insert(hex(&s.trace_id));
            }
            let agg = run_in_chunks(shuffled(model.obs, seed), 5, Limits::default());
            if let Ok(bundle) = agg.build_bundle() {
                let end = bundle.window().end.secs();
                let wanted: BTreeMap<(i64, ServiceId), Vec<String>> = expected
                    .into_iter()
                    .filter(|((b, _), _)| *b < end)
                    .map(|(k, v)| (k, v.into_iter().take(MAX_EXEMPLARS_PER_ENTRY).collect()))
                    .collect();
                let got: BTreeMap<(i64, ServiceId), Vec<String>> = bundle
                    .exemplars()
                    .iter()
                    .map(|e| {
                        (
                            (e.bucket.secs(), e.service.clone()),
                            e.error_traces.iter().map(|t| t.as_str().to_owned()).collect(),
                        )
                    })
                    .collect();
                prop_assert_eq!(got, wanted);
            }
        }

        // A7: an edge exists exactly when a counted child's parent is in another service.
        #[test]
        fn a7_edges_follow_the_parent_rule(model in model_strategy(), seed in any::<u64>()) {
            let mut expected: BTreeMap<(i64, EdgeKey), (u64, u64)> = BTreeMap::new();
            for (i, s) in model.obs.iter().enumerate() {
                let Some(p) = model.parents[i] else { continue };
                let parent = &model.obs[p];
                if !s.kind.counts() || parent.service == s.service {
                    continue;
                }
                let bucket = BucketTs::from_unix_secs(s.end_secs).secs();
                let edge = EdgeKey { caller: parent.service.clone(), callee: s.service.clone() };
                let slot = expected.entry((bucket, edge)).or_insert((0, 0));
                slot.0 += 1;
                slot.1 += u64::from(s.is_error);
            }
            let agg = run_in_chunks(shuffled(model.obs, seed), 4, Limits::default());
            if let Ok(bundle) = agg.build_bundle() {
                let end = bundle.window().end.secs();
                let wanted: BTreeMap<_, _> =
                    expected.into_iter().filter(|((b, _), _)| *b < end).collect();
                let got: BTreeMap<(i64, EdgeKey), (u64, u64)> = bundle
                    .edges()
                    .iter()
                    .map(|e| ((e.bucket.secs(), e.edge.clone()), (e.stats.count(), e.stats.errors())))
                    .collect();
                prop_assert_eq!(got, wanted);
            }
        }
    }
}
