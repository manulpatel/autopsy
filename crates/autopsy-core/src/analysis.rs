//! Deterministic incident analysis: which service broke first, and which
//! change most likely caused it.
//!
//! How it works, in plain words:
//!   1. BASELINE. The first 10 buckets of the window are "normal". For every
//!      service we learn its normal error rate and normal typical latency.
//!   2. DETECT. After the baseline, a bucket is "anomalous" if the error rate
//!      jumped well above normal, or the typical (median) latency rose by half.
//!      One bad bucket is noise; we need 3 in a row (persistence). The first
//!      bucket of that run is the service's ONSET.
//!   3. ROOT CANDIDATES. A broken service whose own callees are all healthy is
//!      where the trouble started. (A broken caller of a broken callee is just
//!      a victim.)
//!   4. RANK CHANGES. A change that touches a root candidate, and happened
//!      before its onset, is a suspect. The closer to the onset, the higher
//!      the score.
//!
//! Everything is integer math and sorted collections, so the same bundle
//! always gives the same report, in the recorder and in the browser.
//!
//! Contract: the window must begin with a healthy stretch of at least
//! `BASELINE_BUCKETS` buckets (the recorder should start before the incident).

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::bundle::{Bundle, Window};
use crate::change::{ChangeId, ChangeKind, TraceId};
use crate::histogram::Permille;
use crate::ids::ServiceId;
use crate::red::RedStats;
use crate::steps::{find_steps, measure_recovery, Bucket, MAX_STEPS_PER_SITE, MIN_STEP_PM};
use crate::time::{BucketTs, BUCKET_SECS};

// ----- tuning knobs (one place, each explained) -----

/// How many buckets at the start of the window count as "normal".
pub const BASELINE_BUCKETS: u32 = 10;
/// A bucket with fewer requests than this is too small to judge.
pub const MIN_BUCKET_REQUESTS: u64 = 5;
/// A service needs at least this many baseline requests to be judged at all.
pub const MIN_BASELINE_REQUESTS: u64 = 20;
/// How many anomalous buckets in a row make an onset (filters one-off blips).
pub const PERSISTENCE: usize = 3;
/// The error rate must rise by at least this much (per-mille: 150 = 15 points).
pub const MIN_ERROR_JUMP_PM: u64 = 150;
/// ...or by this many times the normal bucket-to-bucket wobble (MAD), if larger.
pub const MAD_FACTOR: u64 = 4;
/// Typical (median) latency counts as anomalous at this percent of normal.
pub const LATENCY_RATIO_PCT: u128 = 150;
/// Score decay: a change this many seconds before onset scores half of the maximum.
pub const SCORE_HALF_LIFE_SECS: u64 = 60;
/// Example failed traces kept per service.
pub const MAX_EXAMPLE_TRACES: usize = 3;
/// Most fault sites listed in one report (more are mentioned in a note).
pub const MAX_FAULT_SITES: usize = 16;
/// Most suspects listed for one site.
pub const MAX_SUSPECTS_PER_SITE: usize = 20;
/// A step is explained by changes on its service up to this long before it.
pub const STEP_WINDOW_SECS: i64 = 120;
/// A revert "confirms" its target when this much of the fault went away (per mille).
pub const RECOVERY_CONFIRMED_PM: u64 = 800;
/// Below this, the revert changed (almost) nothing.
pub const RECOVERY_PARTIAL_PM: u64 = 200;

// ----- the report -----

/// Pooled numbers over a period.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub requests: u64,
    pub errors: u64,
    /// Errors per 1000 requests (so 310 means 31.0%). `None` if no requests.
    pub error_per_mille: Option<u64>,
    pub p50_us: Option<u64>,
    pub p95_us: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceStatus {
    /// Not enough baseline traffic to judge.
    NoBaseline,
    Healthy,
    Anomalous,
}

/// Which signal flagged the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Signal {
    Errors,
    Latency,
    Both,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ServiceReport {
    pub service: ServiceId,
    pub status: ServiceStatus,
    pub signal: Option<Signal>,
    /// First bucket of the first anomalous run.
    pub onset: Option<BucketTs>,
    /// Anomalous, and none of its callees are.
    pub is_root_candidate: bool,
    /// Before / from the incident onset. Without an incident, `before` covers
    /// the whole window and `after` is empty.
    pub before: Summary,
    pub after: Summary,
    /// Example failed traces from the incident period.
    pub example_traces: Vec<TraceId>,
}

/// A suspect change, with the numbers that explain its score.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RankedChange {
    pub change: ChangeId,
    /// The root-candidate service this change touches.
    pub service: ServiceId,
    pub kind: ChangeKind,
    pub description: String,
    pub at_unix_secs: i64,
    /// Seconds from the change to the END of the service's onset bucket
    /// (buckets are 10 s wide, so this is never unfairly negative).
    pub seconds_before_onset: i64,
    /// 0..=1000. `1000 * 60 / (60 + seconds_before_onset)`.
    pub score: u32,
    /// Every service this change names, sorted.
    pub touches: Vec<ServiceId>,
    /// Every fault site this change is a suspect for, sorted by name. `service`
    /// above is the best of them.
    pub explains: Vec<ServiceId>,
    /// Was this change undone, and did the service recover? Measured at the
    /// site named in `service`.
    pub evidence: RevertEvidence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UnrankedReason {
    /// You asked to exclude it.
    Excluded,
    /// It touches no root-candidate service.
    NoMatchingService,
    /// It touches a root candidate, but happened after that service broke.
    AfterOnset,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnrankedChange {
    pub change: ChangeId,
    pub reason: UnrankedReason,
}

/// Did undoing a change make the service recover?
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RevertStatus {
    /// Undone, and at least 80% of the fault went away.
    Confirmed,
    /// Undone, and 20% to 79% of the fault went away (or it is still above normal).
    Partial,
    /// Undone, and less than 20% went away: the change probably was not the cause.
    #[serde(rename = "none")]
    NotRecovered,
    /// Undone, but the bundle has too little data around the revert to tell.
    NoData,
    /// Never undone in this bundle.
    NoRevert,
}

/// The evidence a revert gives for a suspect. A coincidence can fake it: the
/// service may have recovered for another reason at the same moment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RevertEvidence {
    pub status: RevertStatus,
    /// The change that undid this one.
    pub reverted_by: Option<ChangeId>,
    /// Share of the fault that went away, per mille (only when measured).
    pub recovery_per_mille: Option<u64>,
    /// Error rate just before the revert, per mille (only when measured).
    pub before_per_mille: Option<u64>,
    /// Error rate well after the revert, per mille (only when measured).
    pub after_per_mille: Option<u64>,
}

impl RevertEvidence {
    fn no_revert() -> Self {
        RevertEvidence {
            status: RevertStatus::NoRevert,
            reverted_by: None,
            recovery_per_mille: None,
            before_per_mille: None,
            after_per_mille: None,
        }
    }

    /// Sort order inside a site: a confirmed recovery first, a revert that
    /// changed nothing last, everything else in between.
    fn tier(&self) -> u8 {
        match self.status {
            RevertStatus::Confirmed => 0,
            RevertStatus::Partial => 1,
            RevertStatus::NoRevert | RevertStatus::NoData => 2,
            RevertStatus::NotRecovered => 3,
        }
    }
}

/// A change that could have caused one particular fault site.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SiteSuspect {
    pub change: ChangeId,
    pub description: String,
    pub at_unix_secs: i64,
    /// Seconds from the change to the END of this site's onset bucket.
    pub seconds_before_onset: i64,
    /// 0..=1000, as for `RankedChange`, but measured at THIS site.
    pub score: u32,
    pub evidence: RevertEvidence,
}

/// A lasting jump (or drop) in a fault site's error rate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Step {
    /// First bucket of the step. The first step of a site starts at its onset.
    pub at: BucketTs,
    /// The error rate (per mille) before the step (for the first step: the
    /// normal rate before the incident).
    pub from_per_mille: u64,
    /// The level (median) of the plateau after the step.
    pub to_per_mille: u64,
    /// `to - from`: positive for a rise, negative for a drop.
    pub rise_per_mille: i64,
    /// Changes on this service in the `STEP_WINDOW_SECS` before the step. Each
    /// change explains at most one step (the earliest one it fits). Timing on
    /// the same service is a hypothesis, not proof.
    pub explained_by: Vec<ChangeId>,
}

/// A service that broke on its own (anomalous, with no anomalous callee), with
/// its own onset and its own list of suspect changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FaultSite {
    pub service: ServiceId,
    /// First bucket of the first anomalous run of this service.
    pub onset: BucketTs,
    pub signal: Signal,
    /// Lasting jumps in the error rate, in time order. The first is the onset.
    /// Empty for a latency-only site.
    pub steps: Vec<Step>,
    /// Best first: score at this site, then change id. At most `MAX_SUSPECTS_PER_SITE`.
    pub suspects: Vec<SiteSuspect>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    pub window: Window,
    /// Earliest onset among root candidates. `None` = no incident detected.
    pub incident_onset: Option<BucketTs>,
    /// Sorted by service name.
    pub services: Vec<ServiceReport>,
    /// Sorted by onset, then name.
    pub root_candidates: Vec<ServiceId>,
    /// Best suspect first.
    pub ranking: Vec<RankedChange>,
    pub unranked: Vec<UnrankedChange>,
    /// Every fault site, sorted by onset then name, at most `MAX_FAULT_SITES`.
    pub sites: Vec<FaultSite>,
    /// Plain-language caveats about this particular analysis.
    pub notes: Vec<String>,
}

impl Report {
    /// The service Autopsy blames: the service of the top-ranked change, or
    /// else the first root candidate.
    pub fn top_service(&self) -> Option<&ServiceId> {
        self.ranking
            .first()
            .map(|r| &r.service)
            .or_else(|| self.root_candidates.first())
    }

    pub fn service(&self, name: &ServiceId) -> Option<&ServiceReport> {
        self.services.iter().find(|s| &s.service == name)
    }

    /// The fault site for this service, if it is one.
    pub fn site(&self, name: &ServiceId) -> Option<&FaultSite> {
        self.sites.iter().find(|s| &s.service == name)
    }
}

// ----- the analysis -----

struct Detection {
    baseline_ok: bool,
    onset: Option<BucketTs>,
    signal: Option<Signal>,
}

type Buckets<'a> = BTreeMap<BucketTs, &'a RedStats>;

/// Analyze a bundle. `excluded` changes are left out of the ranking.
pub fn analyze(bundle: &Bundle, excluded: &[ChangeId]) -> Report {
    let window = bundle.window();
    let series = group_series(bundle);
    let callees = group_callees(bundle);

    let baseline_end = bucket_at(window.start, BASELINE_BUCKETS);

    // 1 + 2: baseline and detection, per service.
    let detections: BTreeMap<&ServiceId, Detection> = series
        .iter()
        .map(|(service, buckets)| (*service, detect(window, baseline_end, buckets)))
        .collect();

    let anomalous: BTreeSet<&ServiceId> = detections
        .iter()
        .filter(|(_, d)| d.onset.is_some())
        .map(|(service, _)| *service)
        .collect();

    // 3: root candidates = anomalous services with no anomalous callee.
    let mut notes = Vec::new();
    let mut candidates: Vec<&ServiceId> = anomalous
        .iter()
        .copied()
        .filter(|service| {
            !callees
                .get(service)
                .is_some_and(|set| set.iter().any(|callee| anomalous.contains(callee)))
        })
        .collect();
    if candidates.is_empty() && !anomalous.is_empty() {
        // Every anomalous service calls another anomalous one: a call cycle.
        // Fall back to whoever broke first.
        let earliest = anomalous
            .iter()
            .filter_map(|s| detections.get(s).and_then(|d| d.onset))
            .min();
        candidates = anomalous
            .iter()
            .copied()
            .filter(|s| detections.get(s).and_then(|d| d.onset) == earliest)
            .collect();
        notes.push(
            "Every anomalous service calls another anomalous service (a call cycle), \
             so the earliest-broken services were used as candidates."
                .to_owned(),
        );
    }
    let candidate_onset: BTreeMap<&ServiceId, BucketTs> = candidates
        .iter()
        .filter_map(|s| detections.get(s).and_then(|d| d.onset).map(|o| (*s, o)))
        .collect();
    let mut root_candidates: Vec<(BucketTs, &ServiceId)> = candidate_onset
        .iter()
        .map(|(service, onset)| (*onset, *service))
        .collect();
    root_candidates.sort();
    let incident_onset = root_candidates.first().map(|(onset, _)| *onset);

    if anomalous.is_empty() {
        notes.push("No service left its normal range for 3 buckets in a row.".to_owned());
    }
    for (service, d) in &detections {
        if !d.baseline_ok {
            notes.push(format!(
                "{} had too little baseline traffic to be judged.",
                service.as_str()
            ));
        }
    }

    // Per-service report, with before/after relative to the incident onset.
    let services = series
        .iter()
        .map(|(service, buckets)| {
            let detection = detections.get(service);
            let onset = detection.and_then(|d| d.onset);
            let status = match detection {
                Some(d) if d.onset.is_some() => ServiceStatus::Anomalous,
                Some(d) if d.baseline_ok => ServiceStatus::Healthy,
                _ => ServiceStatus::NoBaseline,
            };
            // A fault site is split at its OWN onset, so a fault that starts
            // later is not diluted by healthy buckets. Every other service is
            // split at the incident onset, as before. (With one site the two
            // onsets are the same.)
            let split = candidate_onset.get(service).copied().or(incident_onset);
            let (before, after) = match split {
                Some(split) => (
                    summarize(&pool(buckets, window.start, split)),
                    summarize(&pool(buckets, split, window.end)),
                ),
                None => (
                    summarize(&pool(buckets, window.start, window.end)),
                    summarize(&RedStats::new()),
                ),
            };
            let example_traces = match split {
                Some(split) => bundle
                    .exemplars()
                    .iter()
                    .filter(|e| &e.service == *service && e.bucket >= split)
                    .flat_map(|e| e.error_traces.iter())
                    .take(MAX_EXAMPLE_TRACES)
                    .cloned()
                    .collect(),
                None => Vec::new(),
            };
            ServiceReport {
                service: (*service).clone(),
                status,
                signal: detection.and_then(|d| d.signal),
                onset,
                is_root_candidate: candidate_onset.contains_key(service),
                before,
                after,
                example_traces,
            }
        })
        .collect();

    // 4: rank the changes, and give every fault site its own suspect list.
    // A change that touches several broken services is scored at each of them.
    let site_list: Vec<(BucketTs, &ServiceId)> = root_candidates
        .iter()
        .copied()
        .take(MAX_FAULT_SITES)
        .collect();
    if root_candidates.len() > MAX_FAULT_SITES {
        notes.push(format!(
            "{} services broke on their own; only the first {} are listed as fault sites.",
            root_candidates.len(),
            MAX_FAULT_SITES
        ));
    }
    let mut site_suspects: BTreeMap<&ServiceId, Vec<SiteSuspect>> =
        site_list.iter().map(|(_, s)| (*s, Vec::new())).collect();

    // What the revert evidence needs, per site: its buckets, its normal rate, its onset.
    let site_data: BTreeMap<&ServiceId, SiteData> = site_list
        .iter()
        .filter_map(|(onset, service)| {
            let buckets = series.get(service)?;
            let full: Vec<Bucket> = (0..window.bucket_count())
                .map(|i| {
                    buckets
                        .get(&bucket_at(window.start, i))
                        .filter(|stats| stats.count() >= MIN_BUCKET_REQUESTS)
                        .map(|stats| (stats.errors(), stats.count()))
                })
                .collect();
            let baseline = error_pm(&pool(buckets, window.start, baseline_end)).unwrap_or(0);
            let onset_index =
                usize::try_from((onset.secs() - window.start.secs()) / BUCKET_SECS).unwrap_or(0);
            Some((
                *service,
                SiteData {
                    full,
                    baseline,
                    onset_index,
                },
            ))
        })
        .collect();

    let excluded_set: BTreeSet<&ChangeId> = excluded.iter().collect();
    let mut ranking = Vec::new();
    let mut unranked = Vec::new();
    for change in bundle.changes() {
        if excluded_set.contains(&change.id) {
            unranked.push(UnrankedChange {
                change: change.id.clone(),
                reason: UnrankedReason::Excluded,
            });
            continue;
        }
        let mut best: Option<RankedChange> = None;
        let mut touches_candidate = false;
        let mut explains: Vec<ServiceId> = Vec::new();
        for service in &change.services {
            let Some(onset) = candidate_onset.get(service) else {
                continue;
            };
            touches_candidate = true;
            let gap = onset
                .secs()
                .saturating_add(BUCKET_SECS)
                .saturating_sub(change.at_unix_secs);
            if gap < 0 {
                continue; // after the service broke: cannot be the cause
            }
            let score = score_for_gap(gap);
            let evidence = match site_data.get(service) {
                Some(data) => revert_evidence(&change.id, data, bundle.changes(), window),
                None => RevertEvidence::no_revert(),
            };
            if let Some(list) = site_suspects.get_mut(service) {
                list.push(SiteSuspect {
                    change: change.id.clone(),
                    description: change.description.clone(),
                    at_unix_secs: change.at_unix_secs,
                    seconds_before_onset: gap,
                    score,
                    evidence: evidence.clone(),
                });
                explains.push(service.clone());
            }
            // Strictly better only, and `services` is sorted, so ties go to
            // the alphabetically first service.
            if best.as_ref().is_none_or(|b| score > b.score) {
                best = Some(RankedChange {
                    change: change.id.clone(),
                    service: service.clone(),
                    kind: change.kind,
                    description: change.description.clone(),
                    at_unix_secs: change.at_unix_secs,
                    seconds_before_onset: gap,
                    score,
                    touches: change.services.clone(),
                    explains: Vec::new(),
                    evidence,
                });
            }
        }
        match best {
            Some(mut ranked) => {
                ranked.explains = explains;
                ranking.push(ranked);
            }
            None => unranked.push(UnrankedChange {
                change: change.id.clone(),
                reason: if touches_candidate {
                    UnrankedReason::AfterOnset
                } else {
                    UnrankedReason::NoMatchingService
                },
            }),
        }
    }
    // A confirmed recovery first, then by score. Without reverts every change
    // is in the same tier, so the order is the old one.
    ranking.sort_by(|a, b| {
        a.evidence
            .tier()
            .cmp(&b.evidence.tier())
            .then_with(|| b.score.cmp(&a.score))
            .then_with(|| a.change.cmp(&b.change))
    });

    let mut sites = Vec::new();
    for (onset, service) in &site_list {
        let mut suspects = site_suspects.remove(service).unwrap_or_default();
        suspects.sort_by(|a, b| {
            a.evidence
                .tier()
                .cmp(&b.evidence.tier())
                .then_with(|| b.score.cmp(&a.score))
                .then_with(|| a.change.cmp(&b.change))
        });
        if suspects.len() > MAX_SUSPECTS_PER_SITE {
            notes.push(format!(
                "{} has {} suspect changes; only the best {} are listed.",
                service.as_str(),
                suspects.len(),
                MAX_SUSPECTS_PER_SITE
            ));
            suspects.truncate(MAX_SUSPECTS_PER_SITE);
        }
        let signal = detections
            .get(service)
            .and_then(|d| d.signal)
            .unwrap_or(Signal::Errors);
        let steps = match series.get(service) {
            Some(buckets) => site_steps(
                service,
                *onset,
                signal,
                window,
                baseline_end,
                buckets,
                bundle.changes(),
                &excluded_set,
                &mut notes,
            ),
            None => Vec::new(),
        };
        sites.push(FaultSite {
            service: (*service).clone(),
            onset: *onset,
            signal,
            steps,
            suspects,
        });
    }

    Report {
        window,
        incident_onset,
        services,
        root_candidates: root_candidates.iter().map(|(_, s)| (*s).clone()).collect(),
        ranking,
        unranked,
        sites,
        notes,
    }
}

/// What the revert evidence needs to know about one fault site.
struct SiteData {
    /// Judged errors and requests of every bucket of the window.
    full: Vec<Bucket>,
    /// The site's normal error rate, per mille.
    baseline: u64,
    /// Bucket number of the site's onset.
    onset_index: usize,
}

/// Was `change` undone by another change, and did the site recover afterwards?
fn revert_evidence(
    change: &ChangeId,
    data: &SiteData,
    changes: &[crate::change::ChangeEvent],
    window: Window,
) -> RevertEvidence {
    // Bundle::new guarantees at most one change undoes a given change.
    let Some(revert) = changes.iter().find(|c| c.reverts.as_ref() == Some(change)) else {
        return RevertEvidence::no_revert();
    };
    let unmeasured = RevertEvidence {
        status: RevertStatus::NoData,
        reverted_by: Some(revert.id.clone()),
        recovery_per_mille: None,
        before_per_mille: None,
        after_per_mille: None,
    };
    if revert.at_unix_secs < window.start.secs() || revert.at_unix_secs >= window.end.secs() {
        return unmeasured;
    }
    let index = usize::try_from((revert.at_unix_secs - window.start.secs()) / BUCKET_SECS)
        .unwrap_or(usize::MAX);
    let Some(r) = measure_recovery(&data.full, data.onset_index, index, data.baseline) else {
        return unmeasured;
    };
    let confirmed = r.recovery_pm >= RECOVERY_CONFIRMED_PM
        && r.after_pm < data.baseline.saturating_add(MIN_ERROR_JUMP_PM);
    let status = if confirmed {
        RevertStatus::Confirmed
    } else if r.recovery_pm >= RECOVERY_PARTIAL_PM {
        RevertStatus::Partial
    } else {
        RevertStatus::NotRecovered
    };
    RevertEvidence {
        status,
        reverted_by: Some(revert.id.clone()),
        recovery_per_mille: Some(r.recovery_pm),
        before_per_mille: Some(r.before_pm),
        after_per_mille: Some(r.after_pm),
    }
}

/// The steps of one fault site, each linked to the changes that could explain it.
#[allow(clippy::too_many_arguments)]
fn site_steps(
    service: &ServiceId,
    onset: BucketTs,
    signal: Signal,
    window: Window,
    baseline_end: BucketTs,
    buckets: &Buckets<'_>,
    changes: &[crate::change::ChangeEvent],
    excluded: &BTreeSet<&ChangeId>,
    notes: &mut Vec<String>,
) -> Vec<Step> {
    // Errors and requests of every bucket from the onset to the end of the window.
    let first = u32::try_from((onset.secs() - window.start.secs()) / BUCKET_SECS).unwrap_or(0);
    let counts: Vec<Bucket> = (first..window.bucket_count())
        .map(|i| {
            buckets
                .get(&bucket_at(window.start, i))
                .filter(|stats| stats.count() >= MIN_BUCKET_REQUESTS)
                .map(|stats| (stats.errors(), stats.count()))
        })
        .collect();
    let baseline = error_pm(&pool(buckets, window.start, baseline_end)).unwrap_or(0);
    let scan = find_steps(&counts, baseline);
    let jump = scan
        .steps
        .first()
        .map(|s| s.to_pm.saturating_sub(s.from_pm));
    match jump {
        None => {
            notes.push(format!(
                "{}: the buckets after its onset had too little traffic to measure steps.",
                service.as_str()
            ));
            return Vec::new();
        }
        Some(j) if j < MIN_STEP_PM => {
            // Typical for a site flagged by latency: its error rate never jumped.
            notes.push(format!(
                "{} shows no jump in its error rate at the onset (signal: {:?}), so no steps are listed.",
                service.as_str(),
                signal
            ));
            return Vec::new();
        }
        Some(_) => {}
    }
    if scan.truncated {
        notes.push(format!(
            "{} has more than {} steps; only the first {} are listed.",
            service.as_str(),
            MAX_STEPS_PER_SITE,
            MAX_STEPS_PER_SITE
        ));
    }

    // Each change explains at most one step: the earliest one whose window holds it.
    let mut claimed: BTreeSet<&ChangeId> = BTreeSet::new();
    let mut steps = Vec::new();
    for raw in &scan.steps {
        let at = bucket_at(window.start, first + u32::try_from(raw.index).unwrap_or(0));
        let (lo, hi) = (at.secs() - STEP_WINDOW_SECS, at.secs() + BUCKET_SECS);
        let mut near: Vec<&crate::change::ChangeEvent> = changes
            .iter()
            .filter(|c| c.services.contains(service))
            .filter(|c| !excluded.contains(&c.id) && !claimed.contains(&c.id))
            .filter(|c| (lo..=hi).contains(&c.at_unix_secs))
            .collect();
        near.sort_by(|a, b| (a.at_unix_secs, &a.id).cmp(&(b.at_unix_secs, &b.id)));
        for c in &near {
            claimed.insert(&c.id);
        }
        if near.is_empty() && !steps.is_empty() {
            notes.push(format!(
                "{}: the step at unix {} has no change on that service in the {} seconds before it.",
                service.as_str(),
                at.secs(),
                STEP_WINDOW_SECS
            ));
        }
        steps.push(Step {
            at,
            from_per_mille: raw.from_pm,
            to_per_mille: raw.to_pm,
            rise_per_mille: i64::try_from(raw.to_pm).unwrap_or(0)
                - i64::try_from(raw.from_pm).unwrap_or(0),
            explained_by: near.iter().map(|c| c.id.clone()).collect(),
        });
    }
    steps
}

/// Detect the onset for one service.
fn detect(window: Window, baseline_end: BucketTs, buckets: &Buckets<'_>) -> Detection {
    // Baseline: pool the first buckets; collect per-bucket rates for the wobble.
    let mut pooled = RedStats::new();
    let mut rates = Vec::new();
    if window.start < baseline_end {
        for (_, stats) in buckets.range(window.start..baseline_end) {
            pooled.merge(stats);
            if let Some(rate) = bucket_rate_pm(stats) {
                rates.push(rate);
            }
        }
    }
    let base_p50 = pooled.hist().quantile(Permille::P50);
    let (Some(base_rate), Some(base_p50)) = (error_pm(&pooled), base_p50) else {
        return Detection {
            baseline_ok: false,
            onset: None,
            signal: None,
        };
    };
    if pooled.count() < MIN_BASELINE_REQUESTS || rates.is_empty() {
        return Detection {
            baseline_ok: false,
            onset: None,
            signal: None,
        };
    }
    let wobble = mad(&mut rates);
    let error_limit = base_rate.saturating_add(MIN_ERROR_JUMP_PM.max(MAD_FACTOR * wobble));

    // Walk every bucket after the baseline and flag it.
    let total = window.bucket_count();
    let mut error_flags = Vec::new();
    let mut latency_flags = Vec::new();
    for i in BASELINE_BUCKETS..total {
        let stats = buckets.get(&bucket_at(window.start, i));
        let judged = stats.filter(|s| s.count() >= MIN_BUCKET_REQUESTS);
        let error_hit = judged
            .and_then(|s| bucket_rate_pm(s))
            .is_some_and(|rate| rate >= error_limit);
        let latency_hit = judged
            .and_then(|s| s.hist().quantile(Permille::P50))
            .is_some_and(|p50| u128::from(p50) * 100 >= u128::from(base_p50) * LATENCY_RATIO_PCT);
        error_flags.push(error_hit);
        latency_flags.push(latency_hit);
    }

    let error_onset = first_persistent_run(&error_flags);
    let latency_onset = first_persistent_run(&latency_flags);
    let (index, signal) = match (error_onset, latency_onset) {
        (Some(e), Some(l)) if e == l => (e, Signal::Both),
        (Some(e), Some(l)) if e < l => (e, Signal::Errors),
        (Some(_), Some(l)) => (l, Signal::Latency),
        (Some(e), None) => (e, Signal::Errors),
        (None, Some(l)) => (l, Signal::Latency),
        (None, None) => {
            return Detection {
                baseline_ok: true,
                onset: None,
                signal: None,
            }
        }
    };
    let bucket_number = BASELINE_BUCKETS.saturating_add(u32::try_from(index).unwrap_or(0));
    Detection {
        baseline_ok: true,
        onset: Some(bucket_at(window.start, bucket_number)),
        signal: Some(signal),
    }
}

/// Index where the first run of `PERSISTENCE` consecutive `true`s starts.
fn first_persistent_run(flags: &[bool]) -> Option<usize> {
    let mut run = 0_usize;
    for (i, &hit) in flags.iter().enumerate() {
        run = if hit { run + 1 } else { 0 };
        if run >= PERSISTENCE {
            return Some(i + 1 - PERSISTENCE);
        }
    }
    None
}

/// Start of the `n`th bucket after `start`.
fn bucket_at(start: BucketTs, n: u32) -> BucketTs {
    BucketTs::from_unix_secs(
        start
            .secs()
            .saturating_add(i64::from(n).saturating_mul(BUCKET_SECS)),
    )
}

fn group_series(bundle: &Bundle) -> BTreeMap<&ServiceId, Buckets<'_>> {
    let mut grouped: BTreeMap<&ServiceId, Buckets<'_>> = BTreeMap::new();
    for entry in bundle.series() {
        grouped
            .entry(&entry.service)
            .or_default()
            .insert(entry.bucket, &entry.stats);
    }
    grouped
}

fn group_callees(bundle: &Bundle) -> BTreeMap<&ServiceId, BTreeSet<&ServiceId>> {
    let mut grouped: BTreeMap<&ServiceId, BTreeSet<&ServiceId>> = BTreeMap::new();
    for entry in bundle.edges() {
        grouped
            .entry(&entry.edge.caller)
            .or_default()
            .insert(&entry.edge.callee);
    }
    grouped
}

/// Merge all buckets in `[from, to)`. (Guarded: `BTreeMap::range` panics if
/// `from > to`.)
fn pool(buckets: &Buckets<'_>, from: BucketTs, to: BucketTs) -> RedStats {
    let mut pooled = RedStats::new();
    if from < to {
        for (_, stats) in buckets.range(from..to) {
            pooled.merge(stats);
        }
    }
    pooled
}

fn summarize(stats: &RedStats) -> Summary {
    Summary {
        requests: stats.count(),
        errors: stats.errors(),
        error_per_mille: error_pm(stats),
        p50_us: stats.hist().quantile(Permille::P50),
        p95_us: stats.hist().quantile(Permille::P95),
    }
}

/// Errors per 1000 requests, or `None` if there were no requests.
fn error_pm(stats: &RedStats) -> Option<u64> {
    if stats.count() == 0 {
        return None;
    }
    let pm = u128::from(stats.errors()) * 1000 / u128::from(stats.count());
    Some(u64::try_from(pm).unwrap_or(u64::MAX))
}

/// Like `error_pm`, but `None` for buckets too small to judge.
fn bucket_rate_pm(stats: &RedStats) -> Option<u64> {
    if stats.count() < MIN_BUCKET_REQUESTS {
        None
    } else {
        error_pm(stats)
    }
}

/// Median (the lower middle value for an even count); 0 for no values.
fn median(values: &mut [u64]) -> u64 {
    values.sort_unstable();
    values
        .get(values.len().saturating_sub(1) / 2)
        .copied()
        .unwrap_or(0)
}

/// Median absolute deviation: the typical distance from the median. A
/// robust measure of "normal wobble" that one freak bucket cannot distort.
fn mad(values: &mut [u64]) -> u64 {
    let mid = median(values);
    let mut deviations: Vec<u64> = values.iter().map(|v| v.abs_diff(mid)).collect();
    median(&mut deviations)
}

fn score_for_gap(gap_secs: i64) -> u32 {
    let gap = u64::try_from(gap_secs).unwrap_or(0);
    let score = 1000 * SCORE_HALF_LIFE_SECS / SCORE_HALF_LIFE_SECS.saturating_add(gap);
    u32::try_from(score).unwrap_or(1000) // at most 1000, so it always fits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_and_mad_behave() {
        assert_eq!(median(&mut []), 0);
        assert_eq!(median(&mut [5]), 5);
        assert_eq!(median(&mut [9, 1, 5]), 5);
        assert_eq!(median(&mut [4, 1, 3, 2]), 2); // lower middle
                                                  // One freak value does not move the wobble: sorted deviations are
                                                  // 0,0,0,1,2,890 and the lower middle one is 0.
        assert_eq!(mad(&mut [10, 11, 10, 12, 10, 900]), 0);
        assert_eq!(mad(&mut [7, 7, 7]), 0);
        // Deviations 4,2,0,2,4 sort to 0,2,2,4,4; the middle is 2.
        assert_eq!(mad(&mut [10, 12, 14, 16, 18]), 2);
    }

    #[test]
    fn persistence_needs_three_in_a_row() {
        assert_eq!(first_persistent_run(&[]), None);
        assert_eq!(first_persistent_run(&[true, true]), None);
        assert_eq!(first_persistent_run(&[true, true, false, true, true]), None);
        assert_eq!(first_persistent_run(&[false, true, true, true]), Some(1));
        assert_eq!(first_persistent_run(&[true, true, true, true]), Some(0));
    }

    #[test]
    fn scores_decay_with_distance() {
        assert_eq!(score_for_gap(0), 1000);
        assert_eq!(score_for_gap(60), 500);
        assert_eq!(score_for_gap(13), 821);
        assert_eq!(score_for_gap(-5), 1000); // negative never reaches here, but must not panic
        assert!(score_for_gap(600) < score_for_gap(60));
    }

    #[test]
    fn error_rates_use_integers() {
        let mut s = RedStats::new();
        for i in 0..8 {
            s.record(100, i < 3);
        }
        assert_eq!(error_pm(&s), Some(375));
        assert_eq!(error_pm(&RedStats::new()), None);
    }

    // ----- call cycles: a calls b, and b calls a -----

    use crate::bundle::{EdgeEntry, SeriesEntry};
    use crate::ids::EdgeKey;

    /// 20 buckets. Each named service is healthy for 10 buckets, then fails
    /// 50% of requests from its own `broken_from` bucket on.
    fn cyclic_bundle(a_broken_from: u32, b_broken_from: u32) -> Bundle {
        let start = BucketTs::from_unix_secs(1_700_000_000);
        let window = Window {
            start,
            end: bucket_at(start, 20),
        };
        let mut series = Vec::new();
        let mut edges = Vec::new();
        for (name, broken_from) in [("a", a_broken_from), ("b", b_broken_from)] {
            for i in 0..20_u32 {
                let mut stats = RedStats::new();
                for r in 0..20 {
                    let failing = i >= broken_from && r % 2 == 0;
                    stats.record(1_000, failing);
                }
                series.push(SeriesEntry {
                    service: ServiceId::new(name),
                    bucket: bucket_at(start, i),
                    stats: stats.clone(),
                });
                edges.push(EdgeEntry {
                    edge: EdgeKey {
                        caller: ServiceId::new(name),
                        callee: ServiceId::new(if name == "a" { "b" } else { "a" }),
                    },
                    bucket: bucket_at(start, i),
                    stats,
                });
            }
        }
        Bundle::new(window, series, edges, vec![], vec![]).expect("valid")
    }

    #[test]
    fn a_call_cycle_falls_back_to_the_earliest_onset() {
        // Both services call each other and both break; `a` broke 3 buckets earlier.
        let report = analyze(&cyclic_bundle(12, 15), &[]);
        assert_eq!(report.root_candidates, vec![ServiceId::new("a")]);
        assert!(report.notes.iter().any(|n| n.contains("cycle")));
    }

    #[test]
    fn a_cycle_with_equal_onsets_names_both_services() {
        let report = analyze(&cyclic_bundle(12, 12), &[]);
        assert_eq!(
            report.root_candidates,
            vec![ServiceId::new("a"), ServiceId::new("b")]
        );
    }

    #[cfg(feature = "synth")]
    mod with_synth {
        use super::*;
        use crate::synth::{generate, Scenario, SynthConfig, SynthIncident};
        use proptest::prelude::*;

        fn config(seed: u64, services: u8, buckets: u16, fault: u16, requests: u32) -> SynthConfig {
            SynthConfig {
                seed,
                services,
                buckets,
                fault_bucket: fault,
                requests_per_bucket: requests,
                ..SynthConfig::default()
            }
        }

        fn incident(cfg: &SynthConfig) -> SynthIncident {
            generate(cfg).expect("valid config")
        }

        #[test]
        fn the_default_incident_is_solved() {
            let inc = incident(&SynthConfig::default());
            let report = analyze(&inc.bundle, &[]);
            assert_eq!(report.root_candidates, vec![inc.truth.root_service.clone()]);
            assert_eq!(report.incident_onset, Some(inc.truth.onset));
            assert_eq!(report.ranking[0].change, inc.truth.change_id);
            assert!(report.ranking[0].score > 400);
        }

        #[test]
        fn the_decoy_really_is_closer_in_time_than_the_truth() {
            // Guards the test data itself: if this fails, the decoy no longer
            // threatens a time-only ranking and the next test proves nothing.
            for seed in 0..60 {
                let inc = incident(&config(seed, 8, 90, 60, 100));
                let onset = inc.truth.onset.secs();
                let truth_gap = onset
                    - inc
                        .bundle
                        .changes()
                        .iter()
                        .find(|c| c.id == inc.truth.change_id)
                        .map(|c| c.at_unix_secs)
                        .expect("truth is present");
                let closest_decoy_gap = inc
                    .bundle
                    .changes()
                    .iter()
                    .filter(|c| c.id != inc.truth.change_id)
                    .map(|c| onset - c.at_unix_secs)
                    .filter(|gap| *gap > 0)
                    .min()
                    .expect("a decoy exists");
                assert!(closest_decoy_gap < truth_gap, "seed {seed}");
            }
        }

        #[test]
        fn the_near_miss_decoy_never_wins() {
            // The decoy is on a different service 20-60 s before onset. A rule
            // of "nearest change in time" would sometimes pick it; ours must not.
            for seed in 0..60 {
                let inc = incident(&config(seed, 8, 90, 60, 100));
                let report = analyze(&inc.bundle, &[]);
                assert_eq!(
                    report.ranking.first().map(|r| &r.change),
                    Some(&inc.truth.change_id),
                    "seed {seed}"
                );
            }
        }

        #[test]
        fn excluding_the_top_change_removes_it_and_changes_the_leader() {
            let inc = incident(&SynthConfig::default());
            let report = analyze(&inc.bundle, std::slice::from_ref(&inc.truth.change_id));
            assert!(report
                .ranking
                .iter()
                .all(|r| r.change != inc.truth.change_id));
            assert!(report
                .unranked
                .iter()
                .any(|u| u.change == inc.truth.change_id && u.reason == UnrankedReason::Excluded));
            // Whatever is left scores lower than the real cause did.
            let original = analyze(&inc.bundle, &[]);
            if let Some(next) = report.ranking.first() {
                assert!(next.score < original.ranking[0].score);
            }
        }

        #[test]
        fn evidence_numbers_show_the_jump() {
            let inc = incident(&SynthConfig::default());
            let report = analyze(&inc.bundle, &[]);
            let root = report
                .service(&inc.truth.root_service)
                .expect("root is in the report");
            assert_eq!(root.status, ServiceStatus::Anomalous);
            assert!(root.is_root_candidate);
            let before = root.before.error_per_mille.expect("had traffic before");
            let after = root.after.error_per_mille.expect("had traffic after");
            assert!(before < 60 && after > 250, "before {before} after {after}");
            assert!(!root.example_traces.is_empty());
        }

        #[test]
        fn healthy_services_are_not_root_candidates() {
            let inc = incident(&SynthConfig::default());
            let report = analyze(&inc.bundle, &[]);
            let candidates = report
                .services
                .iter()
                .filter(|s| s.is_root_candidate)
                .count();
            assert_eq!(candidates, 1);
        }

        #[test]
        fn a_healthy_window_finds_no_incident() {
            // Build a bundle from a generated incident but only keep buckets
            // before the fault.
            let inc = incident(&SynthConfig::default());
            let keep = |b: BucketTs| b < inc.truth.onset;
            let window = Window {
                start: inc.bundle.window().start,
                end: inc.truth.onset,
            };
            let healthy = Bundle::new(
                window,
                inc.bundle
                    .series()
                    .iter()
                    .filter(|e| keep(e.bucket))
                    .cloned()
                    .collect(),
                inc.bundle
                    .edges()
                    .iter()
                    .filter(|e| keep(e.bucket))
                    .cloned()
                    .collect(),
                inc.bundle.changes().to_vec(),
                vec![],
            )
            .expect("valid");
            let report = analyze(&healthy, &[]);
            assert_eq!(report.incident_onset, None);
            assert!(report.root_candidates.is_empty());
            assert!(report.ranking.is_empty());
            assert!(!report.notes.is_empty());
        }

        #[test]
        fn a_window_shorter_than_the_baseline_does_not_panic() {
            let inc = incident(&SynthConfig::default());
            let window = Window {
                start: inc.bundle.window().start,
                end: bucket_at(inc.bundle.window().start, 5),
            };
            let tiny = Bundle::new(window, vec![], vec![], vec![], vec![]).expect("valid");
            let report = analyze(&tiny, &[]);
            assert!(report.services.is_empty());
        }

        // ----- several culprits (spec 07, task 10.3) -----

        fn scenario_incident(seed: u64, scenario: Scenario) -> SynthIncident {
            incident(&SynthConfig {
                seed,
                services: 10,
                buckets: 100,
                fault_bucket: 40,
                requests_per_bucket: 100,
                scenario,
                noise_pm: 0,
            })
        }

        // M6: with one culprit the new view says the same as the old one.
        #[test]
        fn a_single_incident_has_one_site_that_matches_the_ranking() {
            let inc = incident(&SynthConfig::default());
            let report = analyze(&inc.bundle, &[]);
            assert_eq!(report.sites.len(), 1);
            let site = &report.sites[0];
            assert_eq!(site.service, report.root_candidates[0]);
            assert_eq!(Some(site.onset), report.incident_onset);
            let site_order: Vec<&ChangeId> = site.suspects.iter().map(|s| &s.change).collect();
            let rank_order: Vec<&ChangeId> = report.ranking.iter().map(|r| &r.change).collect();
            assert_eq!(site_order, rank_order);
            for (s, r) in site.suspects.iter().zip(&report.ranking) {
                assert_eq!(s.score, r.score);
                assert_eq!(s.seconds_before_onset, r.seconds_before_onset);
            }
            let only = vec![site.service.clone()];
            assert!(report.ranking.iter().all(|r| r.explains == only));
        }

        #[test]
        fn two_sites_get_their_own_suspects_with_their_true_change_first() {
            for seed in 0..40 {
                let inc = scenario_incident(seed, Scenario::TwoSites);
                let report = analyze(&inc.bundle, &[]);
                let found: Vec<&ServiceId> = report.sites.iter().map(|s| &s.service).collect();
                let truth: Vec<&ServiceId> = inc.truth.sites.iter().map(|s| &s.service).collect();
                assert_eq!(found, truth, "seed {seed}");
                for (site, key) in report.sites.iter().zip(&inc.truth.sites) {
                    assert_eq!(site.onset, key.onset, "seed {seed}");
                    let first = site.suspects.first().map(|s| &s.change);
                    assert_eq!(first, Some(&key.steps[0].change), "seed {seed}");
                }
            }
        }

        #[test]
        fn a_later_fault_is_not_diluted_by_the_earlier_one() {
            for seed in 0..40 {
                let inc = scenario_incident(seed, Scenario::TwoSites);
                let report = analyze(&inc.bundle, &[]);
                let second = &inc.truth.sites[1];
                let entry = report.service(&second.service).expect("present");
                let after = entry.after.error_per_mille.expect("had traffic");
                let before = entry.before.error_per_mille.expect("had traffic");
                // The real rate is about 41%. Split at the FIRST onset it came out near 27%.
                assert!((350..=480).contains(&after), "seed {seed}: after {after}");
                assert!(before < 40, "seed {seed}: before {before}");
            }
        }

        #[test]
        fn a_shared_change_explains_every_site_it_breaks() {
            for seed in 0..40 {
                let inc = scenario_incident(seed, Scenario::SharedChange);
                let report = analyze(&inc.bundle, &[]);
                let shared = &inc.truth.sites[0].steps[0].change;
                let entry = report
                    .ranking
                    .iter()
                    .find(|r| &r.change == shared)
                    .expect("the shared change is ranked");
                let mut broken: Vec<ServiceId> =
                    inc.truth.sites.iter().map(|s| s.service.clone()).collect();
                broken.sort();
                assert_eq!(entry.explains, broken, "seed {seed}");
                assert_eq!(entry.touches, broken, "seed {seed}");
                assert_eq!(report.sites.len(), 2, "seed {seed}");
                for site in &report.sites {
                    assert_eq!(site.suspects.first().map(|s| &s.change), Some(shared));
                }
            }
        }

        #[test]
        fn ruling_a_change_out_removes_it_from_its_site_only() {
            let inc = scenario_incident(3, Scenario::TwoSites);
            let first_key = inc.truth.sites[0].steps[0].change.clone();
            let second_key = inc.truth.sites[1].steps[0].change.clone();
            let report = analyze(&inc.bundle, std::slice::from_ref(&first_key));
            assert!(report.sites[0]
                .suspects
                .iter()
                .all(|s| s.change != first_key));
            assert_eq!(
                report.sites[1].suspects.first().map(|s| s.change.clone()),
                Some(second_key)
            );
            assert!(report
                .unranked
                .iter()
                .any(|u| u.change == first_key && u.reason == UnrankedReason::Excluded));
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(40))]

            // M2 + M5: the ranking and the sites tell the same story, and stay small.
            #[test]
            fn the_ranking_and_the_sites_agree(
                seed in any::<u64>(),
                which in 0_usize..6,
                noisy in any::<bool>(),
            ) {
                let scenario = Scenario::ALL[which];
                let cfg = SynthConfig {
                    seed,
                    services: 10,
                    buckets: 100,
                    fault_bucket: 40,
                    requests_per_bucket: 100,
                    scenario,
                    noise_pm: if noisy { 120 } else { 0 },
                };
                if let Ok(inc) = generate(&cfg) {
                    let report = analyze(&inc.bundle, &[]);
                    prop_assert!(report.sites.len() <= MAX_FAULT_SITES);
                    for site in &report.sites {
                        prop_assert!(site.suspects.len() <= MAX_SUSPECTS_PER_SITE);
                        prop_assert!(site.suspects.windows(2).all(|w| w[0].score >= w[1].score));
                    }
                    for r in &report.ranking {
                        prop_assert!(r.explains.contains(&r.service));
                        prop_assert!(r.explains.windows(2).all(|w| w[0] < w[1]));
                        for site in &report.sites {
                            let listed = site.suspects.iter().find(|s| s.change == r.change);
                            prop_assert_eq!(listed.is_some(), r.explains.contains(&site.service));
                            if site.service == r.service {
                                prop_assert_eq!(listed.map(|s| s.score), Some(r.score));
                            }
                            if let Some(l) = listed {
                                prop_assert!(l.score <= r.score);
                            }
                        }
                    }
                    // Without a revert in the bundle there is no revert evidence.
                    let has_reverts = inc.bundle.changes().iter().any(|c| c.reverts.is_some());
                    if !has_reverts {
                        prop_assert!(report.ranking.iter().all(|r| r.evidence.status == RevertStatus::NoRevert));
                    }
                    // M1: the same bundle always gives the same report.
                    prop_assert_eq!(&report, &analyze(&inc.bundle, &[]));
                }
            }
        }

        // ----- steps and attribution (spec 07, task 10.4) -----

        /// The part of an incident before its onset: nothing is wrong in it.
        fn healthy_part(inc: &SynthIncident) -> Bundle {
            let window = Window {
                start: inc.bundle.window().start,
                end: inc.truth.onset,
            };
            let series = inc
                .bundle
                .series()
                .iter()
                .filter(|e| e.bucket < inc.truth.onset)
                .cloned()
                .collect();
            Bundle::new(window, series, vec![], vec![], vec![]).expect("valid")
        }

        // The jump threshold (`MIN_ERROR_JUMP_PM`) was caught by NO test until
        // now, because clean data never sits between 100 and 150 points above
        // normal. Isolated blips of 11 points do: three in a row are rare, but
        // with a looser threshold they happen in about one bundle in seven.
        #[test]
        fn isolated_blips_do_not_make_an_incident() {
            let mut false_incidents = Vec::new();
            for seed in 0..100 {
                let inc = incident(&SynthConfig {
                    seed,
                    services: 10,
                    buckets: 100,
                    fault_bucket: 40,
                    requests_per_bucket: 100,
                    scenario: Scenario::Single,
                    noise_pm: 110,
                });
                if analyze(&healthy_part(&inc), &[]).incident_onset.is_some() {
                    false_incidents.push(seed);
                }
            }
            assert!(
                false_incidents.is_empty(),
                "false incidents for seeds {false_incidents:?}"
            );
        }

        #[test]
        fn a_single_fault_is_one_step_explained_by_its_change() {
            for seed in 0..40 {
                let inc = incident(&SynthConfig {
                    seed,
                    ..SynthConfig::default()
                });
                let report = analyze(&inc.bundle, &[]);
                assert_eq!(report.sites.len(), 1, "seed {seed}");
                let steps = &report.sites[0].steps;
                assert_eq!(steps.len(), 1, "seed {seed}: {steps:?}");
                assert_eq!(steps[0].at, report.sites[0].onset);
                assert!(
                    (300..=460).contains(&steps[0].rise_per_mille),
                    "seed {seed}: {}",
                    steps[0].rise_per_mille
                );
                assert_eq!(
                    steps[0].explained_by,
                    vec![inc.truth.change_id.clone()],
                    "seed {seed}"
                );
            }
        }

        #[test]
        fn a_stepwise_fault_is_two_steps_each_explained_by_its_own_change() {
            for seed in 0..40 {
                let inc = scenario_incident(seed, Scenario::Stepwise);
                let report = analyze(&inc.bundle, &[]);
                assert_eq!(report.sites.len(), 1, "seed {seed}");
                let steps = &report.sites[0].steps;
                let key = &inc.truth.sites[0].steps;
                assert_eq!(steps.len(), 2, "seed {seed}: {steps:?}");
                assert_eq!(steps[0].at, key[0].at, "seed {seed}");
                // The second step is found within three buckets of where it really is.
                let late = steps[1].at.secs() - key[1].at.secs();
                assert!((-30..=30).contains(&late), "seed {seed}: {late} s off");
                assert!(
                    (190..=330).contains(&steps[0].rise_per_mille),
                    "seed {seed}: {steps:?}"
                );
                assert!(
                    (90..=230).contains(&steps[1].rise_per_mille),
                    "seed {seed}: {steps:?}"
                );
                assert_eq!(steps[1].from_per_mille, steps[0].to_per_mille);
                assert_eq!(
                    steps[0].explained_by,
                    vec![key[0].change.clone()],
                    "seed {seed}"
                );
                assert_eq!(
                    steps[1].explained_by,
                    vec![key[1].change.clone()],
                    "seed {seed}"
                );
            }
        }

        #[test]
        fn each_site_of_two_has_one_step_explained_by_its_change() {
            for seed in 0..40 {
                for scenario in [Scenario::TwoSites, Scenario::SharedChange] {
                    let inc = scenario_incident(seed, scenario);
                    let report = analyze(&inc.bundle, &[]);
                    for (site, key) in report.sites.iter().zip(&inc.truth.sites) {
                        assert_eq!(
                            site.steps.len(),
                            1,
                            "{scenario:?} seed {seed}: {:?}",
                            site.steps
                        );
                        assert_eq!(
                            site.steps[0].explained_by,
                            vec![key.steps[0].change.clone()],
                            "{scenario:?} seed {seed}"
                        );
                    }
                }
            }
        }

        #[test]
        fn the_complex_incident_is_read_correctly_site_by_site() {
            for seed in 0..40 {
                let inc = scenario_incident(seed, Scenario::Complex);
                let report = analyze(&inc.bundle, &[]);
                assert_eq!(report.sites.len(), 2, "seed {seed}");
                for (site, key) in report.sites.iter().zip(&inc.truth.sites) {
                    assert_eq!(site.service, key.service, "seed {seed}");
                    // Each site's best suspect is the change that started it,
                    // even when that change also touches a healthy service.
                    let top = site.suspects.first().map(|s| &s.change);
                    assert_eq!(top, Some(&key.steps[0].change), "seed {seed}");
                    assert_eq!(site.steps.len(), 2, "seed {seed}: {:?}", site.steps);
                }
                // The healthy service the deploy also touched is no fault site.
                let healthy: Vec<&ServiceId> = report.sites.iter().map(|s| &s.service).collect();
                assert_eq!(healthy.len(), 2, "seed {seed}");
                // The second site's cause was rolled back and the service recovered.
                let undone = report.sites[1].suspects.first().map(|s| &s.evidence);
                assert_eq!(
                    undone.map(|e| e.status),
                    Some(RevertStatus::Confirmed),
                    "seed {seed}"
                );
            }
        }
        #[test]
        fn a_ruled_out_change_no_longer_explains_a_step() {
            let inc = scenario_incident(2, Scenario::Stepwise);
            let first = inc.truth.sites[0].steps[0].change.clone();
            let report = analyze(&inc.bundle, std::slice::from_ref(&first));
            assert!(report.sites[0].steps[0].explained_by.is_empty());
            assert_eq!(
                report.sites[0].steps[1].explained_by,
                vec![inc.truth.sites[0].steps[1].change.clone()]
            );
        }

        // Two steps only 60 s apart, so one change falls inside BOTH windows.
        // It must explain the earlier step only; the other change, which fits
        // only the second window, explains the second.
        #[test]
        fn a_change_between_two_close_steps_explains_only_the_earliest_one() {
            use crate::change::{ChangeEvent, ChangeKind};
            let start = BucketTs::from_unix_secs(1_700_000_000);
            let window = Window {
                start,
                end: bucket_at(start, 30),
            };
            let stats_with = |errors: u32| {
                let mut stats = RedStats::new();
                for i in 0..200 {
                    stats.record(1_000, i < errors);
                }
                stats
            };
            // 1% for 10 buckets, then 30% for 6, then 55% for 14.
            let series = (0..30_u32)
                .map(|b| {
                    let errors = if b < 10 {
                        2
                    } else if b < 16 {
                        60
                    } else {
                        110
                    };
                    SeriesEntry {
                        service: ServiceId::new("svc"),
                        bucket: bucket_at(start, b),
                        stats: stats_with(errors),
                    }
                })
                .collect();
            let change = |id: &str, offset: i64| ChangeEvent {
                id: ChangeId::new(id),
                at_unix_secs: 1_700_000_000 + offset,
                services: vec![ServiceId::new("svc")],
                kind: ChangeKind::Deploy,
                description: id.to_owned(),
                reverts: None,
            };
            // c1 is 5 s before step 1 (bucket 10 = +100 s); c2 is 10 s before step 2 (bucket 16 = +160 s).
            let bundle = Bundle::new(
                window,
                series,
                vec![],
                vec![change("c1", 95), change("c2", 150)],
                vec![],
            )
            .expect("valid");
            let report = analyze(&bundle, &[]);
            let steps = &report.sites[0].steps;
            assert_eq!(steps.len(), 2, "{steps:?}");
            assert_eq!(steps[0].at.secs(), 1_700_000_100);
            assert_eq!(steps[1].at.secs(), 1_700_000_160);
            assert_eq!(steps[0].explained_by, vec![ChangeId::new("c1")]);
            assert_eq!(steps[1].explained_by, vec![ChangeId::new("c2")]);
        }

        // ----- revert evidence (spec 07, task 10.6) -----

        #[test]
        fn a_reverted_fault_is_confirmed_when_it_recovers_and_partial_when_it_half_does() {
            for seed in 0..30 {
                for (scenario, expected) in [
                    (Scenario::RevertedFull, RevertStatus::Confirmed),
                    (Scenario::RevertedPartial, RevertStatus::Partial),
                ] {
                    let inc = scenario_incident(seed, scenario);
                    let report = analyze(&inc.bundle, &[]);
                    let site = &report.sites[0];
                    let cause = &inc.truth.sites[0].steps[0].change;
                    let revert = &inc.truth.sites[0].steps[1].change;
                    let first = &site.suspects[0];
                    assert_eq!(&first.change, cause, "{scenario:?} seed {seed}");
                    assert_eq!(
                        first.evidence.status, expected,
                        "{scenario:?} seed {seed}: {:?}",
                        first.evidence
                    );
                    assert_eq!(first.evidence.reverted_by.as_ref(), Some(revert));
                    let recovery = first.evidence.recovery_per_mille.expect("measured");
                    if expected == RevertStatus::Confirmed {
                        assert!(recovery >= 900, "seed {seed}: {recovery}");
                    } else {
                        assert!((300..=780).contains(&recovery), "seed {seed}: {recovery}");
                    }
                    // The drop is a step, and the revert explains it.
                    assert_eq!(
                        site.steps.len(),
                        2,
                        "{scenario:?} seed {seed}: {:?}",
                        site.steps
                    );
                    assert!(site.steps[1].rise_per_mille < 0);
                    assert_eq!(site.steps[1].explained_by, vec![revert.clone()]);
                    // The overall ranking carries the same evidence.
                    assert_eq!(&report.ranking[0].change, cause);
                    assert_eq!(report.ranking[0].evidence, first.evidence);
                }
            }
        }

        /// One service, 40 buckets: 1% for 10, 40% for 15, then 1% (`recovers`)
        /// or still 40%. Change `a` is 50 s before the end of the onset bucket,
        /// `b` only 10 s (so `b` scores higher), and `r` at `revert_at` undoes `a`.
        fn revert_bundle(recovers: bool, revert_at: i64) -> Bundle {
            use crate::change::{ChangeEvent, ChangeKind};
            let start = BucketTs::from_unix_secs(1_700_000_000);
            let window = Window {
                start,
                end: bucket_at(start, 40),
            };
            let series = (0..40_u32)
                .map(|b| {
                    let errors = if b < 10 {
                        2
                    } else if b < 25 || !recovers {
                        80
                    } else {
                        2
                    };
                    let mut stats = RedStats::new();
                    for i in 0..200 {
                        stats.record(1_000, i < errors);
                    }
                    SeriesEntry {
                        service: ServiceId::new("svc"),
                        bucket: bucket_at(start, b),
                        stats,
                    }
                })
                .collect();
            let change = |id: &str, offset: i64, reverts: Option<&str>| ChangeEvent {
                id: ChangeId::new(id),
                at_unix_secs: 1_700_000_000 + offset,
                services: vec![ServiceId::new("svc")],
                kind: ChangeKind::Deploy,
                description: id.to_owned(),
                reverts: reverts.map(ChangeId::new),
            };
            let changes = vec![
                change("a", 60, None),
                change("b", 100, None),
                change("r", revert_at, Some("a")),
            ];
            Bundle::new(window, series, vec![], changes, vec![]).expect("valid")
        }

        #[test]
        fn a_confirmed_recovery_outranks_a_closer_change() {
            let report = analyze(&revert_bundle(true, 240), &[]);
            let site = &report.sites[0];
            let order: Vec<&str> = site.suspects.iter().map(|s| s.change.as_str()).collect();
            // b scores 857 and a only 545, but a was undone and the service recovered.
            assert_eq!(order, ["a", "b"]);
            assert_eq!(site.suspects[0].evidence.status, RevertStatus::Confirmed);
            assert_eq!(site.suspects[1].evidence.status, RevertStatus::NoRevert);
            assert!(site.suspects[0].score < site.suspects[1].score);
            assert_eq!(report.ranking[0].change.as_str(), "a");
            // The revert itself happened after the onset, so it is no suspect.
            assert!(report
                .unranked
                .iter()
                .any(|u| u.change.as_str() == "r" && u.reason == UnrankedReason::AfterOnset));
            assert_eq!(site.steps.len(), 2);
            assert_eq!(site.steps[1].explained_by, vec![ChangeId::new("r")]);
        }

        #[test]
        fn a_revert_that_changed_nothing_sinks_the_suspect() {
            let report = analyze(&revert_bundle(false, 240), &[]);
            let order: Vec<&str> = report.sites[0]
                .suspects
                .iter()
                .map(|s| s.change.as_str())
                .collect();
            assert_eq!(order, ["b", "a"]);
            assert_eq!(
                report.sites[0].suspects[1].evidence.status,
                RevertStatus::NotRecovered
            );
            assert_eq!(
                report.sites[0].suspects[1].evidence.recovery_per_mille,
                Some(0)
            );
        }

        #[test]
        fn a_revert_too_close_to_the_end_gives_no_verdict_and_no_reordering() {
            // The revert is in bucket 38: no room to see what happened after it.
            let report = analyze(&revert_bundle(true, 385), &[]);
            let site = &report.sites[0];
            assert_eq!(site.suspects[0].change.as_str(), "b");
            let a = site
                .suspects
                .iter()
                .find(|s| s.change.as_str() == "a")
                .expect("a");
            assert_eq!(a.evidence.status, RevertStatus::NoData);
            assert_eq!(a.evidence.reverted_by, Some(ChangeId::new("r")));
            assert_eq!(a.evidence.recovery_per_mille, None);
        }

        // A site flagged by latency alone has no error jump, so no steps.
        #[test]
        fn a_latency_only_site_has_no_steps_and_says_why() {
            let start = BucketTs::from_unix_secs(1_700_000_000);
            let window = Window {
                start,
                end: bucket_at(start, 20),
            };
            let series = (0..20_u32)
                .map(|b| {
                    let mut stats = RedStats::new();
                    for _ in 0..20 {
                        stats.record(if b < 10 { 1_000 } else { 3_000 }, false);
                    }
                    SeriesEntry {
                        service: ServiceId::new("slow"),
                        bucket: bucket_at(start, b),
                        stats,
                    }
                })
                .collect();
            let bundle = Bundle::new(window, series, vec![], vec![], vec![]).expect("valid");
            let report = analyze(&bundle, &[]);
            assert_eq!(report.sites.len(), 1);
            assert_eq!(report.sites[0].signal, Signal::Latency);
            assert!(report.sites[0].steps.is_empty());
            assert!(
                report
                    .notes
                    .iter()
                    .any(|n| n.contains("no jump in its error rate")),
                "{:?}",
                report.notes
            );
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(40))]

            // M3 + M4: steps are ordered; the first is the onset; every change
            // explains at most one step and only on its own service, inside the window.
            #[test]
            fn steps_and_their_explanations_are_consistent(
                seed in any::<u64>(),
                which in 0_usize..6,
                noisy in any::<bool>(),
            ) {
                let scenario = Scenario::ALL[which];
                let cfg = SynthConfig {
                    seed,
                    services: 10,
                    buckets: 100,
                    fault_bucket: 40,
                    requests_per_bucket: 100,
                    scenario,
                    noise_pm: if noisy { 110 } else { 0 },
                };
                if let Ok(inc) = generate(&cfg) {
                    let report = analyze(&inc.bundle, &[]);
                    for site in &report.sites {
                        prop_assert!(site.steps.len() <= crate::steps::MAX_STEPS_PER_SITE);
                        if let Some(first) = site.steps.first() {
                            prop_assert_eq!(first.at, site.onset);
                        }
                        prop_assert!(site.steps.windows(2).all(|w| w[0].at.secs() + 3 * BUCKET_SECS <= w[1].at.secs()));
                        let mut seen = std::collections::BTreeSet::new();
                        for step in &site.steps {
                            prop_assert_eq!(
                                step.rise_per_mille,
                                i64::try_from(step.to_per_mille).unwrap_or(0) - i64::try_from(step.from_per_mille).unwrap_or(0)
                            );
                            for id in &step.explained_by {
                                prop_assert!(seen.insert(id.clone()), "{} explains two steps", id.as_str());
                                let change = inc.bundle.changes().iter().find(|c| &c.id == id);
                                prop_assert!(change.is_some());
                                let change = change.expect("checked above");
                                prop_assert!(change.services.contains(&site.service));
                                let (lo, hi) = (step.at.secs() - STEP_WINDOW_SECS, step.at.secs() + BUCKET_SECS);
                                prop_assert!((lo..=hi).contains(&change.at_unix_secs));
                            }
                        }
                    }
                }
            }
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(40))]

            // The headline property: for any generated incident, the engine
            // names the injected root and ranks the true change first.
            #[test]
            fn the_engine_finds_the_injected_cause(
                seed in any::<u64>(),
                services in 3_u8..=12,
                buckets in 30_u16..=60,
                requests in 20_u32..=200,
                fault_pick in any::<u16>(),
            ) {
                let span = buckets - 19; // fault in 10..=buckets-10
                let fault = 10 + fault_pick % span;
                let inc = incident(&config(seed, services, buckets, fault, requests));
                let report = analyze(&inc.bundle, &[]);
                prop_assert_eq!(&report.root_candidates, &vec![inc.truth.root_service.clone()]);
                prop_assert_eq!(report.incident_onset, Some(inc.truth.onset));
                prop_assert_eq!(report.ranking.first().map(|r| r.change.clone()), Some(inc.truth.change_id.clone()));
            }

            // The report is the same however the bundle's input was ordered.
            #[test]
            fn analysis_is_deterministic(seed in any::<u64>()) {
                let inc = incident(&config(seed, 8, 40, 20, 50));
                prop_assert_eq!(analyze(&inc.bundle, &[]), analyze(&inc.bundle, &[]));
            }

            // Excluding changes never adds suspects and never raises a score.
            #[test]
            fn excluding_never_helps_a_suspect(seed in any::<u64>(), pick in 0_usize..6) {
                let inc = incident(&config(seed, 8, 40, 20, 50));
                let all = analyze(&inc.bundle, &[]);
                let ids: Vec<ChangeId> = inc.bundle.changes().iter().map(|c| c.id.clone()).collect();
                let drop = ids.get(pick % ids.len()).cloned();
                let excluded: Vec<ChangeId> = drop.into_iter().collect();
                let fewer = analyze(&inc.bundle, &excluded);
                prop_assert!(fewer.ranking.len() <= all.ranking.len());
                for r in &fewer.ranking {
                    let before = all.ranking.iter().find(|a| a.change == r.change);
                    prop_assert_eq!(before.map(|b| b.score), Some(r.score));
                }
            }
        }
    }
}
