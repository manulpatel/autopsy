//! Helpers shared by tests: random but always-valid bundle pieces.
//! Compiled only for tests (`#[cfg(test)]` in lib.rs).

use proptest::prelude::*;

use crate::bundle::{Bundle, EdgeEntry, ExemplarEntry, SeriesEntry, Window};
use crate::change::{ChangeEvent, ChangeId, ChangeKind, TraceId};
use crate::ids::{EdgeKey, ServiceId};
use crate::red::RedStats;
use crate::time::{BucketTs, BUCKET_SECS};

const NAMES: [&str; 4] = ["a", "b", "c", "d"];
const BASE_SECS: i64 = 1_700_000_000;

/// The ingredients of a bundle, before validation.
#[derive(Debug, Clone)]
pub struct Parts {
    pub window: Window,
    pub series: Vec<SeriesEntry>,
    pub edges: Vec<EdgeEntry>,
    pub changes: Vec<ChangeEvent>,
    pub exemplars: Vec<ExemplarEntry>,
}

impl Parts {
    /// These parts are valid by construction, so building cannot fail.
    pub fn build(self) -> Bundle {
        Bundle::new(
            self.window,
            self.series,
            self.edges,
            self.changes,
            self.exemplars,
        )
        .expect("test parts are valid by construction")
    }
}

fn bucket(index: u32) -> BucketTs {
    BucketTs::from_unix_secs(BASE_SECS + i64::from(index) * BUCKET_SECS)
}

fn arb_stats() -> impl Strategy<Value = RedStats> {
    proptest::collection::vec((any::<u64>(), any::<bool>()), 1..20).prop_map(|ops| {
        let mut stats = RedStats::new();
        for (latency, is_error) in ops {
            stats.record(latency, is_error);
        }
        stats
    })
}

/// Random valid parts: up to 20 buckets, 4 services, some edges and changes.
pub fn arb_parts() -> impl Strategy<Value = Parts> {
    (
        1_u32..=20,
        proptest::collection::btree_map((0_usize..4, 0_u32..20), arb_stats(), 0..30),
        proptest::collection::btree_map((0_usize..4, 0_usize..4, 0_u32..20), arb_stats(), 0..30),
        proptest::collection::btree_map(
            0_u32..40,
            (
                -200_i64..400,
                proptest::collection::btree_set(0_usize..4, 1..4),
            ),
            0..6,
        ),
        // One coin flip per change: "does this change undo an earlier one?"
        proptest::collection::vec(any::<bool>(), 6),
    )
        .prop_map(
            |(n_buckets, series_map, edge_map, change_map, revert_flags)| {
                let window = Window {
                    start: bucket(0),
                    end: bucket(n_buckets),
                };

                let mut series = Vec::new();
                let mut exemplars = Vec::new();
                let mut next_trace: u128 = 1;
                for ((svc, b), stats) in series_map {
                    if b >= n_buckets {
                        continue;
                    }
                    if stats.errors() > 0 {
                        let id =
                            TraceId::parse(&format!("{next_trace:032x}")).expect("valid hex id");
                        next_trace += 1;
                        exemplars.push(ExemplarEntry {
                            service: ServiceId::new(NAMES[svc]),
                            bucket: bucket(b),
                            error_traces: vec![id],
                        });
                    }
                    series.push(SeriesEntry {
                        service: ServiceId::new(NAMES[svc]),
                        bucket: bucket(b),
                        stats,
                    });
                }

                let edges = edge_map
                    .into_iter()
                    .filter(|((caller, callee, b), _)| caller != callee && *b < n_buckets)
                    .map(|((caller, callee, b), stats)| EdgeEntry {
                        edge: EdgeKey {
                            caller: ServiceId::new(NAMES[caller]),
                            callee: ServiceId::new(NAMES[callee]),
                        },
                        bucket: bucket(b),
                        stats,
                    })
                    .collect();

                let mut changes: Vec<ChangeEvent> = change_map
                    .into_iter()
                    .map(|(id_number, (offset_secs, service_set))| ChangeEvent {
                        id: ChangeId::new(format!("chg-{id_number}")),
                        at_unix_secs: BASE_SECS + offset_secs,
                        services: service_set
                            .into_iter()
                            .map(|i| ServiceId::new(NAMES[i]))
                            .collect(),
                        kind: ChangeKind::Deploy,
                        description: format!("change {id_number}"),
                        reverts: None,
                        source: None,
                    })
                    .collect();
                add_reverts(&mut changes, &revert_flags);

                Parts {
                    window,
                    series,
                    edges,
                    changes,
                    exemplars,
                }
            },
        )
}

/// Make some changes undo an earlier one, always keeping the rules:
/// the target is strictly earlier and is undone at most once.
fn add_reverts(changes: &mut [ChangeEvent], flags: &[bool]) {
    changes.sort_by(|a, b| (a.at_unix_secs, &a.id).cmp(&(b.at_unix_secs, &b.id)));
    let mut undone = vec![false; changes.len()];
    for i in 0..changes.len() {
        if !flags.get(i).copied().unwrap_or(false) {
            continue;
        }
        // Walk back from the change just before this one to the first
        // strictly earlier change that nobody has undone yet.
        for j in (0..i).rev() {
            if changes[j].at_unix_secs < changes[i].at_unix_secs && !undone[j] {
                undone[j] = true;
                let target = changes[j].id.clone();
                changes[i].reverts = Some(target);
                break;
            }
        }
    }
}

/// A random valid bundle.
pub fn arb_bundle() -> impl Strategy<Value = Bundle> {
    arb_parts().prop_map(Parts::build)
}

/// A small fixed bundle with at least one series entry, for tests that edit its JSON.
pub fn sample_bundle() -> Bundle {
    let mut stats = RedStats::new();
    for (latency, is_error) in [(1_000, false), (2_000, true), (3_000, false)] {
        stats.record(latency, is_error);
    }
    let series = vec![SeriesEntry {
        service: ServiceId::new("payment"),
        bucket: bucket(1),
        stats: stats.clone(),
    }];
    let edges = vec![EdgeEntry {
        edge: EdgeKey {
            caller: ServiceId::new("checkout"),
            callee: ServiceId::new("payment"),
        },
        bucket: bucket(1),
        stats,
    }];
    let changes = vec![ChangeEvent {
        id: ChangeId::new("chg-0"),
        at_unix_secs: BASE_SECS + 5,
        services: vec![ServiceId::new("payment")],
        kind: ChangeKind::FeatureFlag,
        description: "paymentFailure: off -> on".to_owned(),
        reverts: None,
        source: None,
    }];
    let window = Window {
        start: bucket(0),
        end: bucket(4),
    };
    Bundle::new(window, series, edges, changes, vec![]).expect("sample bundle is valid")
}
