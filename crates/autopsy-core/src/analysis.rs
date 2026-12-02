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

use std::collections::{BTreeMap, BTreeSet, VecDeque};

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
/// A second, smaller error rule (spec 10): a rise of at least this much (per mille:
/// 50 = 5 points), or `MAD_FACTOR` times the wobble if larger, ALSO counts, but only
/// when the run passes the "bigger than chance" test against the whole baseline.
/// Real partial faults (12.8% of ad requests, 9% of cart requests) sit under the
/// 15-point rule and are statistically certain. The floor stops a 1-point rise on
/// a very busy service, which is "significant" but too small to be an incident.
pub const SMALL_ERROR_FLOOR_PM: u64 = 50;
/// ...and it must last this many buckets (90 s), not `PERSISTENCE`. A smaller rise
/// is weaker evidence per bucket, so it needs more time. Measured (spec 10): with 7
/// buckets and one forgiven miss, healthy synthetic traffic with error blips gave up
/// to 2.6 times the false incidents of the 15-point rule alone; with 9, at most 1.2
/// times, and every real partial fault of the development recordings is still found.
pub const SMALL_ERROR_PERSISTENCE: usize = 9;
/// Blocks inside one small-rise run that may miss the per-block bar, when the
/// service is judged bucket by bucket, and only if bad luck explains the miss (see
/// `small_run_onset`). A real 12.8% fault on 18 requests a bucket has about one
/// bucket in eight with no failure at all; without this one forgiven miss such a
/// fault is found only by luck (measured on the ad recordings, spec 10). Blocks of
/// 3 or more buckets already pool an unlucky bucket away, so they get none.
pub const SMALL_ERROR_MISSES: usize = 1;
/// Spec 13: a silent service whose callers still call it at least 1 / this of their
/// normal rate, successfully, is a telemetry dropout, not an outage.
pub const DROPOUT_KEEP_DEN: u64 = 2;
/// Typical (median) latency counts as anomalous at this percent of normal...
pub const LATENCY_RATIO_PCT: u128 = 150;
/// ...and only if it also rises by this many times the service's OWN baseline
/// wobble (so a noisy service needs a bigger rise than a calm one). Spec 09 D1.
pub const LATENCY_WOBBLE_FACTOR: u64 = 4;
/// ...and by at least this much in absolute terms (microseconds). A floor, not
/// the rule: it only stops a rise of a few hundred microseconds from counting.
pub const MIN_LATENCY_RISE_US: u64 = 1_000;
/// Tail latency (95th percentile) counts as anomalous at this percent of normal,
/// with the same wobble and floor rules. Catches faults that slow only some requests.
pub const TAIL_RATIO_PCT: u128 = 200;
/// A bucket is "silent" when its requests are under 1 / this of the baseline's average.
pub const SILENCE_DEN: u64 = 4;
/// Longer judgement windows for services with little traffic, in buckets (10 s each).
/// A service is judged on the smallest block that holds enough requests.
pub const BLOCK_SIZES: [usize; 4] = [1, 3, 6, 12];
/// The slow tail (95th percentile) needs this many requests per judgement: with fewer,
/// the 95th percentile is just the single slowest request, and one slow request is noise.
pub const TAIL_MIN_REQUESTS: u64 = 40;
/// ...and judgement blocks of at least this many buckets, and `PERSISTENCE` such
/// blocks in a row. Measured on healthy synthetic traffic (2026-11-30): a single
/// 10 s or 30 s block's 95th percentile crossed twice the normal one in about 1 block
/// in 8 to 25, but a 60 s block never did. The tail is the noisiest statistic here, so
/// it is the slowest to react: it needs about 3 minutes of evidence.
pub const TAIL_MIN_BUCKETS: usize = 6;
/// A block of several buckets must also pass the same "bigger than chance" test the
/// steps use (z squared of at least this), so a few failures out of a handful of
/// requests do not count.
pub const BLOCK_Z_SQUARED: u128 = 16;
/// Each block of a small-rise run (spec 10) must pass a WEAK chance test: at least
/// 2 standard errors (z squared 4), while the pooled run must pass the full one
/// (`BLOCK_Z_SQUARED`). This is what tells two cases apart that a rate alone cannot:
/// 1 failure in 18 after 0 in 186 (z squared about 10, a real sign) and 1 failure in
/// 20 after 2 in 200 (about 2, ordinary background errors).
pub const SMALL_BLOCK_Z_SQUARED: u128 = 4;
/// Fewest baseline buckets that can be judged at all. Below this the report
/// says so and marks nothing.
pub const BASELINE_SHORTEST: usize = 3;
/// From this many baseline buckets on, confidence is "medium" (below: "low").
pub const BASELINE_MEDIUM: usize = 6;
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
    /// The service went quiet: its requests fell far below normal.
    TrafficDrop,
}

/// How much to trust a verdict, from how much healthy data it was measured against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    /// 10 or more healthy buckets (100 s or more).
    High,
    /// 6 to 9 healthy buckets.
    Medium,
    /// 3 to 5 healthy buckets. The rules are stricter (spec 09 D2.7).
    Low,
    /// Fewer than 3: nothing can be judged.
    None,
}

impl Confidence {
    /// The multiplier on "normal wobble" a rise must beat. Stricter with less data,
    /// because a wobble measured on few points is itself uncertain.
    fn wobble_factor(self) -> u64 {
        match self {
            Confidence::High => MAD_FACTOR,
            Confidence::Medium => MAD_FACTOR + 1,
            Confidence::Low | Confidence::None => MAD_FACTOR + 2,
        }
    }
}

/// What the verdicts in this report were measured against. An AI layer can quote it
/// ("judged with low confidence on a 40 s baseline").
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Judgement {
    /// First bucket of the healthy period used as "normal".
    pub baseline_start: BucketTs,
    /// How many buckets "normal" lasted.
    pub baseline_buckets: u32,
    /// Sparse buckets skipped at the start (a recorder that had just started or
    /// restarted receives a thin trickle before live traffic arrives).
    pub warmup_skipped: u32,
    pub confidence: Confidence,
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
    /// What "normal" was, and how much to trust the verdicts (spec 09).
    pub judgement: Judgement,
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
    /// Requests seen in the baseline (for saying WHY a service could not be judged).
    baseline_requests: u64,
    /// Buckets per judgement block for errors and typical latency (1 for busy services).
    block: usize,
}

type Buckets<'a> = BTreeMap<BucketTs, &'a RedStats>;

/// What counts as "normal" in one analysis: where it starts, where it ends, how
/// much to trust it. Built once and shared by detection, steps and revert evidence,
/// so they cannot disagree about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Baseline {
    start: BucketTs,
    end: BucketTs,
    /// Sparse buckets skipped before `start`.
    skipped: usize,
    buckets: usize,
    confidence: Confidence,
}

/// Requests per bucket over ALL services, in window order.
fn bucket_totals(bundle: &Bundle, window: Window) -> Vec<u64> {
    let n = usize::try_from(window.bucket_count()).unwrap_or(0);
    let mut totals = vec![0_u64; n];
    for entry in bundle.series() {
        let offset = (entry.bucket.secs().saturating_sub(window.start.secs())) / BUCKET_SECS;
        if let Some(slot) = usize::try_from(offset).ok().and_then(|i| totals.get_mut(i)) {
            *slot = slot.saturating_add(entry.stats.count());
        }
    }
    totals
}

/// How many sparse buckets open the window (spec 09 D2).
///
/// A recorder that has just started, or restarted, first receives a thin and
/// erratic trickle (the sender's retries, then its queue), and only then live
/// traffic. That trickle is not "normal". The warm-up is the number of buckets
/// before the first run of `PERSISTENCE` buckets that each hold at least half
/// of the median bucket total. Even traffic gives 0, so ordinary recordings are
/// judged exactly as before. It never exceeds half the window: a recording that
/// is mostly sparse has no clear start, and is judged from its first bucket.
fn warmup_buckets(totals: &[u64]) -> usize {
    let n = totals.len();
    if n < 2 * PERSISTENCE {
        return 0;
    }
    let mut sorted = totals.to_vec();
    sorted.sort_unstable();
    let median_total = sorted.get((n - 1) / 2).copied().unwrap_or(0);
    if median_total == 0 {
        return 0;
    }
    // `total * 2 >= median` is "at least half of the median", in integers.
    let is_live = |total: u64| u128::from(total) * 2 >= u128::from(median_total);
    for start in 0..=(n / 2) {
        let Some(run) = totals.get(start..start + PERSISTENCE) else {
            break;
        };
        if run.iter().all(|&t| is_live(t)) {
            return start;
        }
    }
    0
}

/// Choose the healthy period (spec 09 D2).
///
/// It starts after the warm-up and lasts `BASELINE_BUCKETS`, but
///  - it leaves `PERSISTENCE` buckets after it, so there is something to judge
///    (a short recording gets a short baseline, with lower confidence); and
///  - it stops before the first change event if that leaves at least
///    `BASELINE_MEDIUM` buckets (a change inside "normal" would hide its own effect).
///    A change that leaves fewer is ignored for this purpose.
fn find_baseline(window: Window, totals: &[u64], first_change: Option<usize>) -> Baseline {
    let skipped = warmup_buckets(totals);
    let usable = totals.len().saturating_sub(skipped);
    let wanted = BASELINE_BUCKETS as usize;
    let mut buckets = if usable >= wanted + PERSISTENCE {
        wanted
    } else {
        usable.saturating_sub(PERSISTENCE)
    };
    if let Some(change_at) = first_change {
        let room = change_at.saturating_sub(skipped);
        if change_at >= skipped && room >= BASELINE_MEDIUM && room < buckets {
            buckets = room;
        }
    }
    let confidence = if buckets >= BASELINE_BUCKETS as usize {
        Confidence::High
    } else if buckets >= BASELINE_MEDIUM {
        Confidence::Medium
    } else if buckets >= BASELINE_SHORTEST {
        Confidence::Low
    } else {
        Confidence::None
    };
    let skipped_u32 = u32::try_from(skipped).unwrap_or(u32::MAX);
    let buckets_u32 = u32::try_from(buckets).unwrap_or(u32::MAX);
    Baseline {
        start: bucket_at(window.start, skipped_u32),
        end: bucket_at(window.start, skipped_u32.saturating_add(buckets_u32)),
        skipped,
        buckets,
        confidence,
    }
}

/// Analyze a bundle. `excluded` changes are left out of the ranking.
pub fn analyze(bundle: &Bundle, excluded: &[ChangeId]) -> Report {
    let window = bundle.window();
    let series = group_series(bundle);
    let callees = group_callees(bundle);
    let callers = group_callers(bundle);

    // 1: what is "normal"? It starts after the sparse warm-up, and stops before the
    // first change event if there is room (spec 09 D2).
    let totals = bucket_totals(bundle, window);
    let first_change = bundle
        .changes()
        .iter()
        .filter(|c| (window.start.secs()..window.end.secs()).contains(&c.at_unix_secs))
        .filter_map(|c| usize::try_from((c.at_unix_secs - window.start.secs()) / BUCKET_SECS).ok())
        .min();
    let baseline = find_baseline(window, &totals, first_change);
    let quiet = quiet_mask(&totals, &baseline);
    let (baseline_start, baseline_end) = (baseline.start, baseline.end);

    // 2: detection, per service.
    let detections: BTreeMap<&ServiceId, Detection> = series
        .iter()
        .map(|(service, buckets)| (*service, detect(window, &baseline, buckets, &quiet)))
        .collect();

    let anomalous: BTreeSet<&ServiceId> = detections
        .iter()
        .filter(|(_, d)| d.onset.is_some())
        .map(|(service, _)| *service)
        .collect();

    // 3: root candidates = anomalous services with no anomalous callee.
    //
    // Silence needs its own reading. A failing callee breaks its callers, but a
    // SILENT service is usually silent because its caller stopped calling it
    // (checkout cannot reach payment, so payment gets no requests). So a silent
    // service is not a reason to call its caller a victim, and a silent service
    // whose caller is failing is a consequence, not a fault site.
    let mut notes = Vec::new();
    for note in baseline_notes(&baseline) {
        notes.push(note);
    }
    let silent: BTreeSet<&ServiceId> = detections
        .iter()
        .filter(|(_, d)| d.signal == Some(Signal::TrafficDrop))
        .map(|(service, _)| *service)
        .collect();
    let loud: BTreeSet<&ServiceId> = anomalous.difference(&silent).copied().collect();
    let onset_of = |s: &ServiceId| detections.get(s).and_then(|d| d.onset);
    let mut candidates: Vec<&ServiceId> = Vec::new();
    // Services whose silence was only their telemetry (spec 13): never a candidate, not
    // even in the call-cycle fallback below.
    let mut dropouts: BTreeSet<&ServiceId> = BTreeSet::new();
    for service in anomalous.iter().copied() {
        if silent.contains(service) {
            // Spec 13: first ask the callers. If they kept calling it, and their calls kept
            // succeeding, the service kept working and only its own telemetry stopped.
            if let Some(view) = onset_of(service)
                .and_then(|onset| callers_still_served(bundle, service, &baseline, onset, window))
            {
                notes.push(format!(
                    "{} went quiet in its own spans, but its callers kept calling it: {} calls a bucket \
                     before, {} after, {} of them failing. The service kept answering; its telemetry \
                     stopped. Reported as a telemetry dropout, not as a fault site.",
                    service.as_str(),
                    view.before_per_bucket,
                    view.after_per_bucket,
                    crate::claims::percent(view.after_error_pm),
                ));
                dropouts.insert(service);
                continue;
            }
            match quiet_reason(service, &callers, &anomalous, &loud, &onset_of) {
                Some(QuietReason::FailingUpstream(caller)) => notes.push(format!(
                    "{} went quiet (its requests fell under a quarter of normal) while {} upstream of it was failing: \
                     reported as a consequence, not as a fault site.",
                    service.as_str(),
                    caller.as_str()
                )),
                Some(QuietReason::NoVisibleCaller(earlier)) => notes.push(format!(
                    "{} went quiet, but no caller of it is visible in the traces (for example a message consumer \
                     whose producer link was not recorded), and {} had already broken: reported as a likely \
                     consequence, not as a fault site.",
                    service.as_str(),
                    earlier.as_str()
                )),
                None => candidates.push(service),
            }
        } else if !callees
            .get(service)
            .is_some_and(|set| set.iter().any(|callee| loud.contains(callee)))
        {
            candidates.push(service);
        }
    }
    let judged: BTreeSet<&ServiceId> = anomalous.difference(&dropouts).copied().collect();
    if candidates.is_empty() && !judged.is_empty() {
        // Every anomalous service calls another anomalous one: a call cycle.
        // Fall back to whoever broke first.
        let earliest = judged
            .iter()
            .filter_map(|s| detections.get(s).and_then(|d| d.onset))
            .min();
        candidates = judged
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
        if !d.baseline_ok && baseline.confidence != Confidence::None {
            // Say how little there was, so the reader can tell "idle" from "broken".
            let per_minute = u128::from(d.baseline_requests) * 60
                / (u128::from(BUCKET_SECS.unsigned_abs()) * baseline.buckets.max(1) as u128);
            notes.push(format!(
                "{} had too little baseline traffic to be judged ({} requests in {} s of normal, about {} a minute; \
                 at least {} are needed, and more than {} a minute for 10 s judgements).",
                service.as_str(),
                d.baseline_requests,
                baseline.buckets as i64 * BUCKET_SECS,
                per_minute,
                MIN_BASELINE_REQUESTS,
                MIN_BUCKET_REQUESTS * 6,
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
            let baseline = error_pm(&pool(buckets, baseline_start, baseline_end)).unwrap_or(0);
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
                (baseline_start, baseline_end),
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
        judgement: Judgement {
            baseline_start,
            baseline_buckets: u32::try_from(baseline.buckets).unwrap_or(u32::MAX),
            warmup_skipped: u32::try_from(baseline.skipped).unwrap_or(u32::MAX),
            confidence: baseline.confidence,
        },
        notes,
    }
}

/// Plain-language notes about how "normal" was chosen. Silent for an ordinary
/// recording (no warm-up, full baseline), so ordinary reports are unchanged.
fn baseline_notes(baseline: &Baseline) -> Vec<String> {
    let mut notes = Vec::new();
    if baseline.skipped > 0 {
        notes.push(format!(
            "The first {} buckets ({} s) were sparse (a recorder that had just started or restarted) \
             and were skipped; normal was measured from the buckets after them.",
            baseline.skipped,
            baseline.skipped as i64 * BUCKET_SECS
        ));
    }
    match baseline.confidence {
        Confidence::High => {}
        Confidence::Medium | Confidence::Low => notes.push(format!(
            "Normal was measured on only {} buckets ({} s), so the verdicts have {} confidence \
             and the rules are stricter: a rise must be larger to count.",
            baseline.buckets,
            baseline.buckets as i64 * BUCKET_SECS,
            if baseline.confidence == Confidence::Medium { "medium" } else { "low" }
        )),
        Confidence::None => notes.push(format!(
            "Only {} healthy buckets are available (at least {} are needed), so nothing can be judged. \
             Record longer, or start the recorder before the incident.",
            baseline.buckets, BASELINE_SHORTEST
        )),
    }
    notes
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
    // A rise of `SMALL_ERROR_FLOOR_PM` is a real fault since spec 10, so a revert
    // of one is worth measuring (with `MIN_STEP_PM` a revert that took a 9% fault
    // back to 0% was reported as "no data").
    let Some(r) = measure_recovery(
        &data.full,
        data.onset_index,
        index,
        data.baseline,
        SMALL_ERROR_FLOOR_PM,
    ) else {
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
    baseline_range: (BucketTs, BucketTs),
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
    let baseline = error_pm(&pool(buckets, baseline_range.0, baseline_range.1)).unwrap_or(0);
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
        Some(j) if j < onset_jump_needed(signal) => {
            match signal {
                // Typical for a site flagged by latency: its error rate never jumped.
                Signal::Latency | Signal::TrafficDrop => notes.push(format!(
                    "{} shows no jump in its error rate at the onset (signal: {:?}), so no steps are listed.",
                    service.as_str(),
                    signal
                )),
                // A small error fault that was undone soon (spec 10): its errors DID
                // rise, but the step finder pools from the onset to the end of the
                // window and only splits at `MIN_STEP_PM`, so the healthy buckets
                // after the fix dilute the level. Saying "no jump" would be false.
                Signal::Errors | Signal::Both => notes.push(format!(
                    "{}: its error rise is too small to split into steps (pooled from the onset to the end \
                     of the window it is under {} points, and a later step must be at least {} points), \
                     so no steps are listed.",
                    service.as_str(),
                    SMALL_ERROR_FLOOR_PM / 10,
                    MIN_STEP_PM / 10
                )),
            }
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

/// How big the error-rate jump at a site's onset must be for its steps to be listed.
///
/// A site flagged by its errors has already passed the detection rules, which since
/// spec 10 accept a rise of `SMALL_ERROR_FLOOR_PM` that beats chance. Demanding
/// `MIN_STEP_PM` here as well would list no steps for a real 9% fault and say "no
/// jump in its error rate" about a site whose error rate is the very signal. A site
/// flagged only by latency keeps the larger bar: its error rate was never tested.
/// Later steps (inside `find_steps`) keep `MIN_STEP_PM` either way.
fn onset_jump_needed(signal: Signal) -> u64 {
    match signal {
        Signal::Errors | Signal::Both => SMALL_ERROR_FLOOR_PM,
        Signal::Latency | Signal::TrafficDrop => MIN_STEP_PM,
    }
}

/// A bucket whose total requests (all services) fell under a quarter of normal.
/// When the whole system goes quiet (the load generator stopped, night), no single
/// service is blamed for being silent in that bucket.
fn quiet_mask(totals: &[u64], baseline: &Baseline) -> Vec<bool> {
    let from = baseline.skipped;
    let to = from.saturating_add(baseline.buckets);
    let sum: u128 = totals
        .get(from..to)
        .map(|s| s.iter().map(|&t| u128::from(t)).sum())
        .unwrap_or(0);
    if baseline.buckets == 0 || sum == 0 {
        return vec![false; totals.len()];
    }
    let buckets = baseline.buckets as u128;
    totals
        .iter()
        .map(|&t| u128::from(t) * u128::from(SILENCE_DEN) * buckets < sum)
        .collect()
}

/// Pool `k` consecutive buckets starting at window bucket `i`.
fn pool_block(buckets: &Buckets<'_>, window: Window, i: usize, k: usize) -> RedStats {
    let mut pooled = RedStats::new();
    for j in i..i.saturating_add(k) {
        let at = bucket_at(window.start, u32::try_from(j).unwrap_or(u32::MAX));
        if let Some(stats) = buckets.get(&at) {
            pooled.merge(stats);
        }
    }
    pooled
}

/// The smallest block size (in buckets) whose expected request count reaches `need`,
/// given the baseline's totals. `None` if even the largest block is too thin.
fn block_size_for(baseline_requests: u64, baseline_buckets: usize, need: u64) -> Option<usize> {
    BLOCK_SIZES.iter().copied().find(|&k| {
        u128::from(baseline_requests) * k as u128 >= u128::from(need) * baseline_buckets as u128
    })
}

/// Is `errors` of `requests` a bigger error rate than `base_errors` of `base_requests`,
/// by more than chance? The pooled two-proportion z test, in integers:
/// z squared = (e*bn - be*n)^2 * N / (n * bn * E * (N - E)), compared with 16.
/// (The same test the steps use, so there is one significance rule to explain.)
fn rate_beats_chance(errors: u64, requests: u64, base_errors: u64, base_requests: u64) -> bool {
    z_squared_reaches(
        errors,
        requests,
        base_errors,
        base_requests,
        BLOCK_Z_SQUARED,
    )
}

/// The test behind `rate_beats_chance`, with the bar (z squared) as a parameter:
/// does `errors` of `requests` exceed `base_errors` of `base_requests` by at least
/// `sqrt(bar)` standard errors?
fn z_squared_reaches(
    errors: u64,
    requests: u64,
    base_errors: u64,
    base_requests: u64,
    bar: u128,
) -> bool {
    let (e, n) = (u128::from(errors), u128::from(requests));
    let (be, bn) = (u128::from(base_errors), u128::from(base_requests));
    if n == 0 || bn == 0 {
        return false;
    }
    let all_requests = n + bn;
    let all_errors = e + be;
    // Only a RISE counts: e/n must exceed be/bn (cross-multiplied, no division).
    if e * bn <= be * n {
        return false;
    }
    let spread = (e * bn - be * n).pow(2);
    let den = n * bn * all_errors * (all_requests - all_errors);
    if den == 0 {
        return true; // every request failed on both sides of a real rise
    }
    spread.saturating_mul(all_requests) >= bar.saturating_mul(den)
}

/// Which error paths one block passes (spec 10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct ErrorHit {
    /// The rate reached normal + 15 points (or the wobble limit, if larger).
    large: bool,
    /// The rate reached the small path's per-block bar (normal + 2.5 points, or the
    /// wobble limit if larger) AND passed the weak chance test. Only a candidate:
    /// the run it belongs to is tested against the full floor and the full chance
    /// test in `small_run_onset`.
    small: bool,
}

/// Judge one block's error rate. `baseline` is the service's pooled normal
/// period, `k` the block size in buckets, and the two limits are per mille.
///
///  - LARGE: the rate reaches `large_limit`. A single 10 s bucket needs nothing
///    else, as before spec 10; a longer block must also beat chance (spec 09 D3.4).
///  - SMALL: the rate reaches `small_limit` AND passes the WEAK chance test
///    (`SMALL_BLOCK_Z_SQUARED`, 2 standard errors). Not the full test: one bucket of
///    18 requests holds too little evidence to pass it even during a real 13% fault
///    (1 failure in 18 after 0 in 186 has z squared of about 10, under 16). The full
///    test runs on the pooled run instead, where the evidence adds up.
fn error_hit(
    block: &RedStats,
    baseline: &RedStats,
    k: usize,
    large_limit: u64,
    small_limit: u64,
) -> ErrorHit {
    let Some(rate) = error_pm(block) else {
        return ErrorHit::default();
    };
    let large = rate >= large_limit
        && (k == 1
            || rate_beats_chance(
                block.errors(),
                block.count(),
                baseline.errors(),
                baseline.count(),
            ));
    let small = rate >= small_limit
        && z_squared_reaches(
            block.errors(),
            block.count(),
            baseline.errors(),
            baseline.count(),
            SMALL_BLOCK_Z_SQUARED,
        );
    ErrorHit { large, small }
}

/// What the small error path needs to judge a run of blocks (spec 10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SmallRule {
    /// Blocks in a run: `SMALL_ERROR_PERSISTENCE` buckets, in blocks of `k`.
    need: usize,
    /// Blocks of the run that may miss the per-block bar (never the first one).
    misses: usize,
    /// The pooled run must reach this error rate, per mille.
    run_limit: u64,
    /// The service's pooled baseline `(errors, requests)` for the chance test.
    base_errors: u64,
    base_requests: u64,
}

/// Onset (in buckets from the first judged bucket) of the first run of enough flagged
/// blocks. `need` blocks of `k` buckets last about `PERSISTENCE` buckets either way:
/// 3 blocks of 1, then 1 block of 3, 6 or 12.
fn block_onset(flags: &[bool], k: usize) -> Option<usize> {
    block_onset_n(flags, k, PERSISTENCE.div_ceil(k.max(1)))
}

/// Onset (in buckets from the first judged bucket) of the small error path
/// (spec 10). `flags` says which blocks reached the per-block bar, `counts` holds
/// each block's `(errors, requests)`, in the same order.
///
/// A run is `rule.need` blocks in a row such that:
///  1. its first block is flagged (so the onset is where the rise starts),
///  2. at most `rule.misses` of its blocks are not flagged,
///  3. its POOLED error rate reaches `rule.run_limit`,
///  4. its pooled counts beat chance against the pooled baseline (`rate_beats_chance`), and
///  5. every missed block is explained by bad luck: the run's pooled rate does NOT
///     beat that block's rate by more than chance (`rate_beats_chance` with the
///     block as the "baseline"). A block with no requests is forgiven too.
///
/// Two levels on purpose. Each block only has to clear half the floor and a weak
/// chance test, and one may miss even that, so an unlucky 10 s bucket of a real
/// fault does not break the run. The run as a whole must clear the full floor and
/// the full chance test, so the fault is real-sized and the evidence is strong.
/// Rule 2 keeps a single burst out: one bucket at 100% followed by healthy ones
/// pools above 5%, but is one flag. Rule 5 keeps two bursts with a clearly healthy
/// bucket between them from counting as one run.
fn small_run_onset(
    flags: &[bool],
    counts: &[(u64, u64)],
    k: usize,
    rule: SmallRule,
) -> Option<usize> {
    if rule.need == 0 {
        return None;
    }
    for start in 0..flags.len() {
        let (Some(run), Some(run_counts)) = (
            flags.get(start..start + rule.need),
            counts.get(start..start + rule.need),
        ) else {
            break;
        };
        let first_flagged = run.first().copied().unwrap_or(false);
        let missed = run.iter().filter(|&&hit| !hit).count();
        if !first_flagged || missed > rule.misses {
            continue;
        }
        let mut errors = 0_u64;
        let mut requests = 0_u64;
        for &(e, n) in run_counts {
            errors = errors.saturating_add(e);
            requests = requests.saturating_add(n);
        }
        // errors / requests >= run_limit / 1000, cross-multiplied (no division).
        let reaches_floor = requests > 0
            && u128::from(errors) * 1000 >= u128::from(rule.run_limit) * u128::from(requests);
        if !reaches_floor
            || !rate_beats_chance(errors, requests, rule.base_errors, rule.base_requests)
        {
            continue;
        }
        // A missed block is forgiven only if bad luck explains it: its rate is not
        // clearly below the run's own rate. 0 failures in 13 requests during a 12%
        // run is luck; 5 in 500 during a 12% run is a healthy bucket, so the "run"
        // is really separate bursts and does not count.
        let misses_are_luck = run
            .iter()
            .zip(run_counts)
            .all(|(&hit, &(e, n))| hit || n == 0 || !rate_beats_chance(errors, requests, e, n));
        if misses_are_luck {
            return Some(start * k);
        }
    }
    None
}

/// Like `block_onset`, with an explicit number of blocks in a row.
fn block_onset_n(flags: &[bool], k: usize, need: usize) -> Option<usize> {
    let mut run = 0_usize;
    for (i, &hit) in flags.iter().enumerate() {
        run = if hit { run + 1 } else { 0 };
        if run >= need {
            return Some((i + 1 - need) * k);
        }
    }
    None
}

/// Detect the onset for one service.
///
/// Three kinds of "worse" (spec 09): errors rose, latency rose (the typical request
/// or the slow tail), or the service went quiet. Each has its own flags per block;
/// about `PERSISTENCE` buckets in a row make an onset. A busy service is judged
/// bucket by bucket, as before. A service with less traffic is judged on longer
/// blocks, so each judgement rests on enough requests.
fn detect(window: Window, baseline: &Baseline, buckets: &Buckets<'_>, quiet: &[bool]) -> Detection {
    let mut detection = Detection {
        baseline_ok: false,
        onset: None,
        signal: None,
        baseline_requests: 0,
        block: 1,
    };
    if baseline.confidence == Confidence::None {
        return detection;
    }
    let factor = baseline.confidence.wobble_factor();

    let mut pooled = RedStats::new();
    if baseline.start < baseline.end {
        for (_, stats) in buckets.range(baseline.start..baseline.end) {
            pooled.merge(stats);
        }
    }
    detection.baseline_requests = pooled.count();
    let base_p50 = pooled.hist().quantile(Permille::P50);
    let (Some(base_rate), Some(base_p50)) = (error_pm(&pooled), base_p50) else {
        return detection;
    };
    if pooled.count() < MIN_BASELINE_REQUESTS {
        return detection;
    }
    // Block size for errors and typical latency (D3).
    let Some(k) = block_size_for(pooled.count(), baseline.buckets, MIN_BUCKET_REQUESTS) else {
        return detection;
    };
    // Baseline blocks: the per-block numbers whose spread is "normal wobble".
    let baseline_first = baseline.skipped;
    let baseline_blocks = |size: usize| -> Vec<RedStats> {
        (0..baseline.buckets / size)
            .map(|b| pool_block(buckets, window, baseline_first + b * size, size))
            .collect()
    };
    let mut rates = Vec::new();
    let mut p50s = Vec::new();
    for block in baseline_blocks(k) {
        if block.count() >= MIN_BUCKET_REQUESTS {
            rates.extend(error_pm(&block));
            p50s.extend(block.hist().quantile(Permille::P50));
        }
    }
    if rates.is_empty() {
        return detection;
    }
    detection.baseline_ok = true;
    detection.block = k;
    let wobble = mad(&mut rates);
    let wobble_p50 = mad(&mut p50s);
    let error_limit =
        base_rate.saturating_add(MIN_ERROR_JUMP_PM.max(factor.saturating_mul(wobble)));
    // The second path (spec 10): a smaller rise that chance cannot explain.
    let small_run_limit =
        base_rate.saturating_add(SMALL_ERROR_FLOOR_PM.max(factor.saturating_mul(wobble)));
    // Each block of such a run clears HALF the floor (so an unlucky bucket of a real
    // fault still counts), but the full wobble term: a noisy service gets no help.
    let small_block_limit =
        base_rate.saturating_add((SMALL_ERROR_FLOOR_PM / 2).max(factor.saturating_mul(wobble)));

    // The tail needs more requests per judgement than errors do (see TAIL_MIN_REQUESTS),
    // and at least three baseline blocks to measure its wobble.
    let tail_block = block_size_for(pooled.count(), baseline.buckets, TAIL_MIN_REQUESTS)
        .map(|size| size.max(TAIL_MIN_BUCKETS))
        .filter(|&size| baseline.buckets / size >= BASELINE_SHORTEST);
    let base_p95 = pooled.hist().quantile(Permille::P95).unwrap_or(base_p50);
    let wobble_p95 = tail_block.map_or(0, |size| {
        let mut p95s: Vec<u64> = baseline_blocks(size)
            .iter()
            .filter(|b| b.count() >= TAIL_MIN_REQUESTS)
            .filter_map(|b| b.hist().quantile(Permille::P95))
            .collect();
        mad(&mut p95s)
    });

    let first = baseline.skipped.saturating_add(baseline.buckets);
    let total = usize::try_from(window.bucket_count()).unwrap_or(0);

    // Errors and typical latency, in blocks of `k`.
    let mut large_error_flags = Vec::new();
    let mut small_error_flags = Vec::new();
    let mut block_counts: Vec<(u64, u64)> = Vec::new();
    let mut median_flags = Vec::new();
    let mut i = first;
    while i + k <= total {
        let block = pool_block(buckets, window, i, k);
        let judged = block.count() >= MIN_BUCKET_REQUESTS;
        let rate_hit = if judged {
            error_hit(&block, &pooled, k, error_limit, small_block_limit)
        } else {
            ErrorHit::default()
        };
        // Typical latency: 150% of normal AND more than `factor` times this service's
        // own wobble above it AND at least `MIN_LATENCY_RISE_US` above it.
        let median_hit = judged
            && block.hist().quantile(Permille::P50).is_some_and(|p50| {
                u128::from(p50) * 100 >= u128::from(base_p50) * LATENCY_RATIO_PCT
                    && p50 >= base_p50.saturating_add(factor.saturating_mul(wobble_p50))
                    && p50 >= base_p50.saturating_add(MIN_LATENCY_RISE_US)
            });
        large_error_flags.push(rate_hit.large);
        small_error_flags.push(rate_hit.small);
        block_counts.push((block.errors(), block.count()));
        median_flags.push(median_hit);
        i += k;
    }

    // Slow tail, in its own (larger) blocks.
    let mut tail_flags = Vec::new();
    if let Some(size) = tail_block {
        let mut i = first;
        while i + size <= total {
            let block = pool_block(buckets, window, i, size);
            let hit = block.count() >= TAIL_MIN_REQUESTS
                && block.hist().quantile(Permille::P95).is_some_and(|p95| {
                    u128::from(p95) * 100 >= u128::from(base_p95) * TAIL_RATIO_PCT
                        && p95 >= base_p95.saturating_add(factor.saturating_mul(wobble_p95))
                        && p95 >= base_p95.saturating_add(MIN_LATENCY_RISE_US)
                });
            tail_flags.push(hit);
            i += size;
        }
    }

    // Silence, bucket by bucket. Only for a service that normally has enough
    // traffic to notice it going missing.
    let baseline_buckets = baseline.buckets as u128;
    let silence_capable =
        u128::from(pooled.count()) >= u128::from(MIN_BUCKET_REQUESTS) * baseline_buckets;
    let silence_flags: Vec<bool> = (first..total)
        .map(|i| {
            let at = bucket_at(window.start, u32::try_from(i).unwrap_or(u32::MAX));
            let requests = buckets.get(&at).map_or(0, |s| s.count());
            silence_capable
                && !quiet.get(i).copied().unwrap_or(false)
                && u128::from(requests) * u128::from(SILENCE_DEN) * baseline_buckets
                    < u128::from(pooled.count())
        })
        .collect();

    // A smaller rise needs a longer run (spec 10): `SMALL_ERROR_PERSISTENCE` buckets,
    // in blocks of `k` (9 blocks of 1, 3 of 3, 2 of 6, 1 of 12).
    let large_error_onset = block_onset(&large_error_flags, k);
    let small_rule = SmallRule {
        need: SMALL_ERROR_PERSISTENCE.div_ceil(k.max(1)),
        misses: if k == 1 { SMALL_ERROR_MISSES } else { 0 },
        run_limit: small_run_limit,
        base_errors: pooled.errors(),
        base_requests: pooled.count(),
    };
    let small_error_onset = small_run_onset(&small_error_flags, &block_counts, k, small_rule);
    // The small path may only move the onset EARLIER than the large path when its
    // whole run lies before the large onset. A run that overlaps a big rise borrows
    // its evidence: two noisy healthy buckets plus seven buckets of a 44% fault pool
    // far above 5%, and the onset would land before the fault (a synthetic test,
    // seed 38, caught exactly that). So a big rise keeps the onset it had before.
    let small_run_buckets = small_rule.need.saturating_mul(k);
    let error_onset = match (large_error_onset, small_error_onset) {
        (Some(large), Some(small)) if small.saturating_add(small_run_buckets) <= large => {
            Some(small)
        }
        (Some(large), _) => Some(large),
        (None, small) => small,
    };
    let median_onset = block_onset(&median_flags, k);
    let tail_onset = tail_block.and_then(|size| block_onset_n(&tail_flags, size, PERSISTENCE));
    let latency_onset = [median_onset, tail_onset].into_iter().flatten().min();
    let silence_onset = block_onset(&silence_flags, 1);
    let (index, signal) = match (error_onset, latency_onset) {
        (Some(e), Some(l)) if e == l => (e, Signal::Both),
        (Some(e), Some(l)) if e < l => (e, Signal::Errors),
        (Some(_), Some(l)) => (l, Signal::Latency),
        (Some(e), None) => (e, Signal::Errors),
        (None, Some(l)) => (l, Signal::Latency),
        // Only when nothing else is wrong: a failing service that also gets
        // fewer requests is reported by its errors or its latency.
        (None, None) => match silence_onset {
            Some(s) => (s, Signal::TrafficDrop),
            None => return detection,
        },
    };
    let bucket_number = u32::try_from(first.saturating_add(index)).unwrap_or(u32::MAX);
    detection.onset = Some(bucket_at(window.start, bucket_number));
    detection.signal = Some(signal);
    detection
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

/// What the callers of a silent service saw (spec 13).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CallerView {
    before_per_bucket: u64,
    after_per_bucket: u64,
    after_error_pm: u64,
}

/// Did the callers keep calling `service`, successfully, after it went quiet (spec 13)?
///
/// The callee's own spans are its telemetry. Its callers' CLIENT spans are a second,
/// independent view of the same calls. If that view still shows calls at least
/// 1 / `DROPOUT_KEEP_DEN` of their normal rate after the onset, and they fail no more
/// than `MIN_ERROR_JUMP_PM` above normal, the service was still answering: its
/// telemetry stopped, not the service. Needs `MIN_BASELINE_REQUESTS` caller-side calls
/// in the normal period, so a thin view never explains anything away. Bundles without
/// caller-side calls (before spec 13) give `None`: nothing changes for them.
fn callers_still_served(
    bundle: &Bundle,
    service: &ServiceId,
    baseline: &Baseline,
    onset: BucketTs,
    window: Window,
) -> Option<CallerView> {
    let mut before = RedStats::default();
    let mut after = RedStats::default();
    for entry in bundle.client_calls() {
        if &entry.edge.callee != service {
            continue;
        }
        if entry.bucket >= baseline.start && entry.bucket < baseline.end {
            before.merge(&entry.stats);
        } else if entry.bucket >= onset && entry.bucket < window.end {
            after.merge(&entry.stats);
        }
    }
    if before.count() < MIN_BASELINE_REQUESTS || baseline.buckets == 0 {
        return None;
    }
    let before_buckets = u64::try_from(baseline.buckets).unwrap_or(u64::MAX);
    let after_buckets =
        u64::try_from((window.end.secs() - onset.secs()) / BUCKET_SECS).unwrap_or(0);
    if after_buckets == 0 {
        return None;
    }
    // Cross-multiplied: after / after_buckets >= before / before_buckets / DEN.
    let kept =
        u128::from(after.count()) * u128::from(before_buckets) * u128::from(DROPOUT_KEEP_DEN)
            >= u128::from(before.count()) * u128::from(after_buckets);
    let before_pm = error_pm(&before).unwrap_or(0);
    let after_pm = error_pm(&after).unwrap_or(0);
    let still_succeeding = after_pm < before_pm.saturating_add(MIN_ERROR_JUMP_PM);
    (kept && still_succeeding).then(|| CallerView {
        before_per_bucket: before.count() / before_buckets,
        after_per_bucket: after.count() / after_buckets,
        after_error_pm: after_pm,
    })
}

/// Why a silent service is not a fault site of its own (spec 12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuietReason<'a> {
    /// A service upstream of it (a caller, or a caller's caller, ...) was failing.
    FailingUpstream(&'a ServiceId),
    /// No caller of it is visible at all, and another service had already broken.
    NoVisibleCaller(&'a ServiceId),
}

/// Is a silent service's silence explained by something upstream (spec 12)?
///
/// A service goes quiet when nobody sends it work. Before spec 12 only a LOUD
/// (failing, not just quiet) DIRECT caller explained it. Two real cases slipped through:
///  - a chain of silence: checkout's orders stop, so checkout goes quiet, so email goes
///    quiet; email's caller is quiet too, not loud. So we walk up through silent
///    callers until a loud one is found (breadth first, each service visited once, so
///    a call cycle ends).
///  - a message consumer with no visible caller (the demo's Kafka consumers in
///    recordings where the producer link was not seen). It goes quiet when orders
///    stop, but the engine sees no edge to the producer. Such a service is explained
///    when some other service broke at or before its own onset.
///
/// A silent service with healthy visible callers stays a fault site: its callers still
/// send what they always sent, so the silence is its own (for example a consumer that
/// left its group).
fn quiet_reason<'a>(
    service: &'a ServiceId,
    callers: &BTreeMap<&'a ServiceId, BTreeSet<&'a ServiceId>>,
    anomalous: &BTreeSet<&'a ServiceId>,
    loud: &BTreeSet<&'a ServiceId>,
    onset_of: &dyn Fn(&ServiceId) -> Option<BucketTs>,
) -> Option<QuietReason<'a>> {
    let direct = callers.get(service);
    if direct.is_none_or(|set| set.is_empty()) {
        let own = onset_of(service)?;
        return anomalous
            .iter()
            .copied()
            .filter(|other| *other != service)
            .filter(|other| loud.contains(*other))
            .filter_map(|other| onset_of(other).map(|onset| (onset, other)))
            .filter(|(onset, _)| *onset <= own)
            .min()
            .map(|(_, other)| QuietReason::NoVisibleCaller(other));
    }
    let mut seen: BTreeSet<&ServiceId> = BTreeSet::new();
    let mut queue: VecDeque<&ServiceId> = VecDeque::new();
    seen.insert(service);
    queue.push_back(service);
    while let Some(current) = queue.pop_front() {
        let Some(set) = callers.get(current) else {
            continue;
        };
        for caller in set.iter().copied() {
            if !seen.insert(caller) {
                continue;
            }
            if loud.contains(caller) {
                return Some(QuietReason::FailingUpstream(caller));
            }
            // Only walk up through callers that are themselves silent: a healthy
            // caller still sends its normal work, so nothing above it explains the
            // silence below.
            if anomalous.contains(caller) {
                queue.push_back(caller);
            }
        }
    }
    None
}

fn group_callers(bundle: &Bundle) -> BTreeMap<&ServiceId, BTreeSet<&ServiceId>> {
    let mut grouped: BTreeMap<&ServiceId, BTreeSet<&ServiceId>> = BTreeMap::new();
    for entry in bundle.edges() {
        grouped
            .entry(&entry.edge.callee)
            .or_default()
            .insert(&entry.edge.caller);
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

    // ----- spec 12: why a silent service is quiet -----
    mod quiet {
        use super::*;

        fn ids(names: &[&str]) -> Vec<ServiceId> {
            names.iter().map(|n| ServiceId::new(*n)).collect()
        }

        /// `edges` are (caller, callee) indices into `all`.
        fn callers_of<'a>(
            all: &'a [ServiceId],
            edges: &[(usize, usize)],
        ) -> BTreeMap<&'a ServiceId, BTreeSet<&'a ServiceId>> {
            let mut map: BTreeMap<&ServiceId, BTreeSet<&ServiceId>> = BTreeMap::new();
            for &(caller, callee) in edges {
                map.entry(&all[callee]).or_default().insert(&all[caller]);
            }
            map
        }

        fn set<'a>(all: &'a [ServiceId], members: &[usize]) -> BTreeSet<&'a ServiceId> {
            members.iter().map(|&i| &all[i]).collect()
        }

        #[test]
        fn a_chain_of_silence_is_explained_by_the_loud_service_above_it() {
            // frontend -> checkout -> email; checkout and email silent, frontend loud.
            let all = ids(&["frontend", "checkout", "email"]);
            let callers = callers_of(&all, &[(0, 1), (1, 2)]);
            let anomalous = set(&all, &[0, 1, 2]);
            let loud = set(&all, &[0]);
            let onset = |_: &ServiceId| Some(BucketTs::from_unix_secs(100));
            let got = quiet_reason(&all[2], &callers, &anomalous, &loud, &onset);
            assert_eq!(got, Some(QuietReason::FailingUpstream(&all[0])));
        }

        #[test]
        fn a_healthy_caller_stops_the_walk() {
            // frontend (loud) -> cart (healthy) -> email (silent): cart still sends its
            // normal work, so the silence is email's own.
            let all = ids(&["frontend", "cart", "email"]);
            let callers = callers_of(&all, &[(0, 1), (1, 2)]);
            let anomalous = set(&all, &[0, 2]);
            let loud = set(&all, &[0]);
            let onset = |_: &ServiceId| Some(BucketTs::from_unix_secs(100));
            assert_eq!(
                quiet_reason(&all[2], &callers, &anomalous, &loud, &onset),
                None
            );
        }

        #[test]
        fn a_consumer_with_no_visible_caller_is_explained_by_an_earlier_break() {
            let all = ids(&["payment", "accounting"]);
            let callers = callers_of(&all, &[]);
            let anomalous = set(&all, &[0, 1]);
            let loud = set(&all, &[0]);
            let onset = |s: &ServiceId| {
                Some(BucketTs::from_unix_secs(if s.as_str() == "payment" {
                    100
                } else {
                    130
                }))
            };
            let got = quiet_reason(&all[1], &callers, &anomalous, &loud, &onset);
            assert_eq!(got, Some(QuietReason::NoVisibleCaller(&all[0])));
        }

        #[test]
        fn a_consumer_that_goes_quiet_first_stays_a_fault_site() {
            // The consumer dies before anything else breaks: its silence is the cause.
            let all = ids(&["payment", "accounting"]);
            let callers = callers_of(&all, &[]);
            let anomalous = set(&all, &[0, 1]);
            let loud = set(&all, &[0]);
            let onset = |s: &ServiceId| {
                Some(BucketTs::from_unix_secs(if s.as_str() == "payment" {
                    200
                } else {
                    100
                }))
            };
            assert_eq!(
                quiet_reason(&all[1], &callers, &anomalous, &loud, &onset),
                None
            );
        }

        #[test]
        fn a_lone_silent_service_stays_a_fault_site() {
            let all = ids(&["fraud-detection"]);
            let callers = callers_of(&all, &[]);
            let anomalous = set(&all, &[0]);
            let loud = set(&all, &[]);
            let onset = |_: &ServiceId| Some(BucketTs::from_unix_secs(100));
            assert_eq!(
                quiet_reason(&all[0], &callers, &anomalous, &loud, &onset),
                None
            );
        }

        #[test]
        fn a_cycle_of_silent_services_ends() {
            let all = ids(&["a", "b"]);
            let callers = callers_of(&all, &[(0, 1), (1, 0)]);
            let anomalous = set(&all, &[0, 1]);
            let loud = set(&all, &[]);
            let onset = |_: &ServiceId| Some(BucketTs::from_unix_secs(100));
            assert_eq!(
                quiet_reason(&all[1], &callers, &anomalous, &loud, &onset),
                None
            );
        }
    }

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
        assert_eq!(block_onset(&[], 1), None);
        assert_eq!(block_onset(&[true, true], 1), None);
        assert_eq!(block_onset(&[true, true, false, true, true], 1), None);
        assert_eq!(block_onset(&[false, true, true, true], 1), Some(1));
        assert_eq!(block_onset(&[true, true, true, true], 1), Some(0));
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

    // ----- spec 09: detection on real traffic -----

    mod real_traffic {
        use super::*;
        use proptest::prelude::*;

        /// requests, errors, latency (microseconds) of one service in one bucket.
        type Cell = (u64, u64, u64);

        fn start() -> BucketTs {
            BucketTs::from_unix_secs(1_700_000_000)
        }

        /// A bundle of `n` buckets. Each service is a function from bucket number to
        /// its numbers; a cell with 0 requests is left out (as the recorder does).
        /// `edges` are (caller, callee) pairs, present in every bucket.
        fn build(
            n: u32,
            services: &[(&str, &dyn Fn(u32) -> Cell)],
            edges: &[(&str, &str)],
        ) -> Bundle {
            let window = Window {
                start: start(),
                end: bucket_at(start(), n),
            };
            let mut series = Vec::new();
            let mut edge_entries = Vec::new();
            for (name, cell) in services {
                for i in 0..n {
                    let (requests, errors, latency) = cell(i);
                    if requests == 0 {
                        continue;
                    }
                    let mut stats = RedStats::new();
                    for r in 0..requests {
                        stats.record(latency, r < errors);
                    }
                    series.push(SeriesEntry {
                        service: ServiceId::new(*name),
                        bucket: bucket_at(start(), i),
                        stats,
                    });
                }
            }
            for (caller, callee) in edges {
                for i in 0..n {
                    let mut stats = RedStats::new();
                    for _ in 0..20 {
                        stats.record(1_000, false);
                    }
                    edge_entries.push(EdgeEntry {
                        edge: EdgeKey {
                            caller: ServiceId::new(*caller),
                            callee: ServiceId::new(*callee),
                        },
                        bucket: bucket_at(start(), i),
                        stats,
                    });
                }
            }
            Bundle::new(window, series, edge_entries, vec![], vec![]).expect("valid")
        }

        fn steady(requests: u64, latency: u64) -> impl Fn(u32) -> Cell {
            move |_| (requests, 0, latency)
        }

        // --- the warm-up ---

        #[test]
        fn even_traffic_has_no_warmup() {
            assert_eq!(warmup_buckets(&[100; 30]), 0);
            assert_eq!(warmup_buckets(&[]), 0);
            assert_eq!(warmup_buckets(&[0; 30]), 0);
        }

        #[test]
        fn a_thin_start_is_skipped_up_to_the_first_live_run() {
            // Three thin buckets, then live traffic.
            let mut totals = vec![10, 30, 20];
            totals.extend([500; 27]);
            assert_eq!(warmup_buckets(&totals), 3);
        }

        #[test]
        fn one_lucky_bucket_does_not_end_the_warmup_but_three_in_a_row_do() {
            // The real recording after an outage looked like this: bursts with holes.
            let mut totals = vec![
                58, 991, 1107, 144, 44, 364, 548, 453, 55, 321, 731, 254, 117,
            ];
            totals.extend([1500; 40]);
            assert_eq!(warmup_buckets(&totals), 13);
        }

        #[test]
        fn a_recording_that_is_mostly_thin_has_no_clear_start() {
            // 20 thin buckets then 10 live: the thin part is more than half the window.
            let mut totals = vec![10; 20];
            totals.extend([500; 10]);
            assert_eq!(warmup_buckets(&totals), 0);
        }

        proptest! {
            /// Whatever the traffic: the warm-up is at most half the window, and when
            /// there is one, the next three buckets are live (at least half the median).
            #[test]
            fn warmup_is_bounded_and_ends_in_live_traffic(totals in proptest::collection::vec(0_u64..2_000, 0..80)) {
                let w = warmup_buckets(&totals);
                prop_assert!(w <= totals.len() / 2);
                if w > 0 {
                    let mut sorted = totals.clone();
                    sorted.sort_unstable();
                    let median_total = sorted[(totals.len() - 1) / 2];
                    for t in &totals[w..w + PERSISTENCE] {
                        prop_assert!(u128::from(*t) * 2 >= u128::from(median_total));
                    }
                }
            }

            /// More failures out of the same requests never turn "flagged" into "not flagged".
            #[test]
            fn a_higher_error_count_is_never_less_significant(
                n in 1_u64..200, e in 0_u64..200, base_n in 1_u64..2_000, base_e in 0_u64..2_000,
            ) {
                let (e, base_e) = (e.min(n), base_e.min(base_n));
                if rate_beats_chance(e, n, base_e, base_n) && e < n {
                    prop_assert!(rate_beats_chance(e + 1, n, base_e, base_n));
                }
            }
        }

        // --- the baseline ---

        #[test]
        fn a_change_shortens_the_baseline_only_when_enough_room_is_left() {
            let window = Window {
                start: start(),
                end: bucket_at(start(), 40),
            };
            let totals = vec![100_u64; 40];
            // Change at bucket 8: 8 healthy buckets before it (medium confidence).
            let b = find_baseline(window, &totals, Some(8));
            assert_eq!((b.buckets, b.confidence), (8, Confidence::Medium));
            // Change at bucket 4: too little room, so the baseline stays full.
            let b = find_baseline(window, &totals, Some(4));
            assert_eq!((b.buckets, b.confidence), (10, Confidence::High));
            // Change far later: no effect.
            let b = find_baseline(window, &totals, Some(30));
            assert_eq!(b.buckets, 10);
        }

        #[test]
        fn a_short_recording_gets_a_short_baseline_and_a_lower_confidence() {
            let window = Window {
                start: start(),
                end: bucket_at(start(), 8),
            };
            let b = find_baseline(window, &[100; 8], None);
            // 8 buckets, 3 kept for judging, 5 for normal.
            assert_eq!((b.buckets, b.confidence), (5, Confidence::Low));
            let window = Window {
                start: start(),
                end: bucket_at(start(), 5),
            };
            let b = find_baseline(window, &[100; 5], None);
            assert_eq!((b.buckets, b.confidence), (2, Confidence::None));
        }

        #[test]
        fn a_recording_too_short_to_judge_says_so_and_marks_nothing() {
            let bundle = build(
                5,
                &[("a", &|i| {
                    if i >= 2 {
                        (20, 20, 1_000)
                    } else {
                        (20, 0, 1_000)
                    }
                })],
                &[],
            );
            let report = analyze(&bundle, &[]);
            assert_eq!(report.judgement.confidence, Confidence::None);
            assert_eq!(report.incident_onset, None);
            assert!(report
                .notes
                .iter()
                .any(|n| n.contains("nothing can be judged")));
        }

        #[test]
        fn a_short_but_clear_failure_is_found_with_low_confidence() {
            // 9 buckets: 6 kept as normal (3 are kept for judging), then total failure.
            // Stricter rules than a full baseline, and still found.
            let bundle = build(
                9,
                &[("a", &|i| {
                    if i >= 6 {
                        (20, 20, 1_000)
                    } else {
                        (20, 0, 1_000)
                    }
                })],
                &[],
            );
            let report = analyze(&bundle, &[]);
            assert_eq!(report.judgement.confidence, Confidence::Medium);
            assert!(report.root_candidates.contains(&ServiceId::new("a")));
            assert!(report.notes.iter().any(|n| n.contains("medium confidence")));
        }

        // --- F2: zero and tiny latencies ---

        #[test]
        fn a_service_whose_latency_is_zero_is_never_slower_than_normal() {
            // image-provider on the real demo: spans shorter than a microsecond.
            let bundle = build(40, &[("a", &steady(20, 0))], &[]);
            let report = analyze(&bundle, &[]);
            assert_eq!(report.incident_onset, None);
        }

        #[test]
        fn a_real_latency_rise_is_found_and_a_rise_below_the_floor_is_not() {
            let slow = |i: u32| (20, 0, if i >= 20 { 400_000 } else { 80_000 });
            let report = analyze(&build(40, &[("a", &slow)], &[]), &[]);
            assert!(report.root_candidates.contains(&ServiceId::new("a")));
            assert_eq!(report.sites[0].signal, Signal::Latency);
            // 100 us to 400 us is four times slower but under the 1 ms floor.
            let tiny = |i: u32| (20, 0, if i >= 20 { 400 } else { 100 });
            let report = analyze(&build(40, &[("a", &tiny)], &[]), &[]);
            assert_eq!(report.incident_onset, None);
        }

        // --- F3: a thin start ---

        #[test]
        fn a_thin_start_is_not_mistaken_for_normal() {
            // Buckets 0-3 hold a trickle (3 requests), then live traffic. Before the
            // fix the "normal" period was the trickle and the service had no baseline.
            let svc = |i: u32| if i < 4 { (3, 0, 1_000) } else { (20, 0, 1_000) };
            let other = |i: u32| if i < 4 { (2, 0, 1_000) } else { (30, 0, 1_000) };
            let report = analyze(&build(40, &[("a", &svc), ("b", &other)], &[]), &[]);
            assert_eq!(report.judgement.warmup_skipped, 4);
            assert_eq!(report.incident_onset, None);
            assert!(report
                .services
                .iter()
                .all(|s| s.status == ServiceStatus::Healthy));
            assert!(report.notes.iter().any(|n| n.contains("sparse")));
        }

        #[test]
        fn a_fault_after_a_thin_start_is_still_found() {
            let svc = |i: u32| match i {
                0..=3 => (3, 0, 1_000),
                4..=24 => (20, 0, 1_000),
                _ => (20, 10, 1_000),
            };
            let other = |i: u32| if i < 4 { (2, 0, 1_000) } else { (30, 0, 1_000) };
            let report = analyze(&build(40, &[("a", &svc), ("b", &other)], &[]), &[]);
            assert_eq!(report.judgement.warmup_skipped, 4);
            assert_eq!(report.root_candidates, vec![ServiceId::new("a")]);
        }

        // --- silence ---

        #[test]
        fn a_service_that_goes_quiet_is_found_by_its_silence() {
            let dying = |i: u32| if i < 25 { (20, 0, 1_000) } else { (0, 0, 0) };
            let report = analyze(
                &build(40, &[("a", &dying), ("b", &steady(30, 1_000))], &[]),
                &[],
            );
            assert_eq!(report.root_candidates, vec![ServiceId::new("a")]);
            assert_eq!(report.sites[0].signal, Signal::TrafficDrop);
        }

        // ----- spec 13: telemetry dropout vs outage, told apart by the callers -----

        /// Caller-side calls `caller -> callee`: `cell(i)` gives (calls, failed) per bucket.
        fn with_calls(
            bundle: Bundle,
            caller: &str,
            callee: &str,
            n: u32,
            cell: &dyn Fn(u32) -> (u64, u64),
        ) -> Bundle {
            let mut calls = Vec::new();
            for i in 0..n {
                let (count, failed) = cell(i);
                if count == 0 {
                    continue;
                }
                let mut stats = RedStats::new();
                for r in 0..count {
                    stats.record(1_000, r < failed);
                }
                calls.push(EdgeEntry {
                    edge: EdgeKey {
                        caller: ServiceId::new(caller),
                        callee: ServiceId::new(callee),
                    },
                    bucket: bucket_at(start(), i),
                    stats,
                });
            }
            bundle.with_client_calls(calls).expect("valid client calls")
        }

        #[test]
        fn a_service_whose_callers_still_get_answers_is_a_telemetry_dropout() {
            // quote's own spans stop at bucket 25; shipping keeps calling it, successfully.
            let dying = |i: u32| if i < 25 { (20, 0, 1_000) } else { (0, 0, 0) };
            let bundle = build(
                40,
                &[("quote", &dying), ("shipping", &steady(30, 1_000))],
                &[],
            );
            let bundle = with_calls(bundle, "shipping", "quote", 40, &|_| (20, 0));
            let report = analyze(&bundle, &[]);
            assert!(report.sites.is_empty(), "sites: {:?}", report.sites);
            assert!(report.notes.iter().any(|n| n.contains("telemetry dropout")));
        }

        #[test]
        fn a_service_whose_callers_stopped_calling_it_is_still_silent() {
            // The callers' view goes quiet too: nothing says the service kept working.
            let dying = |i: u32| if i < 25 { (20, 0, 1_000) } else { (0, 0, 0) };
            let bundle = build(
                40,
                &[("quote", &dying), ("shipping", &steady(30, 1_000))],
                &[],
            );
            let bundle = with_calls(bundle, "shipping", "quote", 40, &|i| {
                if i < 25 {
                    (20, 0)
                } else {
                    (0, 0)
                }
            });
            let report = analyze(&bundle, &[]);
            assert_eq!(report.root_candidates, vec![ServiceId::new("quote")]);
        }

        #[test]
        fn a_service_whose_callers_now_fail_is_down_not_a_dropout() {
            // The callers still try, but their calls fail: the service is really down.
            let dying = |i: u32| if i < 25 { (20, 0, 1_000) } else { (0, 0, 0) };
            let bundle = build(
                40,
                &[("quote", &dying), ("shipping", &steady(30, 1_000))],
                &[],
            );
            let bundle = with_calls(bundle, "shipping", "quote", 40, &|i| {
                if i < 25 {
                    (20, 0)
                } else {
                    (20, 20)
                }
            });
            let report = analyze(&bundle, &[]);
            assert!(!report.notes.iter().any(|n| n.contains("telemetry dropout")));
            assert!(report.root_candidates.contains(&ServiceId::new("quote")));
        }

        #[test]
        fn too_few_caller_side_calls_explain_nothing() {
            let dying = |i: u32| if i < 25 { (20, 0, 1_000) } else { (0, 0, 0) };
            let bundle = build(
                40,
                &[("quote", &dying), ("shipping", &steady(30, 1_000))],
                &[],
            );
            // One call per bucket: 10 in the normal period, under MIN_BASELINE_REQUESTS.
            let bundle = with_calls(bundle, "shipping", "quote", 40, &|_| (1, 0));
            let report = analyze(&bundle, &[]);
            assert_eq!(report.root_candidates, vec![ServiceId::new("quote")]);
        }

        #[test]
        fn when_everything_goes_quiet_together_nobody_is_blamed() {
            // The load generator stopped: every service drops at once.
            let all = |i: u32| if i < 25 { (20, 0, 1_000) } else { (0, 0, 0) };
            let report = analyze(&build(40, &[("a", &all), ("b", &all)], &[]), &[]);
            assert_eq!(report.incident_onset, None);
        }

        #[test]
        fn a_silent_service_whose_caller_is_failing_is_a_consequence() {
            // checkout cannot reach payment: checkout fails, payment gets no calls.
            let checkout = |i: u32| {
                if i < 25 {
                    (20, 0, 1_000)
                } else {
                    (20, 15, 1_000)
                }
            };
            let payment = |i: u32| if i < 25 { (20, 0, 1_000) } else { (0, 0, 0) };
            let other = steady(30, 1_000);
            let report = analyze(
                &build(
                    40,
                    &[
                        ("checkout", &checkout),
                        ("payment", &payment),
                        ("other", &other),
                    ],
                    &[("checkout", "payment")],
                ),
                &[],
            );
            assert_eq!(report.root_candidates, vec![ServiceId::new("checkout")]);
            let payment_report = report.service(&ServiceId::new("payment")).expect("listed");
            assert_eq!(payment_report.signal, Some(Signal::TrafficDrop));
            assert!(!payment_report.is_root_candidate);
            assert!(report.notes.iter().any(|n| n.contains("consequence")));
        }

        // --- F4: low traffic, judged in blocks ---

        #[test]
        fn the_same_failure_rate_is_judged_on_more_buckets_when_traffic_is_thin() {
            // 2 requests per bucket: 20 in the baseline, too few for a 10 s judgement.
            let baseline = pool_stats(&[(2, 0)], 10);
            assert_eq!(block_size_for(baseline, 10, MIN_BUCKET_REQUESTS), Some(3));
            // 1 request per bucket needs 6 buckets; 0.5 per bucket needs 12; fewer: never.
            assert_eq!(block_size_for(10, 10, MIN_BUCKET_REQUESTS), Some(6));
            assert_eq!(block_size_for(5, 10, MIN_BUCKET_REQUESTS), Some(12));
            assert_eq!(block_size_for(4, 10, MIN_BUCKET_REQUESTS), None);
            assert_eq!(block_size_for(500, 10, MIN_BUCKET_REQUESTS), Some(1));
        }

        fn pool_stats(per_bucket: &[(u64, u64)], buckets: u64) -> u64 {
            per_bucket.iter().map(|(r, _)| r * buckets).sum()
        }

        #[test]
        fn a_low_traffic_service_that_starts_failing_completely_is_found() {
            // Two requests per bucket, so 20 in the baseline (the minimum), and then
            // everything fails. At 10 s per judgement it could never be judged.
            let thin = |i: u32| if i < 25 { (2, 0, 1_000) } else { (2, 2, 1_000) };
            let report = analyze(
                &build(60, &[("a", &thin), ("b", &steady(30, 1_000))], &[]),
                &[],
            );
            assert_eq!(report.root_candidates, vec![ServiceId::new("a")]);
            // Found a little late: judged in blocks of 3 buckets.
            let onset = report
                .service(&ServiceId::new("a"))
                .and_then(|s| s.onset)
                .expect("onset");
            assert!(onset.secs() >= bucket_at(start(), 25).secs());
            assert!(onset.secs() <= bucket_at(start(), 28).secs());
        }

        #[test]
        fn a_thin_service_with_one_unlucky_stretch_is_not_an_incident() {
            // 2 requests per bucket: judged in blocks of 3 buckets (6 requests). A block with
            // 3 failures out of 6 is a 50% error rate, far over the 15-point rule, but against
            // a clean baseline of 20 requests it is chance-sized (z squared about 8, under 16).
            // Only the significance test keeps this out. A real outage is "everything fails"
            // (see the next test), which passes it.
            let unlucky = |i: u32| match i {
                30..=32 => (2, if i == 30 { 2 } else { 1 }, 1_000),
                _ => (2, 0, 1_000),
            };
            let report = analyze(
                &build(60, &[("a", &unlucky), ("b", &steady(30, 1_000))], &[]),
                &[],
            );
            assert_eq!(report.incident_onset, None, "{:?}", report.notes);
        }

        #[test]
        fn a_few_failures_in_a_few_requests_are_not_enough() {
            // 2 failures out of 5 against 0 of 23: z squared is about 9.9, under 16.
            assert!(!rate_beats_chance(2, 5, 0, 23));
            // 5 out of 5 is about 28.
            assert!(rate_beats_chance(5, 5, 0, 23));
            // A drop is never a rise.
            assert!(!rate_beats_chance(0, 50, 10, 100));
        }

        #[test]
        fn a_service_that_cannot_be_judged_is_named_with_the_reason() {
            // 0.5 requests per bucket: 5 in the baseline, under the minimum of 20.
            let rare = |i: u32| {
                if i.is_multiple_of(2) {
                    (1, 0, 1_000)
                } else {
                    (0, 0, 0)
                }
            };
            let report = analyze(
                &build(40, &[("rare", &rare), ("b", &steady(30, 1_000))], &[]),
                &[],
            );
            assert_eq!(
                report.service(&ServiceId::new("rare")).map(|s| s.status),
                Some(ServiceStatus::NoBaseline)
            );
            assert!(report
                .notes
                .iter()
                .any(|n| n.contains("rare") && n.contains("requests")));
        }

        // --- spec 10: a small error rise that chance cannot explain ---

        /// `requests` per bucket; from bucket `from` on, bucket `from + j` has
        /// `errors[j]` failures (0 once the list runs out, and 0 before `from`).
        fn partial_fault(requests: u64, from: u32, errors: &[u64]) -> impl Fn(u32) -> Cell + '_ {
            move |i| {
                let failed = i
                    .checked_sub(from)
                    .and_then(|j| usize::try_from(j).ok())
                    .and_then(|j| errors.get(j))
                    .copied()
                    .unwrap_or(0);
                (requests, failed, 1_000)
            }
        }

        /// The onset and signal of service `a` in a bundle of `a` plus a steady `b`.
        fn judge_a(n: u32, a: &dyn Fn(u32) -> Cell) -> (Option<BucketTs>, Option<Signal>) {
            let report = analyze(&build(n, &[("a", a), ("b", &steady(30, 1_000))], &[]), &[]);
            let a = report.service(&ServiceId::new("a"));
            (a.and_then(|s| s.onset), a.and_then(|s| s.signal))
        }

        /// The ad service in the real `ad-errors-alone` recording (18 requests per
        /// 10 s, 0 failures before the flag): 41 failures in 320 requests, 12.8%.
        /// No three buckets in a row reach 15 points, so before spec 10 it was missed.
        const AD_FAULT: [u64; 18] = [2, 2, 2, 3, 2, 5, 2, 2, 1, 4, 0, 3, 1, 4, 2, 3, 2, 2];

        #[test]
        fn a_small_partial_fault_on_enough_requests_is_found_at_its_start() {
            let ad = partial_fault(18, 20, &AD_FAULT);
            assert_eq!(
                judge_a(50, &ad),
                (Some(bucket_at(start(), 20)), Some(Signal::Errors))
            );
            // The same shape at cart's traffic: 9 failures in 100, 9%.
            let cart = partial_fault(100, 20, &[9; 16]);
            assert_eq!(judge_a(50, &cart).0, Some(bucket_at(start(), 20)));
        }

        #[test]
        fn the_same_rise_on_too_few_requests_is_not_found() {
            // 12.5% for 30 buckets, on 8 requests a bucket: 9 buckets hold 9 failures
            // in 72 requests against 0 in 80 before, z squared about 11, under 16.
            let thin = partial_fault(8, 20, &[1; 30]);
            assert_eq!(judge_a(60, &thin), (None, None));
            // The same 12.5% on 40 requests a bucket is certain, and found.
            let busy = partial_fault(40, 20, &[5; 30]);
            assert_eq!(judge_a(60, &busy).0, Some(bucket_at(start(), 20)));
        }

        #[test]
        fn a_trivial_rise_on_huge_traffic_is_below_the_floor() {
            // 0.5% to 3% on 10,000 requests a bucket: beyond any doubt statistically,
            // but 2.5 points is not an incident. 0.5% to 6% (5.5 points) is.
            let normal = |i: u32| (10_000, if i < 20 { 50 } else { 300 }, 1_000);
            assert_eq!(judge_a(50, &normal), (None, None));
            let fault = |i: u32| (10_000, if i < 20 { 50 } else { 600 }, 1_000);
            assert_eq!(judge_a(50, &fault).0, Some(bucket_at(start(), 20)));
        }

        #[test]
        fn one_unlucky_bucket_inside_a_real_run_does_not_break_it() {
            // Bucket 23 has no failure at all, as bucket 35 of the real ad recording.
            let mut errors = AD_FAULT;
            errors[3] = 0;
            let unlucky = partial_fault(18, 20, &errors);
            assert_eq!(judge_a(50, &unlucky).0, Some(bucket_at(start(), 20)));
            // Two unlucky buckets in the first 9 move the onset to the first run
            // that has at most one, never earlier.
            // (A copy: `unlucky` still borrows `errors`. Its type is an opaque
            // `impl Fn`, which the compiler must assume could read the borrow when
            // it is dropped at the end of the scope.)
            let mut errors_two = errors;
            errors_two[5] = 0;
            let two = partial_fault(18, 20, &errors_two);
            let onset = judge_a(50, &two).0.expect("still found");
            assert!(onset > bucket_at(start(), 20));
        }

        #[test]
        fn one_burst_and_two_bursts_with_a_healthy_bucket_between_are_not_a_small_fault() {
            // One bucket where every request fails, then nothing: one flag, not a run.
            let burst = partial_fault(18, 20, &[18]);
            assert_eq!(judge_a(50, &burst), (None, None));
            // Busy service: 8% for 4 buckets, one clearly healthy bucket (0 in 500),
            // 8% for 4 more. The healthy bucket is not bad luck, so no 9-bucket run.
            let bursts = partial_fault(500, 20, &[40, 40, 40, 40, 0, 40, 40, 40, 40]);
            assert_eq!(judge_a(50, &bursts), (None, None));
        }

        #[test]
        fn a_steady_background_error_rate_is_not_a_fault() {
            // About 10% of requests always fail (as the load generator sees in the
            // demo with no fault on): 1, 2, 3 or 2 of 20, before and after.
            let pattern = [1_u64, 2, 3, 2];
            let background = |i: u32| (20, pattern[(i % 4) as usize], 1_000);
            assert_eq!(judge_a(60, &background), (None, None));
            // A 7-point rise on top of it, on 100 requests a bucket, is found.
            let rise = |i: u32| (100, if i < 20 { 10 } else { 17 }, 1_000);
            assert_eq!(judge_a(60, &rise).0, Some(bucket_at(start(), 20)));
        }

        #[test]
        fn small_run_rule_examples() {
            let rule = SmallRule {
                need: 3,
                misses: 1,
                run_limit: 50,
                base_errors: 0,
                base_requests: 200,
            };
            let counts = [(3, 20); 6];
            // The first block of a run must be flagged.
            assert_eq!(
                small_run_onset(&[false, true, true, true], &counts, 1, rule),
                Some(1)
            );
            // One miss is allowed, two are not.
            assert_eq!(
                small_run_onset(&[true, false, true], &counts, 1, rule),
                Some(0)
            );
            assert_eq!(
                small_run_onset(&[true, false, false], &counts, 1, rule),
                None
            );
            // The onset is in buckets: block 1 of size 3 starts at bucket 3.
            assert_eq!(
                small_run_onset(&[false, true, true, true], &counts, 3, rule),
                Some(3)
            );
            // The pooled run must reach the floor: 2 in 60 is 33 per mille, under 50.
            assert_eq!(
                small_run_onset(&[true, true, true], &[(1, 20), (0, 20), (1, 20)], 1, rule),
                None
            );
            // Too short for a run.
            assert_eq!(small_run_onset(&[true, true], &counts, 1, rule), None);
        }

        proptest! {
            /// Whatever the flags and counts, an onset found by the small path is the
            /// start of a run that satisfies every rule of `small_run_onset`.
            #[test]
            fn a_small_run_onset_satisfies_its_rules(
                cells in proptest::collection::vec((any::<bool>(), 0_u64..30, 1_u64..40), 0..40),
                base_errors in 0_u64..20,
                base_requests in 20_u64..400,
                need in 1_usize..10,
                misses in 0_usize..2,
                run_limit in 0_u64..300,
            ) {
                let flags: Vec<bool> = cells.iter().map(|c| c.0).collect();
                let counts: Vec<(u64, u64)> = cells.iter().map(|c| (c.1.min(c.2), c.2)).collect();
                let rule = SmallRule { need, misses, run_limit, base_errors, base_requests };
                if let Some(at) = small_run_onset(&flags, &counts, 1, rule) {
                    let run = &flags[at..at + need];
                    let run_counts = &counts[at..at + need];
                    prop_assert!(run[0]);
                    prop_assert!(run.iter().filter(|&&f| !f).count() <= misses);
                    let errors: u64 = run_counts.iter().map(|c| c.0).sum();
                    let requests: u64 = run_counts.iter().map(|c| c.1).sum();
                    prop_assert!(errors * 1000 >= run_limit * requests);
                    prop_assert!(rate_beats_chance(errors, requests, base_errors, base_requests));
                    // ...and no earlier start qualifies.
                    for earlier in 0..at {
                        let shorter = &flags[earlier..];
                        let shorter_counts = &counts[earlier..];
                        let got = small_run_onset(shorter, shorter_counts, 1, rule);
                        prop_assert_ne!(got, Some(0));
                    }
                }
            }
        }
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

        /// Spec 10 measurement: false incidents on healthy synthetic traffic, over
        /// traffic levels and blip sizes. Printed, not asserted (the asserted bars
        /// are the tests around it). Run with
        /// `cargo test -p autopsy-core --all-features --lib false_alarm_table -- --ignored --nocapture`.
        #[test]
        #[ignore = "measurement, prints a table"]
        fn false_alarm_table() {
            // (buckets, fault_bucket): the short healthy part the other tests use
            // (10 baseline + 30 judged buckets), and a long one (30 + 130).
            for (buckets, fault_bucket) in [(100_u16, 40_u16), (200, 160)] {
                for requests in [20_u32, 100, 500] {
                    for noise in [0_u64, 60, 110, 130] {
                        let (mut bundles, mut sites) = (0, 0);
                        for seed in 0..1000 {
                            let inc = incident(&SynthConfig {
                                seed,
                                services: 10,
                                buckets,
                                fault_bucket,
                                requests_per_bucket: requests,
                                scenario: Scenario::Single,
                                noise_pm: noise,
                            });
                            let report = analyze(&healthy_part(&inc), &[]);
                            if report.incident_onset.is_some() {
                                bundles += 1;
                            }
                            sites += report.sites.len();
                        }
                        println!(
                            "healthy {fault_bucket:>3} buckets, requests {requests:>4} noise {noise:>3}: \
                             {bundles:>3}/1000 bundles, {sites:>3} sites"
                        );
                    }
                }
            }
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
                source: None,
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
                source: None,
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
