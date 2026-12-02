//! False-alarm measurement on healthy synthetic traffic (spec 10).
//!
//! Each case takes a generated incident and keeps only the part before the fault, so
//! nothing in it is wrong. Any fault site the engine reports there is a false alarm.
//! Run with:
//! `cargo test -p autopsy-core --features synth --test false_alarms -- --ignored --nocapture`
//! It is ignored by default because it analyses 1,200 bundles; the numbers it prints
//! are recorded in `.kiro/specs/10-error-rule-sample-size/design.md`.
#![cfg(feature = "synth")]
#![allow(clippy::expect_used)]

use autopsy_core::synth::{generate, SynthConfig};
use autopsy_core::{analyze, Bundle, Window};

/// Healthy part of one generated incident: every bucket before the onset.
fn healthy(cfg: &SynthConfig) -> Bundle {
    let inc = generate(cfg).expect("valid config");
    let onset = inc.truth.onset;
    let window = Window {
        start: inc.bundle.window().start,
        end: onset,
    };
    let series = inc
        .bundle
        .series()
        .iter()
        .filter(|e| e.bucket < onset)
        .cloned()
        .collect();
    let edges = inc
        .bundle
        .edges()
        .iter()
        .filter(|e| e.bucket < onset)
        .cloned()
        .collect();
    Bundle::new(window, series, edges, vec![], vec![]).expect("healthy bundle is valid")
}

#[test]
#[ignore = "measurement, prints numbers; run on demand"]
fn false_alarms_on_healthy_traffic() {
    // Traffic from very thin (20 requests per 10 s) to busy (2000), with and without
    // isolated error blips (the noisiest setting the generator offers).
    let mut lines = Vec::new();
    for &requests in &[20_u32, 60, 200, 2000] {
        for &noise_pm in &[0_u64, 110] {
            let mut bundles_with_sites = 0;
            let mut sites = 0;
            let cases = 150;
            for seed in 0..cases {
                let cfg = SynthConfig {
                    seed,
                    services: 8,
                    buckets: 360,
                    fault_bucket: 340,
                    requests_per_bucket: requests,
                    noise_pm,
                    ..SynthConfig::default()
                };
                let report = analyze(&healthy(&cfg), &[]);
                if !report.sites.is_empty() {
                    bundles_with_sites += 1;
                    sites += report.sites.len();
                }
            }
            lines.push(format!(
                "requests/bucket {requests:>5}  noise_pm {noise_pm:>3}  bundles with a false site {bundles_with_sites:>3}/{cases}  false sites {sites}"
            ));
        }
    }
    for line in &lines {
        println!("{line}");
    }
}
