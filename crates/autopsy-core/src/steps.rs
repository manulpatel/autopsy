//! Steps: lasting jumps in a fault site's error rate.
//!
//! A service that breaks does not always break once. A second change can make
//! it worse, a revert can make it better. Plot its error rate per bucket and
//! you see plateaus (levels where it stays) joined by steps (jumps to a new
//! level that lasts). The first step is the onset.
//!
//! Why not compare each bucket with the level before it? A bucket holds few
//! requests (often 30 to 100), so its error rate wobbles by many points on its
//! own. A real +15 point step hides in that wobble, and wobble alone makes
//! false steps. What does work is comparing whole STRETCHES: pool the errors
//! and the requests of the buckets on each side of a candidate split, and ask
//! "is the difference bigger than chance explains?". More buckets, more
//! requests, a smaller shift becomes visible.
//!
//! How it works, in plain words:
//!   1. The whole series (from the onset to the end of the window) is one
//!      stretch (plateau) to start with.
//!   2. For every possible split of a stretch, with at least 3 judged buckets
//!      on each side, compute the pooled error rate on each side. The split
//!      is a step if the rates differ by at least `MIN_STEP_PM` AND the
//!      difference is at least 4 standard errors (a two-proportion test).
//!   3. Take the most significant split over all stretches, cut there, and
//!      repeat on the pieces, until nothing significant is left or
//!      `MAX_STEPS_PER_SITE` is reached (binary segmentation).
//!   4. A step's `to` is the pooled rate of its own plateau, its `from` the
//!      pooled rate of the plateau before (for the onset: the normal rate).
//!
//! All integer maths on `u128` with saturating operations: the same answer
//! natively and as WebAssembly, and no panic even for absurd counts. (With
//! counts so large that the products saturate the answer is only meaningful
//! up to the cap, never a crash.)
//!
//! Honest limits: a slow ramp has no clean step. Steps smaller than about 10
//! points, or in services with very little traffic, are not found. The
//! threshold (4 standard errors, 100 per mille) is a guess tuned on synthetic
//! data.

use crate::analysis::PERSISTENCE;

/// The smallest lasting jump that counts as a step, in per mille (10 points).
pub const MIN_STEP_PM: u64 = 100;
/// A step must be at least this many standard errors, squared (4 x 4).
pub const STEP_Z_SQUARED: u128 = 16;
/// Most steps kept per site; more are dropped (and the caller says so).
pub const MAX_STEPS_PER_SITE: usize = 8;

/// One bucket: `(errors, requests)`, or `None` if it had too few requests to judge.
pub type Bucket = Option<(u64, u64)>;

/// A step, with its position counted in buckets from the site's onset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawStep {
    /// 0 for the onset itself.
    pub index: usize,
    pub from_pm: u64,
    pub to_pm: u64,
}

/// The result of scanning one site's buckets.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StepScan {
    pub steps: Vec<RawStep>,
    /// True if a further significant step existed but `MAX_STEPS_PER_SITE` was reached.
    pub truncated: bool,
}

/// Running totals, so the sum over any range of buckets costs one subtraction.
struct Prefix {
    errors: Vec<u128>,
    requests: Vec<u128>,
    judged: Vec<usize>,
}

impl Prefix {
    fn new(buckets: &[Bucket]) -> Self {
        let mut p = Prefix {
            errors: vec![0],
            requests: vec![0],
            judged: vec![0],
        };
        for b in buckets {
            let (e, c) = b.unwrap_or((0, 0));
            p.errors
                .push(p.errors[p.errors.len() - 1].saturating_add(u128::from(e)));
            p.requests
                .push(p.requests[p.requests.len() - 1].saturating_add(u128::from(c)));
            p.judged
                .push(p.judged[p.judged.len() - 1] + usize::from(b.is_some()));
        }
        p
    }

    /// `(errors, requests, judged buckets)` over buckets `[from, to)`.
    fn range(&self, from: usize, to: usize) -> (u128, u128, usize) {
        (
            self.errors[to].saturating_sub(self.errors[from]),
            self.requests[to].saturating_sub(self.requests[from]),
            self.judged[to] - self.judged[from],
        )
    }

    fn is_judged(&self, i: usize) -> bool {
        self.judged[i + 1] > self.judged[i]
    }
}

/// Find the steps in `buckets`, the buckets from the site's onset on.
/// `baseline_pm` is the normal error rate before the incident.
///
/// Returns no steps if the first `PERSISTENCE` buckets are not all judged (the
/// onset run itself would be missing).
pub fn find_steps(buckets: &[Bucket], baseline_pm: u64) -> StepScan {
    let n = buckets.len();
    if n < PERSISTENCE || buckets.iter().take(PERSISTENCE).any(Option::is_none) {
        return StepScan::default();
    }
    let sums = Prefix::new(buckets);
    let mut starts: Vec<usize> = vec![0];
    let mut truncated = false;
    loop {
        // The most significant split over every stretch.
        let mut best: Option<(u128, usize)> = None;
        for (k, &a) in starts.iter().enumerate() {
            let b = starts.get(k + 1).copied().unwrap_or(n);
            if let Some((score, split)) = best_split(&sums, a, b) {
                if best.is_none_or(|(s, _)| score > s) {
                    best = Some((score, split));
                }
            }
        }
        let Some((_, split)) = best else { break };
        if starts.len() >= MAX_STEPS_PER_SITE {
            truncated = true;
            break;
        }
        starts.push(split);
        starts.sort_unstable();
    }

    let mut steps = Vec::with_capacity(starts.len());
    let mut previous = baseline_pm;
    for (k, &a) in starts.iter().enumerate() {
        let b = starts.get(k + 1).copied().unwrap_or(n);
        let (errors, requests, _) = sums.range(a, b);
        // `checked_div` is None only when there were no requests: level 0.
        let level = errors
            .saturating_mul(1000)
            .checked_div(requests)
            .map_or(0, |v| u64::try_from(v).unwrap_or(u64::MAX));
        steps.push(RawStep {
            index: a,
            from_pm: previous,
            to_pm: level,
        });
        previous = level;
    }
    StepScan { steps, truncated }
}

/// The best significant split of the stretch `[a, b)`: its score (the squared
/// z statistic times 1000) and the index where the second part starts.
fn best_split(sums: &Prefix, a: usize, b: usize) -> Option<(u128, usize)> {
    let mut best: Option<(u128, usize)> = None;
    // A step starts at a judged bucket, never in the middle of a gap.
    for j in a + 1..b {
        if !sums.is_judged(j) {
            continue;
        }
        let (e1, n1, j1) = sums.range(a, j);
        let (e2, n2, j2) = sums.range(j, b);
        if j1 < PERSISTENCE || j2 < PERSISTENCE {
            continue;
        }
        // |e1/n1 - e2/n2| = |e1*n2 - e2*n1| / (n1*n2)
        let cross = e1.saturating_mul(n2).abs_diff(e2.saturating_mul(n1));
        let pair = n1.saturating_mul(n2);
        // 1. The shift must be at least MIN_STEP_PM per mille.
        if cross.saturating_mul(1000) < u128::from(MIN_STEP_PM).saturating_mul(pair) {
            continue;
        }
        // 2. The shift must be at least 4 standard errors:
        //    z^2 = cross^2 * N / (n1 * n2 * E * (N - E)) >= 16
        let total = n1.saturating_add(n2);
        let errors = e1.saturating_add(e2);
        let den = pair
            .saturating_mul(errors)
            .saturating_mul(total.saturating_sub(errors));
        if den == 0 {
            continue;
        }
        let num = cross.saturating_mul(cross).saturating_mul(total);
        if num < STEP_Z_SQUARED.saturating_mul(den) {
            continue;
        }
        let score = num.saturating_mul(1000) / den;
        if best.is_none_or(|(s, _)| score > s) {
            best = Some((score, j));
        }
    }
    best
}

/// Buckets to wait after the revert's own bucket before measuring the level
/// "after". A flip takes a while to reach every instance, and the revert's own
/// bucket holds both states.
pub const REVERT_SETTLE_BUCKETS: usize = 6;
/// How many judged buckets are pooled on each side of a revert.
pub const RECOVERY_WINDOW: usize = 6;

/// How far an error level fell after a revert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recovery {
    /// Pooled error rate (per mille) just before the revert.
    pub before_pm: u64,
    /// Pooled error rate (per mille) well after it.
    pub after_pm: u64,
    /// How much of the rise above normal went away: 0 (none) to 1000 (all of it).
    pub recovery_pm: u64,
}

/// Compare the error level just before a revert with the level well after it.
///
/// `buckets` are ALL the buckets of the window (the index is the bucket
/// number), `onset_index` is where the site broke and `revert_index` the
/// bucket the revert happened in. Returns `None` if there are fewer than
/// `PERSISTENCE` judged buckets on either side, or if the level before the
/// revert was less than `min_gain_pm` above normal (nothing to recover from).
pub fn measure_recovery(
    buckets: &[Bucket],
    onset_index: usize,
    revert_index: usize,
    baseline_pm: u64,
    min_gain_pm: u64,
) -> Option<Recovery> {
    if revert_index >= buckets.len() || onset_index >= revert_index {
        return None;
    }
    let before: Vec<(u64, u64)> = buckets[onset_index..revert_index]
        .iter()
        .rev()
        .filter_map(|b| *b)
        .take(RECOVERY_WINDOW)
        .collect();
    let after_from = revert_index.saturating_add(REVERT_SETTLE_BUCKETS);
    let after: Vec<(u64, u64)> = buckets
        .get(after_from..)
        .unwrap_or(&[])
        .iter()
        .filter_map(|b| *b)
        .take(RECOVERY_WINDOW)
        .collect();
    if before.len() < PERSISTENCE || after.len() < PERSISTENCE {
        return None;
    }
    let before_pm = pooled_rate(&before);
    let after_pm = pooled_rate(&after);
    // The rise above normal that could have been taken away.
    let gained = before_pm.checked_sub(baseline_pm)?;
    if gained < min_gain_pm {
        return None;
    }
    let lost = before_pm.saturating_sub(after_pm);
    let recovery = (u128::from(lost) * 1000 / u128::from(gained)).min(1000);
    Some(Recovery {
        before_pm,
        after_pm,
        recovery_pm: u64::try_from(recovery).unwrap_or(1000),
    })
}

/// Errors per 1000 requests over some buckets.
fn pooled_rate(buckets: &[(u64, u64)]) -> u64 {
    let (errors, requests) = buckets.iter().fold((0_u128, 0_u128), |(e, c), (be, bc)| {
        (
            e.saturating_add(u128::from(*be)),
            c.saturating_add(u128::from(*bc)),
        )
    });
    errors
        .saturating_mul(1000)
        .checked_div(requests)
        .map_or(0, |v| u64::try_from(v).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// `count` buckets at `rate_pm` errors per mille, each with `requests` requests.
    fn at(rate_pm: u64, requests: u64, count: usize) -> Vec<Bucket> {
        vec![Some((rate_pm * requests / 1000, requests)); count]
    }

    fn join(parts: &[Vec<Bucket>]) -> Vec<Bucket> {
        parts.iter().flatten().copied().collect()
    }

    #[test]
    fn a_lasting_jump_is_a_step_with_the_levels_before_and_after() {
        let buckets = join(&[at(100, 100, 10), at(300, 100, 10)]);
        let scan = find_steps(&buckets, 10);
        assert_eq!(
            scan.steps,
            vec![
                RawStep {
                    index: 0,
                    from_pm: 10,
                    to_pm: 100
                },
                RawStep {
                    index: 10,
                    from_pm: 100,
                    to_pm: 300
                },
            ]
        );
        assert!(!scan.truncated);
    }

    #[test]
    fn a_rise_smaller_than_the_minimum_is_not_a_step_however_sure_we_are() {
        // 10 000 requests per bucket: even +50 per mille is statistically certain, but it is
        // too small to matter.
        let small = join(&[at(100, 10_000, 10), at(150, 10_000, 10)]);
        assert_eq!(find_steps(&small, 10).steps.len(), 1);
        // Exactly the minimum IS a step.
        let exact = join(&[at(100, 10_000, 10), at(200, 10_000, 10)]);
        assert_eq!(find_steps(&exact, 10).steps.len(), 2);
    }

    #[test]
    fn a_jump_that_could_be_chance_is_not_a_step_but_the_same_jump_on_more_traffic_is() {
        // 10 requests per bucket: 3 buckets of 10% then 3 of 30% is within chance.
        let few = join(&[at(100, 10, 3), at(300, 10, 3)]);
        assert_eq!(find_steps(&few, 10).steps.len(), 1);
        // The same rates on 1000 requests per bucket are certain.
        let many = join(&[at(100, 1000, 3), at(300, 1000, 3)]);
        assert_eq!(find_steps(&many, 10).steps.len(), 2);
    }

    #[test]
    fn one_bad_bucket_is_not_a_step() {
        let mut buckets = at(200, 100, 20);
        buckets[10] = Some((80, 100)); // one bucket at 80%
        assert_eq!(find_steps(&buckets, 10).steps.len(), 1);
    }

    #[test]
    fn a_drop_is_a_step_too() {
        let buckets = join(&[at(400, 100, 10), at(100, 100, 10)]);
        let scan = find_steps(&buckets, 10);
        assert_eq!(scan.steps.len(), 2);
        assert_eq!((scan.steps[1].from_pm, scan.steps[1].to_pm), (400, 100));
    }

    #[test]
    fn two_jumps_give_three_plateaus() {
        let buckets = join(&[at(100, 100, 8), at(260, 100, 12), at(410, 100, 20)]);
        let scan = find_steps(&buckets, 10);
        let found: Vec<(usize, u64, u64)> = scan
            .steps
            .iter()
            .map(|s| (s.index, s.from_pm, s.to_pm))
            .collect();
        assert_eq!(found, vec![(0, 10, 100), (8, 100, 260), (20, 260, 410)]);
    }

    #[test]
    fn a_gap_of_unjudged_buckets_moves_the_step_to_the_next_judged_bucket() {
        let buckets = join(&[at(100, 100, 10), vec![None, None], at(300, 100, 10)]);
        let scan = find_steps(&buckets, 10);
        assert_eq!(scan.steps.len(), 2);
        assert_eq!(scan.steps[1].index, 12); // not 10 or 11: those are gaps
    }

    #[test]
    fn no_steps_without_a_judged_onset_run() {
        assert!(find_steps(&[], 10).steps.is_empty());
        assert!(find_steps(
            &[Some((30, 100)), None, Some((30, 100)), Some((30, 100))],
            10
        )
        .steps
        .is_empty());
    }

    #[test]
    fn at_most_eight_steps_are_kept() {
        // Blocks of three buckets alternating 10% and 40%: every block boundary is a step.
        let mut buckets = at(100, 1000, 3);
        for block in 0..9 {
            buckets.extend(at(if block % 2 == 0 { 400 } else { 100 }, 1000, 3));
        }
        let scan = find_steps(&buckets, 10);
        assert_eq!(scan.steps.len(), MAX_STEPS_PER_SITE);
        assert!(scan.truncated);
    }

    // ----- recovery after a revert -----

    #[test]
    fn a_full_recovery_is_measured_as_1000() {
        // 10 healthy, 20 at 40%, revert in bucket 29, then 20 healthy again.
        let buckets = join(&[at(10, 100, 10), at(400, 100, 20), at(10, 100, 20)]);
        let r = measure_recovery(&buckets, 10, 29, 10, MIN_STEP_PM).expect("measurable");
        assert_eq!((r.before_pm, r.after_pm, r.recovery_pm), (400, 10, 1000));
    }

    #[test]
    fn a_partial_recovery_is_measured_in_between() {
        let buckets = join(&[at(10, 100, 10), at(410, 100, 20), at(170, 100, 20)]);
        let r = measure_recovery(&buckets, 10, 29, 10, MIN_STEP_PM).expect("measurable");
        // 410 -> 170 removes 240 of the 400 above normal: 60%.
        assert_eq!(r.recovery_pm, 600);
    }

    #[test]
    fn no_recovery_is_measured_as_zero_and_getting_worse_is_not_negative() {
        let same = join(&[at(10, 100, 10), at(400, 100, 20), at(400, 100, 20)]);
        assert_eq!(
            measure_recovery(&same, 10, 29, 10, MIN_STEP_PM).map(|r| r.recovery_pm),
            Some(0)
        );
        let worse = join(&[at(10, 100, 10), at(400, 100, 20), at(700, 100, 20)]);
        assert_eq!(
            measure_recovery(&worse, 10, 29, 10, MIN_STEP_PM).map(|r| r.recovery_pm),
            Some(0)
        );
    }

    #[test]
    fn a_revert_with_too_little_data_or_nothing_to_recover_from_is_not_measured() {
        // Revert near the end: fewer than 3 judged buckets after the settling time.
        let late = join(&[at(10, 100, 10), at(400, 100, 20), at(10, 100, 6)]);
        assert_eq!(measure_recovery(&late, 10, 29, 10, MIN_STEP_PM), None);
        // The level before the revert was already normal.
        let flat = join(&[at(10, 100, 10), at(60, 100, 20), at(10, 100, 20)]);
        assert_eq!(measure_recovery(&flat, 10, 29, 10, MIN_STEP_PM), None);
        // Revert before the onset, or outside the window.
        assert_eq!(measure_recovery(&flat, 10, 5, 10, MIN_STEP_PM), None);
        assert_eq!(measure_recovery(&flat, 10, 500, 10, MIN_STEP_PM), None);
    }

    #[test]
    fn absurdly_large_counts_do_not_panic() {
        let huge = u64::MAX / 3;
        let buckets = vec![Some((huge / 10, huge)); 8];
        let _ = find_steps(&buckets, 10);
        let mixed: Vec<Bucket> = (0..10)
            .map(|i| Some((if i < 5 { 0 } else { huge }, huge)))
            .collect();
        let _ = find_steps(&mixed, 10);
    }

    proptest! {
        // Never panics, whatever the numbers (errors may even exceed requests).
        #[test]
        fn any_series_is_handled(
            buckets in proptest::collection::vec(proptest::option::of((any::<u64>(), any::<u64>())), 0..60),
            base in 0_u64..=1000,
        ) {
            let _ = find_steps(&buckets, base);
        }

        // M3: the steps are ordered, start at the onset, sit at least
        // PERSISTENCE buckets apart, and there are at most eight.
        #[test]
        fn steps_are_ordered_and_spaced(
            buckets in proptest::collection::vec(proptest::option::of((0_u64..=500, 500_u64..=1000)), 0..120),
        ) {
            let scan = find_steps(&buckets, 10);
            prop_assert!(scan.steps.len() <= MAX_STEPS_PER_SITE);
            if let Some(first) = scan.steps.first() {
                prop_assert_eq!(first.index, 0);
            }
            prop_assert!(scan.steps.windows(2).all(|w| w[1].index >= w[0].index + PERSISTENCE));
            prop_assert!(scan.steps.iter().all(|s| s.index < buckets.len()));
        }

        // A constant series has exactly one step: the onset.
        #[test]
        fn a_flat_series_has_only_the_onset(errors in 0_u64..=100, len in 3_usize..60) {
            let buckets = vec![Some((errors, 100)); len];
            prop_assert_eq!(find_steps(&buckets, 10).steps.len(), 1);
        }

        // Evenly spaced blips are just a slightly higher plateau, never a step.
        #[test]
        fn evenly_spaced_blips_never_make_a_step(gap in 4_usize..9, len in 20_usize..80) {
            let buckets: Vec<Bucket> = (0..len)
                .map(|i| Some(if i >= 3 && i % gap == 0 { (50, 100) } else { (20, 100) }))
                .collect();
            prop_assert_eq!(find_steps(&buckets, 10).steps.len(), 1);
        }
    }
}
