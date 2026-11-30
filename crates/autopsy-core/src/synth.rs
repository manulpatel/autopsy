//! Deterministic fake incidents with a known cause.
//!
//! Why this exists: the analysis engine (spec 03) can only be tested if we
//! know in advance which change caused the failure. `generate` builds a small
//! service graph, simulates traffic, injects faults, and returns the bundle
//! together with the answer key (`Truth`). The default scenario injects one
//! fault on one service; the others (`Scenario`) inject two independent
//! faults, a fault that grows in two stages, or one change that breaks two
//! services, and the answer key lists every site and step.
//!
//! Everything is integer math driven by a seeded generator, so the same
//! `SynthConfig` gives the same incident on every machine and in the browser.
//! Compiled only with the Cargo feature `synth`.

use thiserror::Error;

use crate::bundle::{Bundle, EdgeEntry, ExemplarEntry, SeriesEntry, Window};
use crate::change::{ChangeEvent, ChangeId, ChangeKind, TraceId};
use crate::error::ValidationError;
use crate::ids::{EdgeKey, ServiceId};
use crate::red::RedStats;
use crate::time::{BucketTs, BUCKET_SECS};

/// Every synthetic incident starts here (a multiple of 10, so already a bucket start).
const START_SECS: i64 = 1_700_000_000;
/// The true change happens 15 to 45 seconds before the first faulty bucket
/// (a flag flip takes a while to reach every instance).
const TRUTH_LEAD_MIN_SECS: i64 = 15;
const TRUTH_LEAD_SPREAD_SECS: u64 = 31; // 15..=45
/// The near-miss decoy happens 2 to 10 seconds before the onset: CLOSER in time
/// than the true cause, on a different service. An engine that ranks by time
/// alone picks the decoy; only matching the service finds the truth.
const DECOY_LEAD_MIN_SECS: i64 = 2;
const DECOY_LEAD_SPREAD_SECS: u64 = 9; // 2..=10
/// Far decoys are at least this far (seconds) from the onset.
const FAR_SECS: i64 = 120;
/// Every edge carries at least this many calls per bucket, so statistics
/// stay meaningful even deep in the call graph.
const MIN_EDGE_CALLS: u64 = 20;
/// Mixed into the seed to get a SECOND random stream for the choices only the
/// new scenarios make. The main stream is never touched by them, so the
/// default scenario still rebuilds the original incidents byte for byte.
const SCENARIO_SALT: u64 = 0x5CE4_A21D_0BAD_F00D;
/// With noise on, this share (per mille) of service-buckets gets one blip.
const BLIP_CHANCE_PM: u64 = 150;
/// The error rise of one full fault at its root service, per mille (40%).
const FULL_FAULT_PM: i64 = 400;
/// `Stepwise`: the two stages, and the gap between them in buckets.
const FIRST_STEP_PM: i64 = 250;
const SECOND_STEP_PM: i64 = 150;
const STEP_GAP_BUCKETS: u16 = 15;
/// `TwoSites`: the second service breaks this many buckets after the first.
const TWO_SITES_GAP_BUCKETS: u16 = 20;
/// `Reverted*`: the revert takes effect this many buckets after the fault starts.
const REVERT_GAP_BUCKETS: u16 = 25;
/// `RevertedPartial`: the revert removes 240 of the 400 per mille (60%).
const PARTIAL_REVERT_PM: i64 = 240;
/// `Complex`: the second service breaks this many buckets after the first
/// service's first step, and its revert lands this many buckets after that.
const COMPLEX_SECOND_GAP_BUCKETS: u16 = 10;
const COMPLEX_REVERT_GAP_BUCKETS: u16 = 25;
const NO_INDEPENDENT_PAIR: &str =
    "this call graph has no two independent services; try another seed or more services";

const NAMES: [&str; 12] = [
    "gateway",
    "frontend",
    "cart",
    "checkout",
    "payment",
    "shipping",
    "catalog",
    "email",
    "ads",
    "currency",
    "recommendation",
    "quote",
];

// ----- the random number generator -----

/// SplitMix64: a tiny, well-known pseudo-random generator. Same seed, same
/// sequence, forever and everywhere. We avoid the `rand` crate on purpose: its
/// output may change between versions, and it needs an operating-system random
/// source that does not exist on `wasm32-unknown-unknown`.
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// The next 64 random bits. `wrapping_*` wraps around on overflow on
    /// purpose: the algorithm needs that (unlike `saturating_*`).
    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number in `0..n` (always 0 when `n == 0`). Multiply-shift: treat the
    /// random value as a fraction of 2^64 and scale it by `n`, using 128-bit
    /// math so nothing overflows. Spreads evenly, avoids `%` bias and cost.
    fn below(&mut self, n: u64) -> u64 {
        let wide = u128::from(self.next_u64()) * u128::from(n);
        (wide >> 64) as u64 // the top half is below n, so it always fits
    }

    fn below_usize(&mut self, n: usize) -> usize {
        let n = u64::try_from(n).unwrap_or(u64::MAX);
        usize::try_from(self.below(n)).unwrap_or(0)
    }

    /// True with probability `p / 1000`.
    fn chance_per_mille(&mut self, p: u64) -> bool {
        self.below(1000) < p
    }
}

// ----- public types -----

/// What incident to build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SynthConfig {
    /// Same seed, same incident.
    pub seed: u64,
    /// Number of services, 3 to 12. Service 0 is always `gateway`.
    pub services: u8,
    /// Number of 10-second buckets, 30 to 360.
    pub buckets: u16,
    /// First faulty bucket: at least 10, and at least 10 buckets before the end.
    pub fault_bucket: u16,
    /// Requests entering the gateway per bucket, 20 to 2000.
    pub requests_per_bucket: u32,
    /// What kind of incident to build.
    pub scenario: Scenario,
    /// Isolated error blips: 0 (none, and nothing is drawn) to 1000. With a
    /// value above 0, each service-bucket has a 15% chance of `noise_pm`
    /// extra errors per mille. One blip is noise, which is exactly what the
    /// engine's 3-in-a-row rule and its jump threshold are for.
    pub noise_pm: u64,
}

/// Which kind of incident to build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scenario {
    /// One fault on one service with one true change: the original generator.
    #[default]
    Single,
    /// Two independent services break, 20 buckets apart, each with its own true change.
    TwoSites,
    /// One service gets worse in two stages (+250, then +150 fifteen buckets
    /// later), with a true change for each stage.
    Stepwise,
    /// Two independent services break in the same bucket because of ONE change
    /// that touches both.
    SharedChange,
    /// One service breaks, then a revert takes the whole fault away again.
    RevertedFull,
    /// One service breaks, then a revert takes away 60% of the fault.
    RevertedPartial,
    /// The showcase: one service breaks in two stages, a second one breaks on
    /// its own because of a change that also touches a healthy service, and
    /// that second fault is later reverted in full.
    Complex,
}

impl Scenario {
    /// Every scenario, for tests and for the command-line tool.
    pub const ALL: [Scenario; 7] = [
        Scenario::Single,
        Scenario::TwoSites,
        Scenario::Stepwise,
        Scenario::SharedChange,
        Scenario::RevertedFull,
        Scenario::RevertedPartial,
        Scenario::Complex,
    ];
}

impl Default for SynthConfig {
    fn default() -> Self {
        Self {
            seed: 1,
            services: 8,
            buckets: 90,
            fault_bucket: 60,
            requests_per_bucket: 100,
            scenario: Scenario::Single,
            noise_pm: 0,
        }
    }
}

/// The answer key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Truth {
    /// The service where the first fault was injected (the first site).
    pub root_service: ServiceId,
    /// The change event that caused the first step of the first site.
    pub change_id: ChangeId,
    /// First faulty bucket of the first site.
    pub onset: BucketTs,
    /// Every broken service, ordered by onset then name.
    pub sites: Vec<TruthSite>,
}

/// One service that broke on its own, and what happened to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TruthSite {
    pub service: ServiceId,
    /// First faulty bucket (the start of the first step).
    pub onset: BucketTs,
    /// In time order. A lasting jump in the error rate each.
    pub steps: Vec<TruthStep>,
    /// If a later step undoes part of the fault: how much of it, per mille
    /// (1000 = all of it). `None` when nothing was undone.
    pub recovery_pm: Option<u64>,
}

/// A lasting jump in a site's error rate, and the change that caused it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TruthStep {
    /// First bucket of the step.
    pub at: BucketTs,
    /// Error change at the broken service itself, per mille, before the cap at
    /// 1000. Negative for a step that undoes (part of) the fault.
    pub rise_pm: i64,
    /// The change that caused this step. `SharedChange` gives both sites the same one.
    pub change: ChangeId,
}

/// A generated incident and its answer key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SynthIncident {
    pub bundle: Bundle,
    pub truth: Truth,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SynthError {
    #[error("invalid config: {0}")]
    InvalidConfig(&'static str),

    /// Should never happen: it would mean the generator built an invalid bundle.
    #[error(transparent)]
    Bundle(#[from] ValidationError),
}

// ----- generation -----

/// One call relationship `from -> to`; `pct` is the share of `from`'s traffic
/// that also calls `to`.
struct GraphEdge {
    from: usize,
    to: usize,
    pct: u64,
}

/// What a change is for.
enum Role {
    /// A decoy a few seconds before an onset, on a different service.
    Near,
    /// A decoy far from every onset.
    Far,
    /// A true cause. Holds the indexes of the fault-plan entries it causes.
    True(Vec<usize>),
}

/// A change before it gets its id.
struct Draft {
    at: i64,
    services: Vec<usize>,
    kind: ChangeKind,
    text: String,
    role: Role,
    /// If set: this change undoes the true change of that fault-plan entry.
    reverts_step: Option<usize>,
}

/// One step of a fault: from `from_bucket` on, service `root` fails
/// `magnitude_pm` more per mille, and its callers feel a weaker echo.
struct FaultStep {
    root: usize,
    from_bucket: u16,
    /// Negative undoes (part of) an earlier step of the same service.
    magnitude_pm: i64,
}

/// Build one incident.
pub fn generate(cfg: &SynthConfig) -> Result<SynthIncident, SynthError> {
    check_config(cfg)?;
    let n = usize::from(cfg.services);
    // The MAIN random stream. Its draws must stay exactly as they were, so the
    // `Single` scenario without noise rebuilds the original incidents byte for
    // byte (the shipped sample files depend on it).
    let mut rng = SplitMix64::new(cfg.seed);
    // A SECOND stream for what only the new scenarios need (the second fault
    // and its changes). A separate stream leaves the main one untouched.
    let mut scenario_rng = SplitMix64::new(cfg.seed ^ SCENARIO_SALT);

    // Who calls whom, and each service's normal behaviour.
    let graph = build_graph(&mut rng, n);
    let base_error_pm: Vec<u64> = (0..n).map(|_| 5 + rng.below(11)).collect(); // 0.5%..1.5%
    let base_latency_us: Vec<u64> = (0..n).map(|_| 2_000 + rng.below(48_000)).collect();

    // The first fault: never the gateway, so there is always a caller above it.
    let root = 1 + rng.below_usize(n - 1);
    let plan = plan_faults(cfg, &graph, n, root, &mut scenario_rng)?;
    // How strongly each fault step hits each service (see `fault_effects`).
    let step_effects: Vec<Vec<i64>> = plan
        .iter()
        .map(|step| fault_effects(&graph, n, step.root, step.magnitude_pm))
        .collect();

    let mut series = Vec::new();
    let mut edges = Vec::new();
    let mut exemplars = Vec::new();

    for b in 0..cfg.buckets {
        let bucket = BucketTs::from_unix_secs(START_SECS + i64::from(b) * BUCKET_SECS);

        // How each service behaves in this bucket: its normal self, plus the
        // effect of every fault step that has started, plus (if asked) a blip.
        let mut error_pm: Vec<u64> = Vec::with_capacity(n);
        let mut latency_pct: Vec<u64> = Vec::with_capacity(n);
        for (i, base) in base_error_pm.iter().enumerate() {
            let extra: i64 = plan
                .iter()
                .zip(&step_effects)
                .filter(|(step, _)| b >= step.from_bucket)
                .map(|(_, effects)| effects[i])
                .sum();
            // `&&` stops at the first false: with noise off, nothing is drawn.
            let blip = if cfg.noise_pm > 0 && rng.chance_per_mille(BLIP_CHANCE_PM) {
                i64::try_from(cfg.noise_pm).unwrap_or(0)
            } else {
                0
            };
            let rate = (i64::try_from(*base).unwrap_or(0) + extra + blip).clamp(0, 1000);
            error_pm.push(u64::try_from(rate).unwrap_or(0));
            latency_pct.push(100 + u64::try_from(extra.max(0)).unwrap_or(0) / 2);
        }

        let mut calls_into = vec![0_u64; n];
        let mut service_stats = vec![RedStats::new(); n];

        // The gateway has no caller inside the graph: generate its traffic directly.
        let entering = jitter(&mut rng, u64::from(cfg.requests_per_bucket));
        calls_into[0] = entering;
        for _ in 0..entering {
            let latency = sample_latency(&mut rng, base_latency_us[0], latency_pct[0]);
            let failed = rng.chance_per_mille(error_pm[0]);
            service_stats[0].record(latency, failed);
        }

        // Every other service gets its traffic from the edges that call it.
        // `graph` is ordered by `to`, and callers always have a lower index, so
        // `calls_into[edge.from]` is final by the time we reach this edge.
        for edge in &graph {
            let share = calls_into[edge.from] * edge.pct / 100;
            let calls = jitter(&mut rng, share).max(MIN_EDGE_CALLS);
            calls_into[edge.to] += calls;

            let mut stats = RedStats::new();
            for _ in 0..calls {
                let latency =
                    sample_latency(&mut rng, base_latency_us[edge.to], latency_pct[edge.to]);
                let failed = rng.chance_per_mille(error_pm[edge.to]);
                stats.record(latency, failed);
            }
            // A service's numbers are the sum of the edges calling it, so the
            // two views can never disagree.
            service_stats[edge.to].merge(&stats);

            edges.push(EdgeEntry {
                edge: EdgeKey {
                    caller: ServiceId::new(NAMES[edge.from]),
                    callee: ServiceId::new(NAMES[edge.to]),
                },
                bucket,
                stats,
            });
        }

        for (i, stats) in service_stats.into_iter().enumerate() {
            if stats.count() == 0 {
                continue;
            }
            // Up to 3 example failed-trace ids where there were failures.
            let wanted = stats.errors().min(3);
            if wanted > 0 {
                let mut ids = Vec::new();
                for _ in 0..wanted {
                    ids.push(random_trace_id(&mut rng)?);
                }
                exemplars.push(ExemplarEntry {
                    service: ServiceId::new(NAMES[i]),
                    bucket,
                    error_traces: ids,
                });
            }
            series.push(SeriesEntry {
                service: ServiceId::new(NAMES[i]),
                bucket,
                stats,
            });
        }
    }

    // The suspects: the true causes hidden among decoys.
    let end_secs = START_SECS + i64::from(cfg.buckets) * BUCKET_SECS;
    let (changes, true_ids) = build_changes(
        &mut rng,
        &mut scenario_rng,
        &graph,
        n,
        &plan,
        cfg.scenario,
        end_secs,
    );

    let window = Window {
        start: BucketTs::from_unix_secs(START_SECS),
        end: BucketTs::from_unix_secs(end_secs),
    };
    let bundle = Bundle::new(window, series, edges, changes, exemplars)?;

    let sites = truth_sites(&plan, &true_ids);
    // The plan is never empty, so there is always a first site with a first step.
    let root_service = sites[0].service.clone();
    let change_id = sites[0].steps[0].change.clone();
    let onset = sites[0].onset;
    Ok(SynthIncident {
        bundle,
        truth: Truth {
            root_service,
            change_id,
            onset,
            sites,
        },
    })
}

/// Which services break, when, and how hard. `Single` is one step of 400 on
/// `root`, which is exactly the original generator.
fn plan_faults(
    cfg: &SynthConfig,
    graph: &[GraphEdge],
    n: usize,
    root: usize,
    extra: &mut SplitMix64,
) -> Result<Vec<FaultStep>, SynthError> {
    let first = cfg.fault_bucket;
    let step = |root: usize, from_bucket: u16, magnitude_pm: i64| FaultStep {
        root,
        from_bucket,
        magnitude_pm,
    };
    match cfg.scenario {
        Scenario::Single => Ok(vec![step(root, first, FULL_FAULT_PM)]),
        Scenario::Stepwise => Ok(vec![
            step(root, first, FIRST_STEP_PM),
            step(root, first + STEP_GAP_BUCKETS, SECOND_STEP_PM),
        ]),
        Scenario::RevertedFull => Ok(vec![
            step(root, first, FULL_FAULT_PM),
            step(root, first + REVERT_GAP_BUCKETS, -FULL_FAULT_PM),
        ]),
        Scenario::RevertedPartial => Ok(vec![
            step(root, first, FULL_FAULT_PM),
            step(root, first + REVERT_GAP_BUCKETS, -PARTIAL_REVERT_PM),
        ]),
        Scenario::Complex => {
            let (a, b) = independent_pair(graph, n, root, extra)
                .ok_or(SynthError::InvalidConfig(NO_INDEPENDENT_PAIR))?;
            let second = first + COMPLEX_SECOND_GAP_BUCKETS;
            Ok(vec![
                step(a, first, FIRST_STEP_PM),
                step(a, first + STEP_GAP_BUCKETS, SECOND_STEP_PM),
                step(b, second, FULL_FAULT_PM),
                step(b, second + COMPLEX_REVERT_GAP_BUCKETS, -FULL_FAULT_PM),
            ])
        }
        Scenario::TwoSites | Scenario::SharedChange => {
            let (a, b) = independent_pair(graph, n, root, extra)
                .ok_or(SynthError::InvalidConfig(NO_INDEPENDENT_PAIR))?;
            let second_bucket = if cfg.scenario == Scenario::TwoSites {
                first + TWO_SITES_GAP_BUCKETS
            } else {
                first
            };
            Ok(vec![
                step(a, first, FULL_FAULT_PM),
                step(b, second_bucket, FULL_FAULT_PM),
            ])
        }
    }
}

/// Does service `from` call service `to`, directly or through other services?
fn reaches(graph: &[GraphEdge], n: usize, from: usize, to: usize) -> bool {
    let mut seen = vec![false; n];
    let mut stack = vec![from];
    while let Some(current) = stack.pop() {
        if current == to {
            return true;
        }
        if seen[current] {
            continue;
        }
        seen[current] = true;
        stack.extend(graph.iter().filter(|e| e.from == current).map(|e| e.to));
    }
    false
}

/// Two services (never the gateway) that have nothing to do with each other:
/// neither calls the other, directly or through others. `preferred` is tried
/// first as the first service; if it has no partner, the first service in
/// index order that does is used. `None` if the graph has no such pair (for
/// example a single chain). Draws from `extra` only when it succeeds.
fn independent_pair(
    graph: &[GraphEdge],
    n: usize,
    preferred: usize,
    extra: &mut SplitMix64,
) -> Option<(usize, usize)> {
    let partners_of = |a: usize| -> Vec<usize> {
        (1..n)
            .filter(|&b| b != a && !reaches(graph, n, a, b) && !reaches(graph, n, b, a))
            .collect()
    };
    let mut candidates = vec![preferred];
    candidates.extend((1..n).filter(|&a| a != preferred));
    for a in candidates {
        let partners = partners_of(a);
        if !partners.is_empty() {
            let b = partners[extra.below_usize(partners.len())];
            return Some((a, b));
        }
    }
    None
}

/// The answer key's sites: one per broken service, ordered by onset then name,
/// each with its steps in time order.
fn truth_sites(plan: &[FaultStep], true_ids: &[ChangeId]) -> Vec<TruthSite> {
    // (service index, site) pairs, in the order the plan first mentions them.
    let mut grouped: Vec<(usize, TruthSite)> = Vec::new();
    for (step, change) in plan.iter().zip(true_ids) {
        let at = BucketTs::from_unix_secs(onset_secs(step));
        let truth_step = TruthStep {
            at,
            rise_pm: step.magnitude_pm,
            change: change.clone(),
        };
        match grouped.iter_mut().find(|(root, _)| *root == step.root) {
            Some((_, site)) => site.steps.push(truth_step),
            None => grouped.push((
                step.root,
                TruthSite {
                    service: ServiceId::new(NAMES[step.root]),
                    onset: at,
                    steps: vec![truth_step],
                    recovery_pm: None,
                },
            )),
        }
    }
    let mut sites: Vec<TruthSite> = grouped.into_iter().map(|(_, site)| site).collect();
    for site in &mut sites {
        // How much of the fault later steps took away.
        let up: i64 = site
            .steps
            .iter()
            .map(|s| s.rise_pm)
            .filter(|r| *r > 0)
            .sum();
        let down: i64 = site
            .steps
            .iter()
            .map(|s| -s.rise_pm)
            .filter(|r| *r > 0)
            .sum();
        if up > 0 && down > 0 {
            site.recovery_pm = u64::try_from((down * 1000 / up).min(1000)).ok();
        }
    }
    sites.sort_by(|a, b| (a.onset, &a.service).cmp(&(b.onset, &b.service)));
    sites
}

/// When a fault step starts, in unix seconds.
fn onset_secs(step: &FaultStep) -> i64 {
    START_SECS + i64::from(step.from_bucket) * BUCKET_SECS
}

fn check_config(cfg: &SynthConfig) -> Result<(), SynthError> {
    if !(3..=12).contains(&cfg.services) {
        return Err(SynthError::InvalidConfig("services must be 3 to 12"));
    }
    if !(30..=360).contains(&cfg.buckets) {
        return Err(SynthError::InvalidConfig("buckets must be 30 to 360"));
    }
    if cfg.fault_bucket < 10 || u32::from(cfg.fault_bucket) + 10 > u32::from(cfg.buckets) {
        return Err(SynthError::InvalidConfig(
            "fault_bucket must leave at least 10 buckets before and after",
        ));
    }
    if !(20..=2_000).contains(&cfg.requests_per_bucket) {
        return Err(SynthError::InvalidConfig(
            "requests_per_bucket must be 20 to 2000",
        ));
    }
    if cfg.noise_pm > 1_000 {
        return Err(SynthError::InvalidConfig("noise_pm must be 0 to 1000"));
    }
    // The LAST fault step must also leave 10 buckets after it.
    let last_step_offset = match cfg.scenario {
        Scenario::Single | Scenario::SharedChange => 0,
        Scenario::Stepwise => STEP_GAP_BUCKETS,
        Scenario::TwoSites => TWO_SITES_GAP_BUCKETS,
        Scenario::RevertedFull | Scenario::RevertedPartial => REVERT_GAP_BUCKETS,
        Scenario::Complex => COMPLEX_SECOND_GAP_BUCKETS + COMPLEX_REVERT_GAP_BUCKETS,
    };
    if u32::from(cfg.fault_bucket) + u32::from(last_step_offset) + 10 > u32::from(cfg.buckets) {
        return Err(SynthError::InvalidConfig(
            "the last fault step must leave at least 10 buckets after it",
        ));
    }
    Ok(())
}

/// Random call graph. Every service `i >= 1` gets one caller with a lower
/// index, and sometimes a second one (a "diamond": two paths to the same
/// service, which makes blame ambiguous, as in real systems). Edges only go
/// from lower to higher index, so there are no cycles and everything is
/// reachable from the gateway. The result is ordered by `to`.
fn build_graph(rng: &mut SplitMix64, n: usize) -> Vec<GraphEdge> {
    let mut graph = Vec::new();
    for to in 1..n {
        let first = rng.below_usize(to);
        graph.push(GraphEdge {
            from: first,
            to,
            pct: 30 + rng.below(71), // 30..=100
        });
        if to >= 2 && rng.chance_per_mille(300) {
            let second = rng.below_usize(to);
            if second != first {
                graph.push(GraphEdge {
                    from: second,
                    to,
                    pct: 30 + rng.below(71),
                });
            }
        }
    }
    graph
}

/// How strongly the fault hits each service, in per-mille extra error rate.
/// The root gets `magnitude_pm` (400 is 40%). A service `d` hops above the root
/// gets `magnitude_pm` * 0.7^d. Services that cannot reach the root are
/// untouched (0).
fn fault_effects(graph: &[GraphEdge], n: usize, root: usize, magnitude_pm: i64) -> Vec<i64> {
    // hops[i] = fewest edges from service i down to the root.
    let mut hops: Vec<Option<u32>> = vec![None; n];
    hops[root] = Some(0);
    // Edges go from lower to higher index, so walking down from the root's
    // index finalizes every callee before its callers.
    for caller in (0..root).rev() {
        let nearest = graph
            .iter()
            .filter(|e| e.from == caller)
            .filter_map(|e| hops[e.to])
            .min();
        hops[caller] = nearest.map(|h| h + 1);
    }
    hops.iter()
        .map(|h| match h {
            Some(count) => {
                let mut effect = magnitude_pm;
                for _ in 0..*count {
                    effect = effect * 7 / 10;
                }
                effect
            }
            None => 0,
        })
        .collect()
}

/// `base` plus or minus up to 10%.
fn jitter(rng: &mut SplitMix64, base: u64) -> u64 {
    base * (90 + rng.below(21)) / 100
}

/// One request's latency in microseconds: the service's normal latency, scaled
/// by the fault effect, with natural spread and an occasional 5x outlier.
fn sample_latency(rng: &mut SplitMix64, base_us: u64, percent: u64) -> u64 {
    let spread = 80 + rng.below(40); // 80..=119 %
    let mut latency = base_us * percent / 100 * spread / 100;
    if rng.below(50) == 0 {
        latency = latency.saturating_mul(5);
    }
    latency
}

fn random_trace_id(rng: &mut SplitMix64) -> Result<TraceId, ValidationError> {
    let high = rng.next_u64();
    let low = rng.next_u64();
    TraceId::parse(&format!("{high:016x}{low:016x}"))
}

/// A service index different from `excluded`, chosen evenly.
fn other_service(rng: &mut SplitMix64, n: usize, excluded: usize) -> usize {
    let pick = rng.below_usize(n - 1);
    if pick >= excluded {
        pick + 1
    } else {
        pick
    }
}

/// A moment in the window at least `FAR_SECS` away from the onset.
fn far_time(rng: &mut SplitMix64, start: i64, onset: i64, end: i64) -> i64 {
    let before = (onset - FAR_SECS - start).max(0); // seconds available before
    let after = (end - (onset + FAR_SECS)).max(0); // seconds available after
    let total = u64::try_from(before + after).unwrap_or(1);
    let pick = i64::try_from(rng.below(total)).unwrap_or(0);
    if pick < before {
        start + pick
    } else {
        onset + FAR_SECS + (pick - before)
    }
}

fn kind_label(kind: ChangeKind) -> &'static str {
    match kind {
        ChangeKind::FeatureFlag => "flag toggle",
        ChangeKind::Deploy => "deploy",
        ChangeKind::Config => "config change",
        ChangeKind::Other => "change",
    }
}

fn names_of(services: &[usize]) -> String {
    let names: Vec<&str> = services.iter().map(|&i| NAMES[i]).collect();
    names.join("+")
}

/// Seconds between a true change and the step it causes (15 to 45).
fn truth_lead(rng: &mut SplitMix64) -> i64 {
    TRUTH_LEAD_MIN_SECS + i64::try_from(rng.below(TRUTH_LEAD_SPREAD_SECS)).unwrap_or(0)
}

/// Seconds between a near-miss decoy and the onset (2 to 10).
fn decoy_lead(rng: &mut SplitMix64) -> i64 {
    DECOY_LEAD_MIN_SECS + i64::try_from(rng.below(DECOY_LEAD_SPREAD_SECS)).unwrap_or(0)
}

/// Put `draft` at a random place in the list, so its id gives nothing away.
fn insert_anywhere(drafts: &mut Vec<Draft>, rng: &mut SplitMix64, draft: Draft) {
    let position = rng.below_usize(drafts.len() + 1);
    drafts.insert(position, draft);
}

/// The true causes plus decoys, in random order, with ids that do not reveal
/// which one is true. Returns the changes and, for each entry of the fault
/// plan, the id of the change that causes it.
///
/// The draws from `rng` for the first fault are exactly the original ones.
/// Everything only the new scenarios need comes from `extra`.
fn build_changes(
    rng: &mut SplitMix64,
    extra: &mut SplitMix64,
    graph: &[GraphEdge],
    n: usize,
    plan: &[FaultStep],
    scenario: Scenario,
    end_secs: i64,
) -> (Vec<ChangeEvent>, Vec<ChangeId>) {
    let root = plan[0].root;
    let onset = onset_secs(&plan[0]);
    let mut drafts: Vec<Draft> = Vec::new();

    // Near-miss decoy: a different service, 2 to 10 seconds before the onset,
    // i.e. closer in time than the true cause. It forces the analyzer to match
    // the SERVICE, not just the time.
    let near_service = other_service(rng, n, root);
    let lead = decoy_lead(rng);
    drafts.push(Draft {
        at: onset - lead,
        services: vec![near_service],
        kind: ChangeKind::Deploy,
        text: format!("deploy {}", NAMES[near_service]),
        role: Role::Near,
        reverts_step: None,
    });

    // Far decoys: one or two, at least two minutes from the onset. They may
    // touch the root service, and may touch two services.
    for _ in 0..(1 + rng.below_usize(2)) {
        let at = far_time(rng, START_SECS, onset, end_secs);
        let first = rng.below_usize(n);
        let mut services = vec![first];
        if rng.chance_per_mille(300) {
            services.push(other_service(rng, n, first));
        }
        let kind = match rng.below(3) {
            0 => ChangeKind::Deploy,
            1 => ChangeKind::Config,
            _ => ChangeKind::FeatureFlag,
        };
        let text = format!("{} {}", kind_label(kind), names_of(&services));
        drafts.push(Draft {
            at,
            services,
            kind,
            text,
            role: Role::Far,
            reverts_step: None,
        });
    }

    // The true cause, inserted at a random position so its id gives nothing away.
    let lead = truth_lead(rng);
    let truth_position = rng.below_usize(drafts.len() + 1);
    drafts.insert(
        truth_position,
        Draft {
            at: onset - lead,
            services: vec![root],
            kind: ChangeKind::FeatureFlag,
            text: format!("{}-fault: off -> on", NAMES[root]),
            role: Role::True(vec![0]),
            reverts_step: None,
        },
    );

    if scenario != Scenario::Single {
        add_scenario_changes(&mut drafts, extra, graph, n, plan, scenario);
    }

    // The true change of each plan entry. The `0` fallback cannot happen: every
    // entry has a true draft (a test checks the answer key against the bundle).
    let true_ids: Vec<ChangeId> = (0..plan.len())
        .map(|k| {
            let position = drafts
                .iter()
                .position(|d| matches!(&d.role, Role::True(ks) if ks.contains(&k)));
            ChangeId::new(format!("chg-{}", position.unwrap_or(0)))
        })
        .collect();

    let changes = drafts
        .into_iter()
        .enumerate()
        .map(|(i, draft)| ChangeEvent {
            id: ChangeId::new(format!("chg-{i}")),
            at_unix_secs: draft.at,
            services: draft
                .services
                .iter()
                .map(|&s| ServiceId::new(NAMES[s]))
                .collect(),
            kind: draft.kind,
            description: draft.text,
            reverts: draft.reverts_step.and_then(|k| true_ids.get(k).cloned()),
            source: None,
        })
        .collect();

    (changes, true_ids)
}

/// Changes only the new scenarios have: the second true change (or a true
/// change widened to two services), and the cleanup that keeps the answer
/// key unambiguous. Every random choice here uses `extra`.
fn add_scenario_changes(
    drafts: &mut Vec<Draft>,
    extra: &mut SplitMix64,
    graph: &[GraphEdge],
    n: usize,
    plan: &[FaultStep],
    scenario: Scenario,
) {
    let roots: Vec<usize> = plan.iter().map(|s| s.root).collect();
    let quiet: Vec<usize> = (0..n).filter(|i| !roots.contains(i)).collect();

    // 1. A near-miss decoy on a broken service would compete with a true
    //    change, so move it to a service that stays healthy. (n >= 3 and at
    //    most two roots, so `quiet` is never empty.)
    for draft in drafts.iter_mut() {
        let is_near = matches!(draft.role, Role::Near);
        if is_near && draft.services.iter().any(|s| roots.contains(s)) && !quiet.is_empty() {
            let pick = quiet[extra.below_usize(quiet.len())];
            draft.services = vec![pick];
            draft.text = format!("deploy {}", NAMES[pick]);
        }
    }

    // 2. A far decoy on a broken service must not land within two minutes
    //    before any of that service's steps.
    drafts.retain(|d| {
        let is_far = matches!(d.role, Role::Far);
        !is_far
            || !plan.iter().any(|step| {
                let at = onset_secs(step);
                d.services.contains(&step.root) && d.at >= at - FAR_SECS && d.at <= at + BUCKET_SECS
            })
    });

    // 3. What each scenario adds.
    match scenario {
        Scenario::Single => {}
        Scenario::Stepwise => {
            // The second stage has its own true change on the same service.
            let step = &plan[1];
            let lead = truth_lead(extra);
            let draft = Draft {
                at: onset_secs(step) - lead,
                services: vec![step.root],
                kind: ChangeKind::FeatureFlag,
                text: format!("{}-fault: stage 2", NAMES[step.root]),
                role: Role::True(vec![1]),
                reverts_step: None,
            };
            insert_anywhere(drafts, extra, draft);
        }
        Scenario::TwoSites => {
            // The second service gets its own near-miss decoy and its own true change.
            let step = &plan[1];
            let near = if quiet.is_empty() {
                None
            } else {
                Some(quiet[extra.below_usize(quiet.len())])
            };
            if let Some(service) = near {
                let lead = decoy_lead(extra);
                let draft = Draft {
                    at: onset_secs(step) - lead,
                    services: vec![service],
                    kind: ChangeKind::Deploy,
                    text: format!("deploy {}", NAMES[service]),
                    role: Role::Near,
                    reverts_step: None,
                };
                insert_anywhere(drafts, extra, draft);
            }
            let lead = truth_lead(extra);
            let draft = Draft {
                at: onset_secs(step) - lead,
                services: vec![step.root],
                kind: ChangeKind::FeatureFlag,
                text: format!("{}-fault: off -> on", NAMES[step.root]),
                role: Role::True(vec![1]),
                reverts_step: None,
            };
            insert_anywhere(drafts, extra, draft);
        }
        Scenario::RevertedFull | Scenario::RevertedPartial => {
            // The revert: a change that turns the fault off again, 15 to 45
            // seconds before the recovery shows in the numbers.
            let step = &plan[1];
            let lead = truth_lead(extra);
            let draft = Draft {
                at: onset_secs(step) - lead,
                services: vec![step.root],
                kind: ChangeKind::FeatureFlag,
                text: format!("{}-fault: on -> off", NAMES[step.root]),
                role: Role::True(vec![1]),
                reverts_step: Some(0),
            };
            insert_anywhere(drafts, extra, draft);
        }
        Scenario::Complex => {
            // plan: 0 and 1 are the two stages of site A (entry 0 already has
            // its change), 2 and 3 are the start and the revert of site B.
            let (a, b) = (plan[0].root, plan[2].root);
            let lead = truth_lead(extra);
            insert_anywhere(
                drafts,
                extra,
                Draft {
                    at: onset_secs(&plan[1]) - lead,
                    services: vec![a],
                    kind: ChangeKind::FeatureFlag,
                    text: format!("{}-fault: stage 2", NAMES[a]),
                    role: Role::True(vec![1]),
                    reverts_step: None,
                },
            );
            // A near-miss decoy for site B, on a service that stays healthy.
            if !quiet.is_empty() {
                let service = quiet[extra.below_usize(quiet.len())];
                let lead = decoy_lead(extra);
                insert_anywhere(
                    drafts,
                    extra,
                    Draft {
                        at: onset_secs(&plan[2]) - lead,
                        services: vec![service],
                        kind: ChangeKind::Deploy,
                        text: format!("deploy {}", NAMES[service]),
                        role: Role::Near,
                        reverts_step: None,
                    },
                );
            }
            // B's cause is a deploy that also touches a healthy service that
            // has nothing to do with A or B. That service must not be blamed.
            let bystanders: Vec<usize> = quiet
                .iter()
                .copied()
                .filter(|&q| {
                    q != 0
                        && ![a, b]
                            .iter()
                            .any(|&r| reaches(graph, n, q, r) || reaches(graph, n, r, q))
                })
                .collect();
            let mut services = vec![b];
            if !bystanders.is_empty() {
                services.push(bystanders[extra.below_usize(bystanders.len())]);
            }
            let lead = truth_lead(extra);
            let text = format!("deploy {}", names_of(&services));
            insert_anywhere(
                drafts,
                extra,
                Draft {
                    at: onset_secs(&plan[2]) - lead,
                    services,
                    kind: ChangeKind::Deploy,
                    text,
                    role: Role::True(vec![2]),
                    reverts_step: None,
                },
            );
            // The revert of that deploy.
            let lead = truth_lead(extra);
            insert_anywhere(
                drafts,
                extra,
                Draft {
                    at: onset_secs(&plan[3]) - lead,
                    services: vec![b],
                    kind: ChangeKind::Deploy,
                    text: format!("rollback {}", NAMES[b]),
                    role: Role::True(vec![3]),
                    reverts_step: Some(2),
                },
            );
        }
        Scenario::SharedChange => {
            // The one true change now touches both broken services.
            for draft in drafts.iter_mut() {
                if let Role::True(ks) = &mut draft.role {
                    if ks.contains(&0) {
                        ks.push(1);
                        draft.services.push(plan[1].root);
                        draft.text = format!("{}-fault: off -> on", names_of(&draft.services));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::collections::BTreeMap;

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

    /// Random valid configs, kept small so tests stay fast.
    fn arb_config() -> impl Strategy<Value = SynthConfig> {
        (any::<u64>(), 3_u8..=12, 30_u16..=60, 20_u32..=60)
            .prop_flat_map(|(seed, services, buckets, requests)| {
                (
                    Just(seed),
                    Just(services),
                    Just(buckets),
                    10_u16..=(buckets - 10),
                    Just(requests),
                )
            })
            .prop_map(|(seed, services, buckets, fault, requests)| {
                config(seed, services, buckets, fault, requests)
            })
    }

    fn incident(cfg: &SynthConfig) -> SynthIncident {
        generate(cfg).expect("config is valid")
    }

    /// Service name -> (errors, count).
    type Totals = BTreeMap<String, (u64, u64)>;

    /// Totals per service for buckets before the onset, and from the onset on.
    fn error_totals(inc: &SynthIncident) -> (Totals, Totals) {
        let mut before = Totals::new();
        let mut after = Totals::new();
        for entry in inc.bundle.series() {
            let target = if entry.bucket >= inc.truth.onset {
                &mut after
            } else {
                &mut before
            };
            let slot = target
                .entry(entry.service.as_str().to_owned())
                .or_insert((0, 0));
            slot.0 += entry.stats.errors();
            slot.1 += entry.stats.count();
        }
        (before, after)
    }

    // ----- the random number generator -----

    /// The two sample files shipped with the viewer were made by this generator.
    /// If its output for those settings ever changes, spec 07 broke the
    /// promise that single-culprit incidents stay exactly as they were.
    /// (The settings are the recipe: shop = seed 11 with defaults; big = seed 5,
    /// 11 services, 120 buckets, fault at bucket 70, 100 requests.)
    #[test]
    fn the_generator_still_reproduces_the_shipped_samples() {
        let shop = SynthConfig {
            seed: 11,
            ..SynthConfig::default()
        };
        let big = SynthConfig {
            seed: 5,
            services: 11,
            buckets: 120,
            fault_bucket: 70,
            requests_per_bucket: 100,
            ..SynthConfig::default()
        };
        let shipped: [(&str, &[u8], SynthConfig); 2] = [
            (
                "shop-outage",
                include_bytes!("../../../web/public/samples/shop-outage.autopsy"),
                shop,
            ),
            (
                "big-outage",
                include_bytes!("../../../web/public/samples/big-outage.autopsy"),
                big,
            ),
        ];
        for (name, bytes, cfg) in shipped {
            let on_disk = crate::codec::decode(bytes).expect("the shipped sample decodes");
            let regenerated = generate(&cfg).expect("valid config").bundle;
            assert_eq!(
                regenerated, on_disk,
                "{name} no longer regenerates identically"
            );
        }
    }

    // ----- scenarios and noise (spec 07, task 10.2) -----

    fn scenario_config(seed: u64, scenario: Scenario) -> SynthConfig {
        SynthConfig {
            seed,
            services: 10,
            buckets: 100,
            fault_bucket: 40,
            requests_per_bucket: 100,
            scenario,
            noise_pm: 0,
        }
    }

    /// Does `from` call `to`, directly or through others? Read from the
    /// BUNDLE's edges, not from the generator's private graph, so the test
    /// checks the data that ships.
    fn calls(bundle: &Bundle, from: &str, to: &str) -> bool {
        let mut seen = std::collections::BTreeSet::new();
        let mut stack = vec![from.to_owned()];
        while let Some(current) = stack.pop() {
            if current == to {
                return true;
            }
            if !seen.insert(current.clone()) {
                continue;
            }
            for e in bundle.edges() {
                if e.edge.caller.as_str() == current {
                    stack.push(e.edge.callee.as_str().to_owned());
                }
            }
        }
        false
    }

    /// Pooled error rate (per mille) of one service over bucket numbers `[from, to)`.
    fn pooled_rate_pm(inc: &SynthIncident, service: &str, from: u16, to: u16) -> u64 {
        let lo = START_SECS + i64::from(from) * BUCKET_SECS;
        let hi = START_SECS + i64::from(to) * BUCKET_SECS;
        let (mut errors, mut count) = (0_u64, 0_u64);
        for e in inc.bundle.series() {
            let t = e.bucket.secs();
            if e.service.as_str() == service && t >= lo && t < hi {
                errors += e.stats.errors();
                count += e.stats.count();
            }
        }
        if count == 0 {
            0
        } else {
            errors * 1000 / count
        }
    }

    fn bucket_number(at: BucketTs) -> u16 {
        u16::try_from((at.secs() - START_SECS) / BUCKET_SECS).expect("inside the window")
    }

    fn change_of<'a>(inc: &'a SynthIncident, id: &ChangeId) -> &'a ChangeEvent {
        inc.bundle
            .changes()
            .iter()
            .find(|c| &c.id == id)
            .expect("the answer key names a change that is in the bundle")
    }

    /// A true change touches its service and comes 15 to 45 s before its step.
    fn assert_true_change_fits(inc: &SynthIncident, site: &TruthSite, step: &TruthStep) {
        let change = change_of(inc, &step.change);
        assert!(change.services.contains(&site.service));
        let lead = step.at.secs() - change.at_unix_secs;
        assert!((15..=45).contains(&lead), "lead {lead}");
    }

    #[test]
    fn the_default_scenario_is_single_without_noise() {
        let cfg = SynthConfig::default();
        assert_eq!(cfg.scenario, Scenario::Single);
        assert_eq!(cfg.noise_pm, 0);
    }

    #[test]
    fn a_single_incident_has_one_site_with_one_step() {
        let inc = incident(&SynthConfig::default());
        let truth = &inc.truth;
        assert_eq!(truth.sites.len(), 1);
        let site = &truth.sites[0];
        assert_eq!(site.service, truth.root_service);
        assert_eq!(site.onset, truth.onset);
        assert_eq!(site.steps.len(), 1);
        assert_eq!(site.steps[0].at, truth.onset);
        assert_eq!(site.steps[0].rise_pm, 400);
        assert_eq!(site.steps[0].change, truth.change_id);
    }

    #[test]
    fn two_sites_are_independent_and_break_20_buckets_apart() {
        for seed in 0..40 {
            let inc = incident(&scenario_config(seed, Scenario::TwoSites));
            let sites = &inc.truth.sites;
            assert_eq!(sites.len(), 2, "seed {seed}");
            let (a, b) = (&sites[0], &sites[1]);
            assert_ne!(a.service, b.service, "seed {seed}");
            assert_eq!(b.onset.secs() - a.onset.secs(), 20 * BUCKET_SECS);
            // Neither calls the other, so neither is a victim of the other.
            assert!(
                !calls(&inc.bundle, a.service.as_str(), b.service.as_str()),
                "seed {seed}"
            );
            assert!(
                !calls(&inc.bundle, b.service.as_str(), a.service.as_str()),
                "seed {seed}"
            );
            // Each has its own true change.
            assert_ne!(a.steps[0].change, b.steps[0].change, "seed {seed}");
            for site in sites {
                assert_true_change_fits(&inc, site, &site.steps[0]);
            }
            // The numbers show both faults, and B is healthy until its own onset.
            let (fa, fb) = (bucket_number(a.onset), bucket_number(b.onset));
            assert!(
                pooled_rate_pm(&inc, a.service.as_str(), fa, fa + 10) >= 300,
                "seed {seed}"
            );
            assert!(
                pooled_rate_pm(&inc, b.service.as_str(), fb - 15, fb) < 80,
                "seed {seed}"
            );
            assert!(
                pooled_rate_pm(&inc, b.service.as_str(), fb, fb + 10) >= 300,
                "seed {seed}"
            );
        }
    }

    #[test]
    fn a_stepwise_incident_gets_worse_in_two_stages_with_a_change_each() {
        for seed in 0..40 {
            let inc = incident(&scenario_config(seed, Scenario::Stepwise));
            assert_eq!(inc.truth.sites.len(), 1, "seed {seed}");
            let site = &inc.truth.sites[0];
            assert_eq!(site.steps.len(), 2);
            assert_eq!(site.steps[0].rise_pm, 250);
            assert_eq!(site.steps[1].rise_pm, 150);
            assert_eq!(
                site.steps[1].at.secs() - site.steps[0].at.secs(),
                15 * BUCKET_SECS
            );
            assert_ne!(site.steps[0].change, site.steps[1].change);
            for step in &site.steps {
                assert_true_change_fits(&inc, site, step);
            }
            // Two plateaus in the numbers: about 25% after the first step, 40% after the second.
            let (s1, s2) = (
                bucket_number(site.steps[0].at),
                bucket_number(site.steps[1].at),
            );
            let service = site.service.as_str();
            let first = pooled_rate_pm(&inc, service, s1 + 2, s2);
            let second = pooled_rate_pm(&inc, service, s2 + 2, 100);
            assert!(
                (200..=330).contains(&first),
                "seed {seed}: first plateau {first}"
            );
            assert!(
                (350..=480).contains(&second),
                "seed {seed}: second plateau {second}"
            );
        }
    }

    #[test]
    fn a_shared_change_breaks_two_services_at_once() {
        for seed in 0..40 {
            let inc = incident(&scenario_config(seed, Scenario::SharedChange));
            let sites = &inc.truth.sites;
            assert_eq!(sites.len(), 2, "seed {seed}");
            assert_eq!(sites[0].onset, sites[1].onset);
            assert_eq!(sites[0].steps[0].change, sites[1].steps[0].change);
            let change = change_of(&inc, &sites[0].steps[0].change);
            let touched: std::collections::BTreeSet<&str> =
                change.services.iter().map(ServiceId::as_str).collect();
            let broken: std::collections::BTreeSet<&str> =
                sites.iter().map(|s| s.service.as_str()).collect();
            assert_eq!(touched, broken, "seed {seed}");
            let f = bucket_number(sites[0].onset);
            for site in sites {
                assert!(
                    pooled_rate_pm(&inc, site.service.as_str(), f, f + 10) >= 300,
                    "seed {seed}"
                );
            }
            assert!(!calls(
                &inc.bundle,
                sites[0].service.as_str(),
                sites[1].service.as_str()
            ));
            assert!(!calls(
                &inc.bundle,
                sites[1].service.as_str(),
                sites[0].service.as_str()
            ));
        }
    }

    /// The answer key must be unambiguous: no other change on a broken service
    /// may sit within two minutes before one of its steps.
    #[test]
    fn no_decoy_competes_with_a_true_change_in_any_scenario() {
        for scenario in Scenario::ALL.into_iter().skip(1) {
            for seed in 0..30 {
                let inc = incident(&scenario_config(seed, scenario));
                for site in &inc.truth.sites {
                    for step in &site.steps {
                        let (lo, hi) = (step.at.secs() - FAR_SECS, step.at.secs() + BUCKET_SECS);
                        for c in inc.bundle.changes() {
                            let is_true_for_site = site.steps.iter().any(|s| s.change == c.id);
                            let competes = c.services.contains(&site.service)
                                && (lo..=hi).contains(&c.at_unix_secs)
                                && !is_true_for_site;
                            assert!(
                                !competes,
                                "{scenario:?} seed {seed}: {} competes",
                                c.id.as_str()
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_reverted_incident_has_a_fault_then_a_revert_that_undoes_it() {
        for (scenario, undone, recovery, after_range) in [
            (Scenario::RevertedFull, 400, 1000, 0..=60),
            (Scenario::RevertedPartial, 240, 600, 120..=230),
        ] {
            for seed in 0..30 {
                let inc = incident(&scenario_config(seed, scenario));
                assert_eq!(inc.truth.sites.len(), 1, "{scenario:?} seed {seed}");
                let site = &inc.truth.sites[0];
                assert_eq!(site.steps.len(), 2);
                assert_eq!(site.steps[0].rise_pm, 400);
                assert_eq!(site.steps[1].rise_pm, -undone);
                assert_eq!(site.recovery_pm, Some(recovery));
                // The second change undoes the first, later, on the same service.
                let cause = change_of(&inc, &site.steps[0].change);
                let revert = change_of(&inc, &site.steps[1].change);
                assert_eq!(revert.reverts.as_ref(), Some(&cause.id), "seed {seed}");
                assert!(revert.at_unix_secs > cause.at_unix_secs);
                assert_true_change_fits(&inc, site, &site.steps[0]);
                assert_true_change_fits(&inc, site, &site.steps[1]);
                // In the numbers: about 41% while broken, then back to normal (or 17%).
                let (f, r) = (
                    bucket_number(site.steps[0].at),
                    bucket_number(site.steps[1].at),
                );
                let service = site.service.as_str();
                assert!(
                    pooled_rate_pm(&inc, service, f + 2, r) >= 330,
                    "{scenario:?} seed {seed}"
                );
                let after = pooled_rate_pm(&inc, service, r + 2, 100);
                assert!(
                    after_range.contains(&after),
                    "{scenario:?} seed {seed}: after {after}"
                );
            }
        }
        // Other scenarios undo nothing.
        for scenario in [Scenario::Single, Scenario::Stepwise, Scenario::TwoSites] {
            let inc = incident(&scenario_config(2, scenario));
            assert!(inc.truth.sites.iter().all(|s| s.recovery_pm.is_none()));
            assert!(inc.bundle.changes().iter().all(|c| c.reverts.is_none()));
        }
    }

    #[test]
    fn every_scenario_is_deterministic() {
        for scenario in Scenario::ALL {
            for seed in 0..5 {
                let cfg = scenario_config(seed, scenario);
                assert_eq!(generate(&cfg), generate(&cfg), "{scenario:?} seed {seed}");
            }
        }
    }

    #[test]
    fn noise_adds_isolated_blips_and_no_noise_adds_none() {
        let quiet = incident(&scenario_config(3, Scenario::Single));
        let noisy = incident(&SynthConfig {
            noise_pm: 130,
            ..scenario_config(3, Scenario::Single)
        });
        let onset = quiet.truth.onset;
        // Healthy service-buckets whose error rate is at least 13%.
        let blips = |inc: &SynthIncident| {
            inc.bundle
                .series()
                .iter()
                .filter(|e| e.bucket < onset && e.stats.count() >= 20)
                .filter(|e| e.stats.errors() * 1000 / e.stats.count() >= 130)
                .count()
        };
        assert!(blips(&quiet) < 8, "quiet: {}", blips(&quiet));
        assert!(blips(&noisy) > 20, "noisy: {}", blips(&noisy));
        assert_ne!(quiet.bundle, noisy.bundle);
        // The first fault is chosen before any noise is drawn.
        assert_eq!(quiet.truth.root_service, noisy.truth.root_service);
        assert_eq!(quiet.truth.onset, noisy.truth.onset);
    }

    #[test]
    fn scenarios_need_room_after_the_last_fault() {
        let with = |scenario, fault| SynthConfig {
            fault_bucket: fault,
            buckets: 60,
            ..scenario_config(1, scenario)
        };
        assert!(check_config(&with(Scenario::Single, 50)).is_ok());
        assert!(check_config(&with(Scenario::Single, 51)).is_err());
        // two sites: the second fault is 20 buckets later, then 10 more buckets
        assert!(check_config(&with(Scenario::TwoSites, 30)).is_ok());
        assert!(check_config(&with(Scenario::TwoSites, 31)).is_err());
        // stepwise: 15 buckets later
        assert!(check_config(&with(Scenario::Stepwise, 35)).is_ok());
        assert!(check_config(&with(Scenario::Stepwise, 36)).is_err());
        let noise = |pm| SynthConfig {
            noise_pm: pm,
            ..scenario_config(1, Scenario::Single)
        };
        assert!(check_config(&noise(1_000)).is_ok());
        assert!(check_config(&noise(1_001)).is_err());
    }

    #[test]
    fn independent_pairs_come_from_graphs_with_separate_branches() {
        let edge = |from, to| GraphEdge { from, to, pct: 100 };
        let mut rng = SplitMix64::new(1);
        // 0 -> 1 -> 2 -> 3 is one chain: any two services are related.
        let chain = [edge(0, 1), edge(1, 2), edge(2, 3)];
        assert_eq!(independent_pair(&chain, 4, 2, &mut rng), None);
        // 0 -> 1 and 0 -> 2: two separate branches.
        let fork = [edge(0, 1), edge(0, 2)];
        assert_eq!(independent_pair(&fork, 3, 1, &mut rng), Some((1, 2)));
        // 1 calls both 2 and 3, so 1 has no partner; the search falls back to
        // the first service that has one: 2 and 3 are siblings.
        let sibling = [edge(0, 1), edge(1, 2), edge(1, 3)];
        assert_eq!(independent_pair(&sibling, 4, 1, &mut rng), Some((2, 3)));
    }

    #[test]
    fn fault_effects_scale_with_the_magnitude_and_fade_with_distance() {
        // 0 -> 1 -> 2
        let graph = [
            GraphEdge {
                from: 0,
                to: 1,
                pct: 100,
            },
            GraphEdge {
                from: 1,
                to: 2,
                pct: 100,
            },
        ];
        // 400, then 30% less per hop up the call chain.
        assert_eq!(fault_effects(&graph, 3, 2, 400), vec![196, 280, 400]);
        assert_eq!(fault_effects(&graph, 3, 2, 250), vec![122, 175, 250]);
        // A fault at service 1 does not touch its callee, service 2.
        assert_eq!(fault_effects(&graph, 3, 1, 250), vec![175, 250, 0]);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]

        // S1: every scenario gives a valid bundle and a consistent answer key,
        // with or without noise. The only allowed error is "no independent pair".
        #[test]
        fn every_scenario_gives_a_valid_bundle_and_a_consistent_key(
            seed in any::<u64>(),
            which in 0_usize..6,
            noisy in any::<bool>(),
        ) {
            let scenario = Scenario::ALL[which];
            let cfg = SynthConfig {
                noise_pm: if noisy { 130 } else { 0 },
                ..scenario_config(seed, scenario)
            };
            match generate(&cfg) {
                Err(e) => prop_assert_eq!(e, SynthError::InvalidConfig(NO_INDEPENDENT_PAIR)),
                Ok(inc) => {
                    let bytes = inc.bundle.encode().expect("encodes");
                    prop_assert_eq!(&Bundle::decode(&bytes).expect("decodes"), &inc.bundle);
                    let sites = &inc.truth.sites;
                    prop_assert!(!sites.is_empty());
                    prop_assert!(sites.windows(2).all(|w| (w[0].onset, &w[0].service) <= (w[1].onset, &w[1].service)));
                    prop_assert_eq!(&sites[0].service, &inc.truth.root_service);
                    for site in sites {
                        prop_assert!(!site.steps.is_empty());
                        prop_assert_eq!(site.steps[0].at, site.onset);
                        prop_assert!(site.steps.windows(2).all(|w| w[0].at < w[1].at));
                        prop_assert!(inc.bundle.series().iter().any(|e| e.service == site.service));
                        for step in &site.steps {
                            let change = inc.bundle.changes().iter().find(|c| c.id == step.change);
                            prop_assert!(change.is_some());
                            let change = change.expect("checked above");
                            prop_assert!(change.services.contains(&site.service));
                            prop_assert!(change.at_unix_secs < step.at.secs());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn splitmix64_matches_the_published_sequence_for_seed_zero() {
        // Reference values from the SplitMix64 specification (seed 0).
        let mut rng = SplitMix64::new(0);
        assert_eq!(rng.next_u64(), 0xE220_A839_7B1D_CDAF);
        assert_eq!(rng.next_u64(), 0x6E78_9E6A_A1B9_65F4);
        assert_eq!(rng.next_u64(), 0x06C4_5D18_8009_454F);
    }

    #[test]
    fn same_seed_same_sequence() {
        let mut a = SplitMix64::new(42);
        let mut b = SplitMix64::new(42);
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
    }

    #[test]
    fn below_zero_is_zero() {
        assert_eq!(SplitMix64::new(7).below(0), 0);
    }

    proptest! {
        #[test]
        fn below_stays_below(seed in any::<u64>(), n in 1_u64..=u64::MAX) {
            let mut rng = SplitMix64::new(seed);
            for _ in 0..20 {
                prop_assert!(rng.below(n) < n);
            }
        }
    }

    // ----- configuration -----

    #[test]
    fn the_smallest_and_boundary_configs_work() {
        assert!(generate(&config(1, 3, 30, 10, 20)).is_ok());
        assert!(generate(&config(1, 3, 30, 20, 20)).is_ok()); // fault = buckets - 10
        assert!(generate(&config(1, 12, 40, 15, 20)).is_ok());
    }

    #[test]
    fn out_of_range_configs_are_rejected() {
        let bad = [
            config(1, 2, 90, 60, 100),   // too few services
            config(1, 13, 90, 60, 100),  // too many services
            config(1, 8, 29, 10, 100),   // too few buckets
            config(1, 8, 361, 60, 100),  // too many buckets
            config(1, 8, 90, 9, 100),    // fault too early
            config(1, 8, 90, 81, 100),   // fault too late (needs 10 buckets after)
            config(1, 8, 90, 60, 19),    // too little traffic
            config(1, 8, 90, 60, 2_001), // too much traffic
        ];
        for cfg in bad {
            assert!(
                matches!(generate(&cfg), Err(SynthError::InvalidConfig(_))),
                "should reject {cfg:?}"
            );
        }
        assert!(generate(&config(1, 8, 90, 80, 100)).is_ok()); // 80 + 10 == 90 is allowed
    }

    // ----- the generated incident -----

    #[test]
    fn the_default_incident_is_valid_and_fits_the_size_budget() {
        let inc = incident(&SynthConfig::default());
        let bytes = inc.bundle.encode().expect("encodes");
        assert!(
            bytes.len() < 500 * 1024,
            "default bundle is {} bytes, budget is 500 KiB",
            bytes.len()
        );
        assert_eq!(Bundle::decode(&bytes).expect("decodes"), inc.bundle);
    }

    #[test]
    fn different_seeds_give_different_incidents() {
        let a = incident(&config(1, 8, 90, 60, 100));
        let b = incident(&config(2, 8, 90, 60, 100));
        assert_ne!(a.bundle, b.bundle);
    }

    #[test]
    fn every_service_is_reachable_and_edges_point_downward() {
        for seed in 0..30 {
            let inc = incident(&config(seed, 10, 30, 15, 20));
            let index_of = |name: &str| NAMES.iter().position(|n| *n == name);
            let mut has_caller = [false; 12];
            for e in inc.bundle.edges() {
                let from = index_of(e.edge.caller.as_str()).expect("known name");
                let to = index_of(e.edge.callee.as_str()).expect("known name");
                assert!(from < to, "edges go from lower to higher index");
                has_caller[to] = true;
            }
            for (i, reached) in has_caller.iter().enumerate().take(10).skip(1) {
                assert!(reached, "service {i} has no caller (seed {seed})");
            }
        }
    }

    #[test]
    fn some_seeds_contain_a_diamond_two_callers_for_one_service() {
        let found = (0..60).any(|seed| {
            let inc = incident(&config(seed, 10, 30, 15, 20));
            let mut callers: BTreeMap<&str, std::collections::BTreeSet<&str>> = BTreeMap::new();
            for e in inc.bundle.edges() {
                callers
                    .entry(e.edge.callee.as_str())
                    .or_default()
                    .insert(e.edge.caller.as_str());
            }
            callers.values().any(|set| set.len() >= 2)
        });
        assert!(found);
    }

    #[test]
    fn a_services_numbers_equal_the_sum_of_the_edges_calling_it() {
        let inc = incident(&SynthConfig::default());
        let mut from_edges: BTreeMap<(String, i64), (u64, u64)> = BTreeMap::new();
        for e in inc.bundle.edges() {
            let slot = from_edges
                .entry((e.edge.callee.as_str().to_owned(), e.bucket.secs()))
                .or_insert((0, 0));
            slot.0 += e.stats.count();
            slot.1 += e.stats.errors();
        }
        let mut checked = 0;
        for s in inc.bundle.series() {
            if s.service.as_str() == "gateway" {
                continue; // no caller inside the graph
            }
            let expected = from_edges
                .get(&(s.service.as_str().to_owned(), s.bucket.secs()))
                .expect("service with traffic has incoming edges");
            assert_eq!((s.stats.count(), s.stats.errors()), *expected);
            checked += 1;
        }
        assert!(checked > 100);
    }

    #[test]
    fn exemplars_exist_only_where_there_were_errors() {
        let inc = incident(&SynthConfig::default());
        let errors: BTreeMap<(&str, i64), u64> = inc
            .bundle
            .series()
            .iter()
            .map(|s| ((s.service.as_str(), s.bucket.secs()), s.stats.errors()))
            .collect();
        assert!(!inc.bundle.exemplars().is_empty());
        for ex in inc.bundle.exemplars() {
            let e = errors[&(ex.service.as_str(), ex.bucket.secs())];
            assert!(e > 0);
            assert!(ex.error_traces.len() as u64 <= e.min(3));
        }
    }

    #[test]
    fn the_true_change_and_the_decoys_are_arranged_as_designed() {
        for seed in 0..40 {
            let inc = incident(&config(seed, 8, 90, 60, 100));
            let onset = inc.truth.onset.secs();
            let root = &inc.truth.root_service;

            // The truth change: root service only, 3 s before the onset, a flag flip.
            let truth = inc
                .bundle
                .changes()
                .iter()
                .find(|c| c.id == inc.truth.change_id)
                .expect("truth change is in the bundle");
            assert_eq!(truth.services, vec![root.clone()]);
            assert!(
                (15..=45).contains(&(onset - truth.at_unix_secs)),
                "seed {seed}"
            );
            assert_eq!(truth.kind, ChangeKind::FeatureFlag);

            // Exactly one near-miss decoy: 2..=10 s before the onset (closer than
            // the truth), not on the root.
            let near: Vec<&ChangeEvent> = inc
                .bundle
                .changes()
                .iter()
                .filter(|c| c.id != truth.id && (onset - c.at_unix_secs).abs() < FAR_SECS)
                .collect();
            assert_eq!(near.len(), 1, "seed {seed}");
            let lead = onset - near[0].at_unix_secs;
            assert!((2..=10).contains(&lead), "seed {seed}");
            assert!(
                lead < onset - truth.at_unix_secs,
                "decoy must be closer in time"
            );
            assert!(!near[0].services.contains(root));

            // The rest are far away; there is at least one.
            let far = inc.bundle.changes().len() - 2;
            assert!((1..=2).contains(&far));
        }
    }

    #[test]
    fn the_truth_changes_position_and_id_vary_between_seeds() {
        let ids: std::collections::BTreeSet<String> = (0..40)
            .map(|seed| {
                incident(&config(seed, 8, 90, 60, 100))
                    .truth
                    .change_id
                    .as_str()
                    .to_owned()
            })
            .collect();
        assert!(
            ids.len() > 1,
            "the true cause should not always have the same id"
        );
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(24))]

        // B8: same config, same incident (and the same JSON bytes).
        #[test]
        fn generation_is_deterministic(cfg in arb_config()) {
            let a = incident(&cfg);
            let b = incident(&cfg);
            prop_assert_eq!(&a, &b);
            prop_assert_eq!(
                serde_json::to_vec(&a.bundle).expect("serializes"),
                serde_json::to_vec(&b.bundle).expect("serializes")
            );
        }

        // B9 + B1: every valid config yields a valid bundle that survives encode/decode.
        #[test]
        fn every_valid_config_gives_a_valid_bundle(cfg in arb_config()) {
            let inc = generate(&cfg);
            prop_assert!(inc.is_ok());
            let bundle = inc.expect("checked above").bundle;
            let back = Bundle::decode(&bundle.encode().expect("encodes")).expect("decodes");
            prop_assert_eq!(back, bundle);
        }

        // B10: the answer key is consistent with the bundle.
        #[test]
        fn the_answer_key_matches_the_bundle(cfg in arb_config()) {
            let inc = incident(&cfg);
            let truth_change = inc
                .bundle
                .changes()
                .iter()
                .find(|c| c.id == inc.truth.change_id);
            prop_assert!(truth_change.is_some());
            let truth_change = truth_change.expect("checked above");
            prop_assert_eq!(&truth_change.services, &vec![inc.truth.root_service.clone()]);
            prop_assert!(truth_change.at_unix_secs < inc.truth.onset.secs());
            prop_assert!(inc.bundle.window().contains(inc.truth.onset));
        }

        // B11: the fault is visible in the numbers; quiet services stay quiet.
        #[test]
        fn the_fault_shows_up_and_the_background_stays_low(cfg in arb_config()) {
            let inc = incident(&cfg);
            let (before, after) = error_totals(&inc);
            // Configured background is at most 1.5%; 8% leaves room for small-sample noise.
            for (service, (errors, count)) in &before {
                prop_assert!(errors * 1000 <= count * 80, "{service}: {errors}/{count} before the fault");
            }
            let (errors, count) = after
                .get(inc.truth.root_service.as_str())
                .copied()
                .unwrap_or((0, 0));
            // The root fails about 40% of the time; 20% is a safe floor.
            prop_assert!(count > 0 && errors * 1000 >= count * 200, "root: {errors}/{count} after the fault");
        }
    }
}
