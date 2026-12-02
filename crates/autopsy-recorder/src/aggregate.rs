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
    EdgeEntry, ExemplarEntry, SeriesEntry, Window, MAX_CHANGES, MAX_DESCRIPTION_BYTES,
    MAX_EXEMPLARS_PER_ENTRY, MAX_NAME_BYTES,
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
    /// For a CONSUMER span: the producer span it is linked to (used even when the span also
    /// has a local parent, see `count`), as
    /// (trace id, span id). OpenTelemetry's messaging convention starts a NEW trace for each
    /// consumed message and LINKS it to the producer instead of making it a child (measured
    /// on the real demo: `accounting`'s "receive orders" span has `links=1` and no parent),
    /// so without this the edge checkout -> accounting would never exist.
    pub link: Option<([u8; 16], [u8; 8])>,
    /// For a CLIENT span: the service it calls, from `server.address` (spec 13).
    pub peer: Option<String>,
    /// Unix seconds of the span's END (decides the bucket).
    pub end_secs: i64,
    pub latency_us: u64,
    pub is_error: bool,
    /// The resource attribute `service.version`, if the sender set one (spec 08, DEP-1).
    /// A new version on a service's spans becomes a `deploy` change at export.
    pub version: Option<String>,
}

/// Longest `service.version` that is remembered (spec 08, DEP-1).
pub const MAX_VERSION_BYTES: usize = 32;

/// The longest text `"<service>: <old> -> <new>"` can take is 128 + 2 + 32 + 4 + 32 = 198
/// bytes. This line makes the build fail if someone raises a limit so that a derived
/// deploy's description could pass the bundle's 200 bytes: that would make exports fail.
const _: () = assert!(MAX_NAME_BYTES + 2 * MAX_VERSION_BYTES + 6 <= MAX_DESCRIPTION_BYTES);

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
    /// CLIENT spans counted as a caller-side call (spec 13).
    pub client_calls_recorded: u64,
    /// CLIENT spans not counted because the caller-side key cap was reached.
    pub client_calls_cap: u64,
    /// The edge's bucket was already evicted when the parent arrived.
    pub edges_late: u64,
    pub orphans_expired: u64,
    pub changes_recorded: u64,
    /// Not a drop: the span was kept, but its `service.version` was over 32 bytes and
    /// is ignored.
    pub versions_too_long: u64,
    /// Not a drop: the span was kept, but its service already has
    /// `max_versions_per_service` versions, so this new one is ignored.
    pub versions_cap: u64,
    /// Deploys derived from versions that do not fit under the bundle's 1000 changes
    /// RIGHT NOW, so an export made now leaves them out (the latest ones). A current
    /// value, not a running total: a snapshot and the final export would otherwise
    /// count the same deploy twice.
    pub deploys_dropped: u64,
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
    /// (service, version) pairs remembered, over all services.
    pub versions: usize,
    /// Caller-side call entries (spec 13), at most `retained_buckets * max_edges`.
    pub client_call_entries: usize,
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

/// How many buckets in a row must be "live" for the recording to count as started.
const LIVE_RUN: usize = 3;
/// The presence rule only applies to a system with at least this many services (with
/// fewer, "half of them" is not a meaningful sign that the system has started).
const PRESENCE_MIN_SERVICES: usize = 4;
/// Skipping a sparse start must never throw away more than this share of all spans.
const MAX_LEFT_OUT_PERCENT: u64 = 10;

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
    /// Calls counted from the CALLER's CLIENT spans (spec 13), keyed like `edges`. They
    /// keep arriving when the callee's own telemetry stops. Keys capped by `max_edges`
    /// (see `client_keys`), buckets evicted with the rest.
    client_calls: BTreeMap<(BucketTs, EdgeKey), RedStats>,
    client_keys: BTreeSet<EdgeKey>,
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
    /// service -> version -> EARLIEST end time (Unix secs) of a span with that version.
    /// A minimum does not depend on arrival order, so the deploys derived from it at
    /// export do not either (property P5). Cap: `max_versions_per_service` per
    /// service, and services are capped too, so at most 16 x 64 = 1024 entries.
    /// Never evicted: a deploy before the retained window can still be the cause.
    versions: BTreeMap<ServiceId, BTreeMap<String, i64>>,
    /// Bucket of the newest accepted span. Retention is measured from here.
    newest: Option<BucketTs>,
    stats: Stats,
}

/// A deploy seen in the versions map, before it gets an id: `service` went from
/// `from` to `to`, first seen at `at`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DerivedDeploy<'a> {
    at: i64,
    service: &'a ServiceId,
    from: &'a str,
    to: &'a str,
}

impl Aggregator {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            series: BTreeMap::new(),
            edges: BTreeMap::new(),
            client_calls: BTreeMap::new(),
            client_keys: BTreeSet::new(),
            exemplars: BTreeMap::new(),
            services: BTreeSet::new(),
            edge_keys: BTreeSet::new(),
            index: HashMap::new(),
            index_order: VecDeque::new(),
            orphans: BTreeMap::new(),
            orphans_by_parent: HashMap::new(),
            next_orphan: 0,
            changes: Vec::new(),
            versions: BTreeMap::new(),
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
                versions: self.versions.values().map(BTreeMap::len).sum(),
                client_call_entries: self.client_calls.len(),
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
        self.stats.versions_too_long += counts.versions_too_long;
    }

    /// Take in one batch. `now_secs` is the arrival time chosen by the caller.
    pub fn ingest(&mut self, now_secs: i64, spans: Vec<Observation>) {
        for span in spans {
            self.ingest_one(now_secs, span);
        }
        // Once per batch, not per span: it walks the (at most 64) services.
        self.refresh_deploys_dropped();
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
        // 3b. The version, from ANY accepted span, whatever its kind: a CLIENT span
        // proves just as well that this version is running.
        if let Some(version) = span.version.as_deref() {
            self.note_version(&span.service, version, span.end_secs);
        }
        // 4. Remember the span, then connect children that were waiting for it.
        self.remember(key, span.service.clone());
        self.resolve_waiting(key, &span.service);
        // 5. Count it, but only the receiving side of a call. A CLIENT span that names
        // its callee is also kept as the caller's view of the call (spec 13).
        if span.kind.counts() {
            self.count(&span, bucket, key);
        } else {
            self.stats.spans_lookup_only += 1;
            if let Some(peer) = span.peer.as_deref() {
                self.record_client_call(&span, peer, bucket);
            }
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
        // The caller is the parent in the same trace; for a message consumer, the producer
        // it is linked to wins. Measured on the real demo (2026-12-02, raw spans dumped with
        // `examples/span_dump.rs`): `accounting`'s "receive orders" and fraud-detection's
        // "process orders" HAVE a parent, but it is a local span of their own new trace
        // (the receive loop), and the producer is only reachable through the link. Using
        // the parent first gave no checkout -> consumer edge at all.
        let parent_key: SpanKey = match (span.kind, span.link, span.parent_span_id) {
            (Kind::Consumer, Some(linked), _) => linked,
            (_, _, Some(parent_id)) => (key.0, parent_id),
            _ => return,
        };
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

    /// The caller's view of one call (spec 13). Self-calls are not calls between services.
    fn record_client_call(&mut self, span: &Observation, peer: &str, bucket: BucketTs) {
        if peer == span.service.as_str() || self.is_evicted(bucket) {
            return;
        }
        let edge = EdgeKey {
            caller: span.service.clone(),
            callee: ServiceId::new(peer),
        };
        if !self.client_keys.contains(&edge) {
            if self.client_keys.len() >= self.limits.max_edges {
                self.stats.client_calls_cap += 1;
                return;
            }
            self.client_keys.insert(edge.clone());
        }
        self.client_calls
            .entry((bucket, edge))
            .or_default()
            .record(span.latency_us, span.is_error);
        self.stats.client_calls_recorded += 1;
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
        drop_old(&mut self.client_calls, |k| k.0.secs() < cutoff);
        drop_old(&mut self.exemplars, |k| k.0.secs() < cutoff);
    }

    // ----- versions and the deploys derived from them (spec 08, DEP) -----

    /// Remember that `service` ran `version` at `end_secs` (keep the earliest time).
    fn note_version(&mut self, service: &ServiceId, version: &str, end_secs: i64) {
        // The converter already checks this; checking again keeps the description
        // bound (see `MAX_VERSION_BYTES`) true for any `Observation`, as in step 0.
        if version.is_empty() {
            return;
        }
        if version.len() > MAX_VERSION_BYTES {
            self.stats.versions_too_long += 1;
            return;
        }
        let known = self.versions.entry(service.clone()).or_default();
        if let Some(earliest) = known.get_mut(version) {
            // The minimum: a late span of an old version cannot move it forward, so
            // the result does not depend on which span arrived first.
            *earliest = (*earliest).min(end_secs);
            return;
        }
        if known.len() >= self.limits.max_versions_per_service {
            self.stats.versions_cap += 1;
            return;
        }
        known.insert(version.to_owned(), end_secs);
    }

    /// Every deploy the versions map shows, sorted by (time, service, new version).
    ///
    /// Per service, the versions are put in order of (earliest time, version text). The
    /// first one is the version the service was already running when the recording
    /// began, so it is NOT a change (property P7). Each later one is a deploy from the
    /// version before it. The text breaks ties of the same second, so the order is fixed.
    fn derived_deploys(&self) -> Vec<DerivedDeploy<'_>> {
        let mut deploys = Vec::new();
        // BTreeMap: services come out sorted, never in hash order.
        for (service, versions) in &self.versions {
            let mut ordered: Vec<(i64, &str)> = Vec::new();
            for (version, earliest) in versions {
                ordered.push((*earliest, version.as_str()));
            }
            ordered.sort();
            for pair in ordered.windows(2) {
                let (_, from) = pair[0];
                let (at, to) = pair[1];
                deploys.push(DerivedDeploy {
                    at,
                    service,
                    from,
                    to,
                });
            }
        }
        deploys.sort_by(|a, b| (a.at, a.service, a.to).cmp(&(b.at, b.service, b.to)));
        deploys
    }

    /// How many derived deploys the bundle has room for: recorded changes always win.
    fn deploy_room(&self) -> usize {
        MAX_CHANGES.saturating_sub(self.changes.len())
    }

    /// Keep `Stats::deploys_dropped` current. Called after every change to the versions
    /// map or the change list. Needs only counts, not the sorted list: a service with
    /// n versions gives n - 1 deploys.
    fn refresh_deploys_dropped(&mut self) {
        let mut derived: usize = 0;
        for versions in self.versions.values() {
            derived += versions.len().saturating_sub(1);
        }
        let dropped = derived.saturating_sub(self.deploy_room());
        self.stats.deploys_dropped = u64::try_from(dropped).unwrap_or(u64::MAX);
    }

    /// The derived deploys as change events: `dep-1`, `dep-2`, ... in (time, service,
    /// version) order, only as many as fit (spec 08, DEP-3 and DEP-5). The ones left out
    /// are the LATEST, because the list is cut at the end.
    ///
    /// Every event here passes `ChangeEvent::validate`: the service name is at most 128
    /// bytes (checked at ingest), both versions at most 32 (checked in `note_version`),
    /// so the description fits (the `const` assertion), and the `dep-` ids cannot clash
    /// with a recorded change because `add_change` refuses them.
    fn deploy_changes(&self) -> Vec<ChangeEvent> {
        let mut changes = Vec::new();
        for (index, deploy) in self
            .derived_deploys()
            .into_iter()
            .take(self.deploy_room())
            .enumerate()
        {
            changes.push(ChangeEvent {
                id: ChangeId::new(format!("{RESERVED_ID_PREFIX}{}", index + 1)),
                at_unix_secs: deploy.at,
                services: vec![deploy.service.clone()],
                kind: ChangeKind::Deploy,
                description: format!(
                    "{}: {} -> {}",
                    deploy.service.as_str(),
                    deploy.from,
                    deploy.to
                ),
                reverts: None,
                source: Some(ChangeSource::TraceVersion),
            });
        }
        changes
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
        // One more recorded change is one less place for a derived deploy.
        self.refresh_deploys_dropped();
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

    // ----- where the recording becomes live -----

    /// The first bucket of the recording, ignoring a sparse stretch before the system went
    /// live. Measured on the real demo (2026-11-30): ONE service (`quote`) delivers its spans
    /// about ten minutes late (median lag 566 s, the others 12 to 19 s), so when a recorder
    /// starts, its first ten minutes of buckets hold only that trickle, from 1 service out of
    /// 17, and the export window used to begin there.
    ///
    /// A bucket is LIVE when both of these hold:
    ///  - volume: it holds at least half of the median bucket total (over all services); and
    ///  - presence: when the system has at least `PRESENCE_MIN_SERVICES` services, at least
    ///    half of the most services seen in any one bucket are present in it. Volume alone
    ///    cannot see the stale stretch of a SHORT recording (the stale buckets are most of
    ///    it, so the median is the stale level). The number of services is bounded, so a
    ///    traffic flood cannot fool it.
    ///
    /// The recording starts at the first bucket that begins `LIVE_RUN` live buckets in a row.
    ///
    /// Safe by construction, three ways. Even traffic from the first span gives the oldest
    /// bucket, so ordinary recordings are unchanged. If no live run exists, or skipping would
    /// leave out more than `MAX_LEFT_OUT_PERCENT` of all spans (a "sparse" start is low
    /// volume by definition; a big one is real data, such as a flapping system), everything
    /// is kept. And it depends only on the stored buckets, never on arrival order or the
    /// clock, so property A1 (same spans, any order, same bundle) still holds. Skipped spans
    /// are reported by `spans_before_live()`.
    fn live_start(&self, end: BucketTs) -> Option<BucketTs> {
        let first = self.series.keys().next().map(|(bucket, _)| *bucket)?;
        // Per bucket: total spans, and which services were present.
        let mut totals: BTreeMap<BucketTs, (u64, usize)> = BTreeMap::new();
        for ((bucket, _), stats) in &self.series {
            if *bucket < end {
                let entry = totals.entry(*bucket).or_default();
                entry.0 += stats.count();
                entry.1 += 1;
            }
        }
        // Buckets with no spans at all count as (0, 0): a gap is what we look past.
        let mut ordered: Vec<(BucketTs, u64, usize)> = Vec::new();
        let mut at = first;
        while at < end {
            let (spans, present) = totals.get(&at).copied().unwrap_or((0, 0));
            ordered.push((at, spans, present));
            at = BucketTs::from_unix_secs(at.secs().saturating_add(BUCKET_SECS));
        }
        if ordered.len() < 2 * LIVE_RUN {
            return Some(first);
        }
        let mut sorted: Vec<u64> = ordered.iter().map(|(_, n, _)| *n).collect();
        sorted.sort_unstable();
        let median = sorted.get((sorted.len() - 1) / 2).copied().unwrap_or(0);
        if median == 0 {
            return Some(first);
        }
        let max_present = ordered.iter().map(|(_, _, p)| *p).max().unwrap_or(0);
        let presence_matters = max_present >= PRESENCE_MIN_SERVICES;
        let is_live = |spans: u64, present: usize| {
            u128::from(spans) * 2 >= u128::from(median)
                && (!presence_matters || present * 2 >= max_present)
        };
        let found = (0..ordered.len()).find(|&index| {
            ordered
                .get(index..index + LIVE_RUN)
                .is_some_and(|run| run.iter().all(|(_, n, p)| is_live(*n, *p)))
        });
        // No live run at all (bursty traffic such as 5, 0, 5, 0, ... spans per bucket):
        // keep everything, as the doc comment says. A `?` here used to return `None`,
        // which `build_bundle` turned into "nothing recorded" although spans were there
        // (found 2026-12-02 by property P6).
        let Some(start_index) = found else {
            return Some(first);
        };
        if start_index == 0 {
            return Some(first);
        }
        let left_out: u64 = ordered[..start_index].iter().map(|(_, n, _)| *n).sum();
        let all: u64 = ordered.iter().map(|(_, n, _)| *n).sum();
        if u128::from(left_out) * 100 > u128::from(all) * u128::from(MAX_LEFT_OUT_PERCENT) {
            return Some(first);
        }
        ordered.get(start_index).map(|(bucket, _, _)| *bucket)
    }

    /// Count the spans that `build_bundle` leaves out because they came before the
    /// recording went live. Separate from `build_bundle` (which takes `&self`) so that
    /// taking a snapshot still changes nothing; it is called when a bundle is exported.
    pub fn spans_before_live(&self) -> u64 {
        let Some(end) = self.newest else { return 0 };
        let Some(start) = self.live_start(end) else {
            return 0;
        };
        self.series
            .iter()
            .filter(|((bucket, _), _)| *bucket < start)
            .map(|(_, stats)| stats.count())
            .sum()
    }

    // ----- export -----

    /// Build the bundle: whole COMPLETE buckets, from the oldest retained one
    /// up to (not including) the bucket of the newest span, which is still
    /// filling. Changes are all exported, even older than the window: a deploy
    /// just before the window can be the cause of what happens inside it. The
    /// deploys derived from `service.version` are added in the room left under
    /// the 1000-change limit, so they can never make the export fail.
    pub fn build_bundle(&self) -> Result<Bundle, ExportError> {
        let end = self.newest.ok_or(ExportError::NothingRecorded)?;
        let start = self.live_start(end).ok_or(ExportError::NothingRecorded)?;
        if end <= start {
            return Err(ExportError::NothingRecorded);
        }
        let series = self
            .series
            .iter()
            .filter(|((bucket, _), _)| *bucket >= start && *bucket < end)
            .map(|((bucket, service), stats)| SeriesEntry {
                service: service.clone(),
                bucket: *bucket,
                stats: stats.clone(),
            })
            .collect();
        let edges = self
            .edges
            .iter()
            .filter(|((bucket, _), _)| *bucket >= start && *bucket < end)
            .map(|((bucket, edge), stats)| EdgeEntry {
                edge: edge.clone(),
                bucket: *bucket,
                stats: stats.clone(),
            })
            .collect();
        let mut exemplars = Vec::new();
        for ((bucket, service), traces) in &self.exemplars {
            if *bucket < start || *bucket >= end {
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
        // Recorded changes, then the deploys derived from versions in the room left.
        // Built here, at export, and not when a new version's first span arrives: by
        // now every earliest time has seen all the spans (see `versions`).
        let mut changes = self.changes.clone();
        changes.extend(self.deploy_changes());
        // `Bundle::new` sorts all changes by (time, id).
        // Caller-side calls, only to services that sent spans of their own: a client span
        // to a database host or an IP address is not a call to a traced service.
        let client_calls = self
            .client_calls
            .iter()
            .filter(|((bucket, _), _)| *bucket >= start && *bucket < end)
            .filter(|((_, edge), _)| self.services.contains(&edge.callee))
            .map(|((bucket, edge), stats)| EdgeEntry {
                edge: edge.clone(),
                bucket: *bucket,
                stats: stats.clone(),
            })
            .collect();
        let bundle = Bundle::new(Window { start, end }, series, edges, changes, exemplars)?
            .with_client_calls(client_calls)?;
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
            link: None,
            end_secs: end,
            latency_us: 1_000,
            is_error: false,
            version: None,
            peer: None,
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

    // ----- the callers' view of calls (spec 13) -----

    #[test]
    fn client_spans_to_traced_services_are_exported_as_caller_side_calls() {
        let mut spans = Vec::new();
        for i in 0..3_u8 {
            // service 0 calls service 1 (which sends its own spans) and a database host.
            let mut to_traced = obs(0, Kind::Other, 10 + i, None, T0 + 5);
            to_traced.peer = Some(svc(1).as_str().to_owned());
            let mut to_db = obs(0, Kind::Other, 20 + i, None, T0 + 5);
            to_db.peer = Some("valkey-cart".to_owned());
            spans.push(to_traced);
            spans.push(to_db);
        }
        spans.push(obs(1, Kind::Server, 30, None, T0 + 5));
        spans.push(obs(0, Kind::Server, 31, None, T0 + 25)); // closes the bucket
        let mut agg = Aggregator::new(Limits::default());
        agg.ingest(NOW, spans);
        let bundle = agg.build_bundle().expect("bundle");
        let calls = bundle.client_calls();
        assert_eq!(
            calls.len(),
            1,
            "only the call to a traced service: {calls:?}"
        );
        assert_eq!(calls[0].edge.caller, svc(0));
        assert_eq!(calls[0].edge.callee, svc(1));
        assert_eq!(calls[0].stats.count(), 3);
        assert_eq!(agg.stats().client_calls_recorded, 6);
    }

    #[test]
    fn a_client_span_to_itself_is_not_a_call() {
        let mut own = obs(0, Kind::Other, 1, None, T0 + 5);
        own.peer = Some(svc(0).as_str().to_owned());
        let mut agg = Aggregator::new(Limits::default());
        agg.ingest(NOW, vec![own, obs(0, Kind::Server, 2, None, T0 + 25)]);
        assert_eq!(agg.stats().client_calls_recorded, 0);
    }

    // ----- message consumers are linked, not parented (found on the real demo, 2026-11-30) -----

    /// A producer span in trace `trace`, a consumer in its OWN trace (`other`) with a link and no parent.
    fn producer_and_consumer(
        consumer_kind: Kind,
        trace: u8,
        other: u8,
    ) -> (Observation, Observation) {
        let mut producer = obs(0, Kind::Other, 1, None, T0 + 5);
        producer.trace_id = [trace; 16];
        let mut consumer = obs(1, consumer_kind, 2, None, T0 + 6);
        consumer.trace_id = [other; 16];
        consumer.link = Some(([trace; 16], [1; 8]));
        (producer, consumer)
    }

    fn edge_count(agg: &Aggregator) -> u64 {
        agg.build_bundle()
            .map_or(0, |b| b.edges().iter().map(|e| e.stats.count()).sum())
    }

    fn tick() -> Observation {
        // a later span so the first bucket is complete and exported
        let mut o = obs(0, Kind::Server, 9, None, T0 + 25);
        o.trace_id = [99; 16];
        o
    }

    #[test]
    fn a_consumer_linked_to_its_producer_makes_an_edge_whatever_the_arrival_order() {
        for producer_first in [true, false] {
            let (producer, consumer) = producer_and_consumer(Kind::Consumer, 5, 6);
            let mut agg = Aggregator::new(Limits::default());
            let batch = if producer_first {
                vec![producer, consumer, tick()]
            } else {
                vec![consumer, producer, tick()]
            };
            agg.ingest(NOW, batch);
            assert_eq!(edge_count(&agg), 1, "producer_first = {producer_first}");
        }
    }

    #[test]
    fn only_a_consumer_uses_its_link_and_it_wins_over_a_local_parent() {
        // A SERVER span with a stray link: not a message consumer, so no edge from the link.
        let (producer, server) = producer_and_consumer(Kind::Server, 5, 6);
        let mut agg = Aggregator::new(Limits::default());
        agg.ingest(NOW, vec![producer, server, tick()]);
        assert_eq!(edge_count(&agg), 0);
        // A consumer that ALSO has a parent (a local receive span, as on the real demo)
        // still uses its link: the producer is its caller.
        let (producer, mut consumer) = producer_and_consumer(Kind::Consumer, 5, 6);
        consumer.parent_span_id = Some([77; 8]); // a local parent that is never an edge
        let mut agg = Aggregator::new(Limits::default());
        agg.ingest(NOW, vec![producer, consumer, tick()]);
        assert_eq!(
            edge_count(&agg),
            1,
            "the link to the producer wins over a local parent"
        );
    }

    #[test]
    fn a_link_to_a_span_in_the_same_service_is_not_an_edge() {
        let mut producer = obs(1, Kind::Other, 1, None, T0 + 5);
        producer.trace_id = [5; 16];
        let mut consumer = obs(1, Kind::Consumer, 2, None, T0 + 6);
        consumer.trace_id = [6; 16];
        consumer.link = Some(([5; 16], [1; 8]));
        let mut agg = Aggregator::new(Limits::default());
        agg.ingest(NOW, vec![producer, consumer, tick()]);
        assert_eq!(edge_count(&agg), 0);
    }

    #[test]
    fn a_link_to_a_span_never_seen_waits_and_expires_like_a_missing_parent() {
        let (_, consumer) = producer_and_consumer(Kind::Consumer, 5, 6);
        let mut agg = Aggregator::new(Limits::default());
        agg.ingest(NOW, vec![consumer, tick()]);
        assert_eq!(edge_count(&agg), 0);
        assert_eq!(agg.snapshot().sizes.orphans, 1);
    }

    // ----- the start of a recording (found on the real demo, 2026-11-30) -----

    /// A busy service sends `per_bucket` spans in every bucket from `first` to `last`
    /// (bucket numbers from T0). Each span has its own ids so none is a duplicate.
    fn busy(
        service: usize,
        first: i64,
        last: i64,
        per_bucket: u32,
        id_base: u32,
    ) -> Vec<Observation> {
        let mut spans = Vec::new();
        for bucket in first..=last {
            for k in 0..per_bucket {
                let id = id_base + u32::try_from(bucket - first).unwrap_or(0) * per_bucket + k;
                let mut o = obs(service, Kind::Server, 0, None, T0 + bucket * 10 + 5);
                o.trace_id = id.to_be_bytes().repeat(4).try_into().expect("16 bytes");
                o.span_id = u64::from(id).to_be_bytes();
                spans.push(o);
            }
        }
        spans
    }

    /// The real shape (a 27-minute recording, 162 buckets): one slow exporter (`quote`)
    /// delivers a trickle that ended long before anything else, then silence, then every
    /// service at full volume. The window used to start at the trickle.
    #[test]
    fn a_trickle_of_stale_spans_does_not_define_the_start_of_the_recording() {
        let mut agg = Aggregator::new(Limits::default());
        let mut spans = busy(9, 0, 22, 10, 1_000_000); // the lazy exporter: buckets 0..22, 10 spans each
        spans.extend(busy(0, 55, 160, 400, 2_000_000)); // live traffic from bucket 55
        spans.extend(busy(1, 55, 160, 300, 3_000_000));
        agg.ingest(T0 + 161 * 10, spans);
        let bundle = agg.build_bundle().expect("bundle");
        let start = bundle.window().start.secs();
        assert!(
            start >= T0 + 55 * 10,
            "the recording must start where the system became live (bucket 55), not at the stale trickle; started at bucket {}",
            (start - T0) / 10
        );
        // The stale spans are not lost silently: they are counted.
        assert_eq!(agg.spans_before_live(), 23 * 10);
        // Nothing live was dropped: every live span is in the bundle.
        let counted: u64 = bundle.series().iter().map(|e| e.stats.count()).sum();
        assert_eq!(counted, (160 - 55) * 700);
    }

    /// A recording that is mostly sparse has no clear start, and keeps everything. The
    /// stretch cannot be "most of the recording": that would throw away the recording.
    #[test]
    fn a_recording_that_is_mostly_sparse_keeps_everything() {
        let mut agg = Aggregator::new(Limits::default());
        let mut spans = busy(9, 0, 60, 10, 1_000_000); // 61 sparse buckets
        spans.extend(busy(0, 61, 80, 400, 2_000_000)); // then only 20 live buckets
        agg.ingest(T0 + 81 * 10, spans);
        let bundle = agg.build_bundle().expect("bundle");
        assert_eq!(bundle.window().start.secs(), T0);
        assert_eq!(agg.spans_before_live(), 0);
    }

    /// `per_bucket` spans from one service in each of `buckets` (a list of bucket numbers).
    fn spans_in(
        service: usize,
        buckets: &[i64],
        per_bucket: u32,
        id_base: u32,
    ) -> Vec<Observation> {
        let mut spans = Vec::new();
        for (n, bucket) in buckets.iter().enumerate() {
            for k in 0..per_bucket {
                let id = id_base + u32::try_from(n).unwrap_or(0) * per_bucket + k;
                let mut o = obs(service, Kind::Server, 0, None, T0 + bucket * 10 + 5);
                o.trace_id = id.to_be_bytes().repeat(4).try_into().expect("16 bytes");
                o.span_id = u64::from(id).to_be_bytes();
                spans.push(o);
            }
        }
        spans
    }

    /// The boundary: a bucket with exactly half of the median total is live, one span
    /// fewer is sparse. 10 buckets at `edge` spans, then 60 at 100.
    fn start_with_edge(edge: u32) -> i64 {
        let mut agg = Aggregator::new(Limits::default());
        let mut spans = spans_in(0, &(0..10).collect::<Vec<_>>(), edge, 1_000_000);
        spans.extend(spans_in(0, &(10..70).collect::<Vec<_>>(), 100, 5_000_000));
        agg.ingest(T0 + 71 * 10, spans);
        (agg.build_bundle().expect("bundle").window().start.secs() - T0) / 10
    }

    #[test]
    fn exactly_half_of_the_median_is_live_and_one_span_less_is_sparse() {
        assert_eq!(
            start_with_edge(50),
            0,
            "50 of a median of 100 is live: nothing is skipped"
        );
        assert_eq!(
            start_with_edge(49),
            10,
            "49 is sparse: the 10 buckets are skipped"
        );
        assert_eq!(start_with_edge(10), 10);
        assert_eq!(start_with_edge(100), 0);
    }

    /// Why there is a cap on what may be left out. Live and sparse buckets alternate for
    /// most of the recording, so there is no run of three live buckets until late. The
    /// recording is flapping, not warming up: skipping the start would throw away 44% of
    /// the spans, and none of it may be thrown away.
    #[test]
    fn an_uneven_start_that_never_settles_is_kept_whole() {
        let mut agg = Aggregator::new(Limits::default());
        let alternating_live: Vec<i64> = (0..60).filter(|b| b % 2 == 0).collect();
        let alternating_sparse: Vec<i64> = (0..60).filter(|b| b % 2 == 1).collect();
        let mut spans = spans_in(0, &alternating_live, 100, 1_000_000);
        spans.extend(spans_in(0, &alternating_sparse, 5, 2_000_000));
        spans.extend(spans_in(0, &(60..100).collect::<Vec<_>>(), 100, 3_000_000));
        agg.ingest(T0 + 101 * 10, spans);
        let bundle = agg.build_bundle().expect("bundle");
        assert_eq!(bundle.window().start.secs(), T0);
        assert_eq!(agg.spans_before_live(), 0);
    }

    /// The case that defeated the volume rule on the real demo (a 17-minute snapshot, 104
    /// buckets): the stale trickle from ONE service is most of the recording, so the
    /// median bucket is itself sparse. Only the number of services present tells the two
    /// apart: 1 of 16 against 16 of 16.
    #[test]
    fn in_a_short_recording_one_service_alone_is_not_the_system_being_live() {
        let mut agg = Aggregator::new(Limits::default());
        let mut spans = busy(9, 0, 89, 10, 1_000_000); // one lazy service for 90 buckets
        for service in 0..16 {
            // sixteen services, from bucket 90 on, 14 buckets
            spans.extend(busy(
                service,
                90,
                103,
                40,
                10_000_000 + u32::try_from(service).unwrap_or(0) * 100_000,
            ));
        }
        agg.ingest(T0 + 104 * 10, spans);
        let bundle = agg.build_bundle().expect("bundle");
        assert_eq!(
            (bundle.window().start.secs() - T0) / 10,
            90,
            "the recording must start where the services arrive, not at the lone trickle"
        );
        assert_eq!(agg.spans_before_live(), 90 * 10);
    }

    /// The same, but the skipped part would be more than 10% of all spans: that is real
    /// data (for example a system that really was that quiet), not a stale trickle.
    #[test]
    fn a_start_that_holds_a_big_share_of_the_spans_is_never_left_out() {
        let mut agg = Aggregator::new(Limits::default());
        let mut spans = busy(9, 0, 29, 40, 1_000_000); // one service, but 30 buckets x 40 = 1200 spans
        for service in 0..16 {
            spans.extend(busy(
                service,
                30,
                33,
                3,
                10_000_000 + u32::try_from(service).unwrap_or(0) * 100_000,
            ));
        }
        agg.ingest(T0 + 34 * 10, spans);
        // 1200 of 1200 + 16*4*3 = 1392 spans (86%) would be left out: refuse to.
        let bundle = agg.build_bundle().expect("bundle");
        assert_eq!(bundle.window().start.secs(), T0);
        assert_eq!(agg.spans_before_live(), 0);
    }

    /// With three services "half of them present" means nothing: one quiet service is
    /// not a system that has not started. Presence only applies from four services on.
    #[test]
    fn a_small_system_is_judged_on_volume_alone() {
        let mut agg = Aggregator::new(Limits::default());
        // Service 0 alone for the first 3 buckets, then all three, at the same volume per
        // bucket. If presence were applied to a 3-service system, those 3 buckets would be
        // skipped: 360 of 7,200 spans is 5%, under the cap, so ONLY the threshold of four
        // services keeps them.
        let mut spans = busy(0, 0, 2, 120, 1_000_000);
        spans.extend(busy(0, 3, 59, 40, 2_000_000));
        spans.extend(busy(1, 3, 59, 40, 3_000_000));
        spans.extend(busy(2, 3, 59, 40, 4_000_000));
        agg.ingest(T0 + 60 * 10, spans);
        let bundle = agg.build_bundle().expect("bundle");
        assert_eq!(
            bundle.window().start.secs(),
            T0,
            "volume is steady, so nothing is skipped"
        );
        assert_eq!(agg.spans_before_live(), 0);
    }

    /// A service that is merely absent from some buckets must not make them "not live":
    /// presence is "at least half of the most services seen", not "all of them". Here one
    /// of eight services joins at bucket 4 of 60: if "all" were required, the first 4
    /// buckets would be skipped, which is 4 of 60 buckets (under the 10% cap), so the
    /// presence rule itself is what is being tested.
    #[test]
    fn one_missing_service_does_not_make_a_bucket_sparse() {
        let mut agg = Aggregator::new(Limits::default());
        let mut spans = Vec::new();
        for service in 0..8_usize {
            let first = if service == 7 { 4 } else { 0 };
            spans.extend(busy(
                service,
                first,
                59,
                30,
                1_000_000 + u32::try_from(service).unwrap_or(0) * 200_000,
            ));
        }
        agg.ingest(T0 + 60 * 10, spans);
        let bundle = agg.build_bundle().expect("bundle");
        assert_eq!(bundle.window().start.secs(), T0);
        assert_eq!(agg.spans_before_live(), 0);
    }

    /// Bursty traffic with no three live buckets in a row (5, 0, 5, 0, ...) has no live
    /// start at all. It used to export nothing ("no complete bucket") although every
    /// burst was recorded; it must keep everything (found by property P6, 2026-12-02).
    #[test]
    fn bursty_traffic_without_a_live_run_is_kept_whole_not_lost() {
        let mut agg = Aggregator::new(Limits::default());
        let every_other: Vec<i64> = (0..12).filter(|b| b % 2 == 0).collect();
        agg.ingest(T0 + 13 * 10, spans_in(0, &every_other, 5, 1_000_000));
        agg.ingest(T0 + 13 * 10, spans_in(0, &[12], 5, 2_000_000));
        let bundle = agg.build_bundle().expect("the bursts are a recording");
        assert_eq!(bundle.window().start.secs(), T0);
        assert_eq!(agg.spans_before_live(), 0);
    }

    #[test]
    fn steady_traffic_from_the_first_span_keeps_every_bucket() {
        let mut agg = Aggregator::new(Limits::default());
        let mut spans = busy(0, 0, 30, 400, 1);
        spans.extend(busy(1, 0, 30, 300, 5_000_000));
        agg.ingest(T0 + 31 * 10, spans);
        let bundle = agg.build_bundle().expect("bundle");
        assert_eq!(bundle.window().start.secs(), T0);
        assert_eq!(agg.spans_before_live(), 0);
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

    // ----- deploys from service.version (spec 08, DEP) -----

    /// A SERVER span of `svc<service>` with its own trace id, carrying `version`.
    fn versioned(service: usize, span: u8, end: i64, version: &str) -> Observation {
        let mut o = obs(service, Kind::Server, span, None, end);
        o.trace_id = [span; 16];
        o.version = Some(version.to_owned());
        o
    }

    /// A span with no version in a later bucket, so the buckets before it are complete.
    fn closing_tick(end: i64) -> Observation {
        let mut o = obs(0, Kind::Server, 250, None, end);
        o.trace_id = [250; 16];
        o
    }

    fn derived(agg: &Aggregator) -> Vec<ChangeEvent> {
        agg.build_bundle()
            .expect("bundle")
            .changes()
            .iter()
            .filter(|c| c.source == Some(ChangeSource::TraceVersion))
            .cloned()
            .collect()
    }

    #[test]
    fn a_new_version_becomes_one_deploy_at_its_earliest_end_time() {
        let mut agg = Aggregator::new(Limits::default());
        // The 1.1.0 span that ended FIRST (T0 + 31) arrives last.
        agg.ingest(
            NOW,
            vec![
                versioned(0, 1, T0 + 2, "1.0.0"),
                versioned(0, 2, T0 + 38, "1.1.0"),
                versioned(0, 3, T0 + 35, "1.1.0"),
            ],
        );
        agg.ingest(NOW, vec![versioned(0, 4, T0 + 31, "1.1.0")]);
        agg.ingest(NOW, vec![closing_tick(T0 + 55)]);
        let deploys = derived(&agg);
        assert_eq!(
            deploys,
            vec![ChangeEvent {
                id: ChangeId::new("dep-1"),
                at_unix_secs: T0 + 31,
                services: vec![svc(0)],
                kind: ChangeKind::Deploy,
                description: "svc0: 1.0.0 -> 1.1.0".to_owned(),
                reverts: None,
                source: Some(ChangeSource::TraceVersion),
            }]
        );
        assert_eq!(agg.snapshot().sizes.versions, 2);
    }

    #[test]
    fn one_version_per_service_gives_no_deploy() {
        let mut agg = Aggregator::new(Limits::default());
        agg.ingest(
            NOW,
            vec![
                versioned(0, 1, T0 + 2, "1.0.0"),
                versioned(0, 2, T0 + 12, "1.0.0"),
                versioned(1, 3, T0 + 5, "7.3"),
                closing_tick(T0 + 25),
            ],
        );
        assert!(derived(&agg).is_empty());
    }

    #[test]
    fn a_late_span_of_the_old_version_is_not_a_rollback() {
        // During a rolling deploy both versions run for a while, and spans arrive late.
        // The old version's EARLIEST time stays the earliest, so nothing new appears.
        let mut agg = Aggregator::new(Limits::default());
        agg.ingest(
            NOW,
            vec![
                versioned(0, 1, T0 + 2, "1.0.0"),
                versioned(0, 2, T0 + 20, "1.1.0"),
            ],
        );
        agg.ingest(NOW, vec![versioned(0, 3, T0 + 40, "1.0.0")]);
        agg.ingest(NOW, vec![closing_tick(T0 + 55)]);
        let deploys = derived(&agg);
        assert_eq!(deploys.len(), 1);
        assert_eq!(deploys[0].description, "svc0: 1.0.0 -> 1.1.0");
        assert_eq!(deploys[0].at_unix_secs, T0 + 20);
    }

    #[test]
    fn deploys_are_numbered_in_time_order_across_services() {
        let mut agg = Aggregator::new(Limits::default());
        agg.ingest(
            NOW,
            vec![
                versioned(0, 1, T0 + 1, "1.0"),
                versioned(0, 2, T0 + 35, "1.2"),
                versioned(0, 3, T0 + 25, "1.1"),
                versioned(1, 4, T0 + 1, "2.0"),
                versioned(1, 5, T0 + 15, "2.1"),
                closing_tick(T0 + 55),
            ],
        );
        let got: Vec<(String, i64, String)> = derived(&agg)
            .into_iter()
            .map(|c| (c.id.as_str().to_owned(), c.at_unix_secs, c.description))
            .collect();
        assert_eq!(
            got,
            vec![
                ("dep-1".to_owned(), T0 + 15, "svc1: 2.0 -> 2.1".to_owned()),
                ("dep-2".to_owned(), T0 + 25, "svc0: 1.0 -> 1.1".to_owned()),
                ("dep-3".to_owned(), T0 + 35, "svc0: 1.1 -> 1.2".to_owned()),
            ]
        );
    }

    #[test]
    fn two_versions_first_seen_in_the_same_second_are_ordered_by_their_text() {
        let mut agg = Aggregator::new(Limits::default());
        agg.ingest(
            NOW,
            vec![
                versioned(0, 1, T0 + 5, "b"),
                versioned(0, 2, T0 + 5, "a"),
                closing_tick(T0 + 25),
            ],
        );
        let deploys = derived(&agg);
        assert_eq!(deploys.len(), 1);
        assert_eq!(deploys[0].description, "svc0: a -> b");
    }

    #[test]
    fn the_version_cap_ignores_further_versions_but_keeps_their_spans() {
        let limits = Limits {
            max_versions_per_service: 2,
            ..Limits::default()
        };
        let mut agg = Aggregator::new(limits);
        agg.ingest(
            NOW,
            vec![
                versioned(0, 1, T0 + 1, "v1"),
                versioned(0, 2, T0 + 2, "v2"),
                versioned(0, 3, T0 + 3, "v3"),
                versioned(0, 4, T0 + 4, "v3"),
                // A known version still updates its earliest time when the map is full.
                versioned(0, 5, T0 + 1, "v2"),
                closing_tick(T0 + 25),
            ],
        );
        assert_eq!(agg.stats().versions_cap, 2);
        assert_eq!(agg.stats().spans_counted, 6);
        assert_eq!(agg.snapshot().sizes.versions, 2);
        let deploys = derived(&agg);
        assert_eq!(deploys.len(), 1);
        // v1 and v2 now share T0 + 1, so the text decides: v1 first.
        assert_eq!(deploys[0].description, "svc0: v1 -> v2");
        assert_eq!(deploys[0].at_unix_secs, T0 + 1);
    }

    #[test]
    fn an_overlong_version_is_ignored_and_counted_and_the_span_still_counts() {
        let mut agg = Aggregator::new(Limits::default());
        let long = "x".repeat(MAX_VERSION_BYTES + 1);
        agg.ingest(
            NOW,
            vec![
                versioned(0, 1, T0 + 1, "1.0"),
                versioned(0, 2, T0 + 5, &long),
                versioned(0, 3, T0 + 6, ""),
                closing_tick(T0 + 25),
            ],
        );
        assert_eq!(agg.stats().versions_too_long, 1);
        assert_eq!(agg.stats().spans_counted, 4);
        assert!(derived(&agg).is_empty());
    }

    #[test]
    fn a_span_dropped_for_another_reason_leaves_no_version() {
        let limits = Limits {
            max_services: 1,
            ..Limits::default()
        };
        let mut agg = Aggregator::new(limits);
        let duplicate = versioned(0, 1, T0 + 1, "1.0");
        agg.ingest(
            NOW,
            vec![
                duplicate.clone(),
                // Same ids: a retried batch. Its version must not count as a new one.
                Observation {
                    version: Some("9.9".to_owned()),
                    peer: None,
                    ..duplicate
                },
                // Over the service cap.
                versioned(1, 2, T0 + 2, "2.0"),
                // From the future.
                versioned(0, 3, NOW + 3_600, "3.0"),
                closing_tick(T0 + 25),
            ],
        );
        assert_eq!(agg.snapshot().sizes.versions, 1);
        assert!(derived(&agg).is_empty());
    }

    #[test]
    fn dep_ids_and_the_trace_version_source_are_reserved() {
        let mut agg = Aggregator::new(Limits::default());
        assert_eq!(
            agg.add_change(NOW, draft(Some("dep-1"), None, None)),
            Err(ChangeError::Reserved)
        );
        let mut claimed = draft(None, None, None);
        claimed.source = Some(ChangeSource::TraceVersion);
        assert_eq!(agg.add_change(NOW, claimed), Err(ChangeError::Reserved));
        // Only the exact prefix is reserved.
        assert!(agg
            .add_change(NOW, draft(Some("deploy-1"), None, None))
            .is_ok());
        assert_eq!(agg.stats().changes_recorded, 1);
    }

    /// `n` recorded changes with ids `c-0`, `c-1`, ...
    fn with_recorded_changes(agg: &mut Aggregator, n: usize) {
        for i in 0..n {
            agg.add_change(NOW, draft(Some(&format!("c-{i}")), Some(T0), None))
                .expect("room for it");
        }
    }

    /// Three deploys of svc0 at T0 + 10, + 20, + 30, and a closing span.
    fn three_deploys() -> Vec<Observation> {
        vec![
            versioned(0, 1, T0 + 1, "v0"),
            versioned(0, 2, T0 + 10, "v1"),
            versioned(0, 3, T0 + 20, "v2"),
            versioned(0, 4, T0 + 30, "v3"),
            closing_tick(T0 + 45),
        ]
    }

    #[test]
    fn derived_deploys_only_fill_the_room_under_1000_changes_and_the_latest_go_first() {
        let mut agg = Aggregator::new(Limits::default());
        with_recorded_changes(&mut agg, MAX_CHANGES - 1);
        agg.ingest(NOW, three_deploys());
        let bundle = agg
            .build_bundle()
            .expect("the export never fails because of deploys");
        assert_eq!(bundle.changes().len(), MAX_CHANGES);
        let deploys = derived(&agg);
        assert_eq!(deploys.len(), 1);
        assert_eq!(deploys[0].id.as_str(), "dep-1");
        assert_eq!(deploys[0].at_unix_secs, T0 + 10, "the earliest one is kept");
        assert_eq!(agg.stats().deploys_dropped, 2);
    }

    #[test]
    fn with_1000_recorded_changes_every_deploy_is_dropped_and_the_export_still_works() {
        let mut agg = Aggregator::new(Limits::default());
        agg.ingest(NOW, three_deploys());
        assert_eq!(agg.stats().deploys_dropped, 0);
        // The count follows the change list too, not only the spans.
        with_recorded_changes(&mut agg, MAX_CHANGES);
        assert_eq!(agg.stats().deploys_dropped, 3);
        let bundle = agg.build_bundle().expect("export");
        assert_eq!(bundle.changes().len(), MAX_CHANGES);
        assert!(derived(&agg).is_empty());
        // Building a bundle changes no statistic (a snapshot is a read).
        let before = agg.snapshot();
        let _ = agg.build_bundle();
        assert_eq!(agg.snapshot(), before);
    }

    #[test]
    fn a_derived_deploy_is_ranked_like_any_other_change_on_its_service() {
        // 10 healthy buckets of v1, then v2 arrives and half of its requests fail.
        let mut agg = Aggregator::new(Limits::default());
        let mut spans = Vec::new();
        let mut id: u32 = 1;
        for bucket in 0..30_i64 {
            for k in 0..20_i64 {
                let (version, is_error) = if bucket < 15 {
                    ("v1", false)
                } else {
                    ("v2", k % 2 == 0)
                };
                let mut o = obs(0, Kind::Server, 0, None, T0 + bucket * 10 + k % 10);
                o.trace_id = id.to_be_bytes().repeat(4).try_into().expect("16 bytes");
                o.span_id = u64::from(id).to_be_bytes();
                o.is_error = is_error;
                o.version = Some(version.to_owned());
                spans.push(o);
                id += 1;
            }
        }
        spans.push(closing_tick(T0 + 305));
        agg.ingest(T0 + 310, spans);
        let report = autopsy_core::analyze(&agg.build_bundle().expect("bundle"), &[]);
        let top = report.ranking.first().expect("a suspect");
        assert_eq!(top.change.as_str(), "dep-1");
        assert_eq!(top.kind, ChangeKind::Deploy);
        assert_eq!(top.service, svc(0));
    }

    // ----- properties -----

    /// One generated span before it gets ids: the model the properties check against.
    #[derive(Debug, Clone)]
    struct Model {
        obs: Vec<Observation>,
        /// For span i: index of its parent span in `obs`, if any.
        parents: Vec<Option<usize>>,
    }

    /// The versions the generated spans may carry.
    const VERSIONS: [&str; 3] = ["1.0.0", "1.1.0", "2.0.0"];

    fn model_strategy() -> impl Strategy<Value = Model> {
        let one = (
            0_usize..3,
            0_u8..4,
            0_u8..10,
            proptest::option::of(any::<Index>()),
            0_i64..60,
            0_u64..5_000_000,
            any::<bool>(),
            // Most spans carry one of three versions, some none (spec 08, DEP).
            proptest::option::of(0_usize..VERSIONS.len()),
        );
        vec(one, 1..120).prop_map(|rows| {
            let mut obs: Vec<Observation> = Vec::new();
            let mut parents = Vec::new();
            for (i, (service, kind, trace, parent, offset, latency_us, is_error, version)) in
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
                    link: None,
                    end_secs: T0 + offset,
                    latency_us,
                    is_error,
                    version: version.map(|v| VERSIONS[v].to_owned()),
                    peer: None,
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
        /// The live start depends only on the stored buckets, so any order and any
        /// batching of the same spans give the same bundle, including the same start
        /// (the sparse stretch before it is left out in every case).
        #[test]
        fn the_live_start_does_not_depend_on_arrival_order(
            sparse in 0_i64..30,
            per_bucket in 5_u32..40,
            seed in any::<u64>(),
            chunk in 1_usize..400,
        ) {
            let mut spans = busy(9, 0, sparse.max(1) - 1, 6, 1_000_000);
            spans.extend(busy(0, sparse, sparse + 60, per_bucket, 2_000_000));
            let reference = run_in_chunks(spans.clone(), spans.len().max(1), Limits::default());
            let shuffled_run = run_in_chunks(shuffled(spans, seed), chunk, Limits::default());
            let (a, b) = (reference.build_bundle(), shuffled_run.build_bundle());
            prop_assert_eq!(a.is_ok(), b.is_ok());
            if let (Ok(a), Ok(b)) = (a, b) {
                prop_assert_eq!(a, b);
            }
            prop_assert_eq!(reference.spans_before_live(), shuffled_run.spans_before_live());
        }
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
                    link: None,
                    end_secs: end,
                    latency_us: u64::MAX,
                    is_error,
                    version: None,
                    peer: None,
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

    // ----- properties of the derived deploys (spec 08, P5 to P7) -----

    proptest! {
        // P5: shuffling and re-batching spans that carry versions gives the same
        // derived deploys (A1 checks the whole bundle; this checks the list itself,
        // which also works when there is nothing to export yet).
        #[test]
        fn p5_order_and_batching_do_not_change_the_deploys(
            model in model_strategy(),
            seed in any::<u64>(),
            chunk in 1_usize..20,
        ) {
            let in_order = run_in_chunks(model.obs.clone(), 1_000, Limits::default());
            let mixed = run_in_chunks(shuffled(model.obs, seed), chunk, Limits::default());
            prop_assert_eq!(in_order.deploy_changes(), mixed.deploy_changes());
            prop_assert_eq!(in_order.stats().deploys_dropped, mixed.stats().deploys_dropped);
        }

        // P7: a service with one version gives no deploy, its earliest version is never
        // a change, and every other version is exactly one deploy at the earliest end
        // time of its spans, from the version just before it.
        #[test]
        fn p7_only_later_versions_are_deploys(model in model_strategy(), seed in any::<u64>()) {
            // The oracle, straight from the generated spans (all in range, no cap hit).
            let mut earliest: BTreeMap<ServiceId, BTreeMap<String, i64>> = BTreeMap::new();
            for s in &model.obs {
                if let Some(v) = &s.version {
                    let slot = earliest
                        .entry(s.service.clone())
                        .or_default()
                        .entry(v.clone())
                        .or_insert(s.end_secs);
                    *slot = (*slot).min(s.end_secs);
                }
            }
            let agg = run_in_chunks(shuffled(model.obs, seed), 7, Limits::default());
            let deploys = agg.deploy_changes();
            let mut expected_count = 0;
            for (service, versions) in &earliest {
                let mut ordered: Vec<(i64, &String)> =
                    versions.iter().map(|(v, t)| (*t, v)).collect();
                ordered.sort();
                let mine: Vec<&ChangeEvent> =
                    deploys.iter().filter(|c| c.services == vec![service.clone()]).collect();
                prop_assert_eq!(mine.len(), ordered.len().saturating_sub(1));
                expected_count += mine.len();
                if let Some((_, first)) = ordered.first() {
                    let arrow = format!("-> {first}");
                    let first_is_a_change = mine.iter().any(|c| c.description.ends_with(&arrow));
                    prop_assert!(!first_is_a_change);
                }
                for pair in ordered.windows(2) {
                    let text = format!("{}: {} -> {}", service.as_str(), pair[0].1, pair[1].1);
                    let found = mine
                        .iter()
                        .find(|c| c.description == text)
                        .map(|c| c.at_unix_secs);
                    prop_assert_eq!(found, Some(pair[1].0));
                }
            }
            prop_assert_eq!(deploys.len(), expected_count);
            // Numbered dep-1, dep-2, ... in time order.
            for (i, c) in deploys.iter().enumerate() {
                prop_assert_eq!(c.id.as_str(), format!("dep-{}", i + 1));
                prop_assert_eq!(c.kind, ChangeKind::Deploy);
                prop_assert_eq!(c.source, Some(ChangeSource::TraceVersion));
            }
            let in_time_order = deploys.windows(2).all(|w| w[0].at_unix_secs <= w[1].at_unix_secs);
            prop_assert!(in_time_order);
        }
    }

    proptest! {
        // Each case records up to 1000 changes, so fewer cases keep the run short.
        #![proptest_config(ProptestConfig::with_cases(24))]

        // P6: recorded plus derived changes never pass 1000, and hostile versions and
        // names never make the export fail. One name is exactly at the 128-byte limit
        // and versions are any Unicode text (the limit is in bytes, not characters).
        #[test]
        fn p6_derived_deploys_never_break_the_export(
            recorded in 985_usize..=1_000,
            rows in vec((0_usize..3, "\\PC{0,40}", 0_i64..60), 1..80),
        ) {
            let mut agg = Aggregator::new(Limits::default());
            with_recorded_changes(&mut agg, recorded);
            let mut spans: Vec<Observation> = Vec::new();
            for (i, (name, version, offset)) in rows.into_iter().enumerate() {
                let id = u32::try_from(i).unwrap_or(0) + 1;
                // Three services, so each gets many versions.
                let name_len = [1_usize, 64, MAX_NAME_BYTES][name];
                let mut o = obs(0, Kind::Server, 0, None, T0 + offset);
                o.service = ServiceId::new("s".repeat(name_len));
                o.trace_id = id.to_be_bytes().repeat(4).try_into().expect("16 bytes");
                o.span_id = u64::from(id).to_be_bytes();
                o.version = Some(version);
                spans.push(o);
            }
            spans.push(closing_tick(T0 + 75));
            agg.ingest(NOW, spans);
            let bundle = agg
                .build_bundle()
                .map_err(|e| TestCaseError::fail(format!("export failed: {e}")))?;
            prop_assert!(bundle.changes().len() <= MAX_CHANGES);
            let derived_now = bundle
                .changes()
                .iter()
                .filter(|c| c.source == Some(ChangeSource::TraceVersion))
                .count();
            let all_derived: usize = agg
                .versions
                .values()
                .map(|v| v.len().saturating_sub(1))
                .sum();
            prop_assert_eq!(derived_now, all_derived.min(MAX_CHANGES - recorded));
            prop_assert_eq!(
                agg.stats().deploys_dropped,
                u64::try_from(all_derived - derived_now).unwrap_or(u64::MAX)
            );
            // Our own file reads back (full validation).
            let bytes = bundle.encode().map_err(|e| TestCaseError::fail(e.to_string()))?;
            prop_assert!(Bundle::decode(&bytes).is_ok());
        }
    }
}
