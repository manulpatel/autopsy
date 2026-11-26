//! Deterministic fake incidents with a known cause.
//!
//! Why this exists: the analysis engine (spec 03) can only be tested if we
//! know in advance which change caused the failure. `generate` builds a small
//! service graph, simulates traffic, injects one fault, and returns the bundle
//! together with the answer key (`Truth`).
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
}

impl Default for SynthConfig {
    fn default() -> Self {
        Self {
            seed: 1,
            services: 8,
            buckets: 90,
            fault_bucket: 60,
            requests_per_bucket: 100,
        }
    }
}

/// The answer key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Truth {
    /// The service where the fault was injected.
    pub root_service: ServiceId,
    /// The change event that caused it.
    pub change_id: ChangeId,
    /// First faulty bucket.
    pub onset: BucketTs,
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

/// A change before it gets its id.
struct Draft {
    at: i64,
    services: Vec<usize>,
    kind: ChangeKind,
    text: String,
}

/// Build one incident.
pub fn generate(cfg: &SynthConfig) -> Result<SynthIncident, SynthError> {
    check_config(cfg)?;
    let n = usize::from(cfg.services);
    let mut rng = SplitMix64::new(cfg.seed);

    // Who calls whom, and each service's normal behaviour.
    let graph = build_graph(&mut rng, n);
    let base_error_pm: Vec<u64> = (0..n).map(|_| 5 + rng.below(11)).collect(); // 0.5%..1.5%
    let base_latency_us: Vec<u64> = (0..n).map(|_| 2_000 + rng.below(48_000)).collect();

    // The fault: never the gateway, so there is always a caller above it.
    let root = 1 + rng.below_usize(n - 1);
    let effect_pm = fault_effects(&graph, n, root);

    let mut series = Vec::new();
    let mut edges = Vec::new();
    let mut exemplars = Vec::new();

    for b in 0..cfg.buckets {
        let bucket = BucketTs::from_unix_secs(START_SECS + i64::from(b) * BUCKET_SECS);
        let faulty = b >= cfg.fault_bucket;

        // How each service behaves in this bucket.
        let error_pm: Vec<u64> = (0..n)
            .map(|i| (base_error_pm[i] + if faulty { effect_pm[i] } else { 0 }).min(1000))
            .collect();
        let latency_pct: Vec<u64> = (0..n)
            .map(|i| 100 + if faulty { effect_pm[i] / 2 } else { 0 })
            .collect();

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

    // The suspects: the true cause hidden among decoys.
    let onset_secs = START_SECS + i64::from(cfg.fault_bucket) * BUCKET_SECS;
    let end_secs = START_SECS + i64::from(cfg.buckets) * BUCKET_SECS;
    let (changes, truth_id) = build_changes(&mut rng, n, root, onset_secs, end_secs);

    let window = Window {
        start: BucketTs::from_unix_secs(START_SECS),
        end: BucketTs::from_unix_secs(end_secs),
    };
    let bundle = Bundle::new(window, series, edges, changes, exemplars)?;

    Ok(SynthIncident {
        bundle,
        truth: Truth {
            root_service: ServiceId::new(NAMES[root]),
            change_id: truth_id,
            onset: BucketTs::from_unix_secs(onset_secs),
        },
    })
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
/// The root gets 400 (40%). A service `d` hops above the root gets 400 * 0.7^d.
/// Services that cannot reach the root are untouched (0).
fn fault_effects(graph: &[GraphEdge], n: usize, root: usize) -> Vec<u64> {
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
                let mut effect = 400_u64;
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

/// The true cause plus decoys, in random order, with ids that do not reveal
/// which one is true. Returns the changes and the true cause's id.
fn build_changes(
    rng: &mut SplitMix64,
    n: usize,
    root: usize,
    onset_secs: i64,
    end_secs: i64,
) -> (Vec<ChangeEvent>, ChangeId) {
    let mut drafts: Vec<Draft> = Vec::new();

    // Near-miss decoy: a different service, 2 to 10 seconds before the onset,
    // i.e. closer in time than the true cause. It forces the analyzer to match
    // the SERVICE, not just the time.
    let near_service = other_service(rng, n, root);
    let lead = DECOY_LEAD_MIN_SECS + i64::try_from(rng.below(DECOY_LEAD_SPREAD_SECS)).unwrap_or(0);
    drafts.push(Draft {
        at: onset_secs - lead,
        services: vec![near_service],
        kind: ChangeKind::Deploy,
        text: format!("deploy {}", NAMES[near_service]),
    });

    // Far decoys: one or two, at least two minutes from the onset. They may
    // touch the root service, and may touch two services.
    for _ in 0..(1 + rng.below_usize(2)) {
        let at = far_time(rng, START_SECS, onset_secs, end_secs);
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
        });
    }

    // The true cause, inserted at a random position so its id gives nothing away.
    let truth_lead =
        TRUTH_LEAD_MIN_SECS + i64::try_from(rng.below(TRUTH_LEAD_SPREAD_SECS)).unwrap_or(0);
    let truth_position = rng.below_usize(drafts.len() + 1);
    drafts.insert(
        truth_position,
        Draft {
            at: onset_secs - truth_lead,
            services: vec![root],
            kind: ChangeKind::FeatureFlag,
            text: format!("{}-fault: off -> on", NAMES[root]),
        },
    );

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
            reverts: None,
        })
        .collect();

    (changes, ChangeId::new(format!("chg-{truth_position}")))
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
