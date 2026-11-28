//! Send a synthetic incident to a RUNNING recorder, like a real collector would.
//!
//!   terminal 1:  cargo run -p autopsy-recorder -- record --out replayed.autopsy
//!   terminal 2:  cargo run -p autopsy-recorder --example replay_synth
//!   terminal 1:  Ctrl-C            (writes replayed.autopsy)
//!   then:        cargo run -p autopsy-recorder -- analyze replayed.autopsy
//!
//! Options: [--target HOST:PORT] [--seed N] [--scenario NAME]
//! The spans are rebuilt from the synthetic aggregates (see
//! `tests/common/replay.rs` for what is exact and what is approximate).
#[path = "../tests/common/mod.rs"]
mod common;

use std::sync::Arc;

use autopsy_core::synth::{generate, Scenario, SynthConfig};
use common::replay::{change_bodies, expand, send_batch, sentinel, tcp_post};

const USAGE: &str = "usage: replay_synth [--target HOST:PORT] [--seed N] [--scenario single|two-sites|stepwise|shared-change|reverted-full|reverted-partial|complex]";

fn scenario_by_name(name: &str) -> Option<Scenario> {
    Some(match name {
        "single" => Scenario::Single,
        "two-sites" => Scenario::TwoSites,
        "stepwise" => Scenario::Stepwise,
        "shared-change" => Scenario::SharedChange,
        "reverted-full" => Scenario::RevertedFull,
        "reverted-partial" => Scenario::RevertedPartial,
        "complex" => Scenario::Complex,
        _ => return None,
    })
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut target = "127.0.0.1:4318".to_owned();
    let mut seed = 3_u64;
    let mut scenario = Scenario::Single;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--target" => target = args.next().ok_or(USAGE)?,
            "--seed" => seed = args.next().ok_or(USAGE)?.parse()?,
            "--scenario" => {
                let name = args.next().ok_or(USAGE)?;
                scenario = scenario_by_name(&name).ok_or(USAGE)?;
            }
            _ => return Err(USAGE.into()),
        }
    }
    let incident = generate(&SynthConfig {
        seed,
        buckets: 150,
        fault_bucket: 50,
        scenario,
        ..SynthConfig::default()
    })?;
    let bundle = &incident.bundle;
    println!(
        "truth: first cause is {} on {}",
        incident.truth.change_id.as_str(),
        incident.truth.root_service.as_str()
    );

    // The recorder drops spans older than its retention (1 hour) or more than
    // 60 s ahead of ITS clock, and the synthetic incident is from 2023. So we
    // move every timestamp so the window ends 30 s ago. The shift is a
    // multiple of 10: buckets stay aligned.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs() as i64;
    let shift = (now - bundle.window().end.secs() - 30).div_euclid(10) * 10;
    println!("shifting all times by {shift} s so the incident ends just before now");
    for body in change_bodies(bundle, shift) {
        let reply = tcp_post(
            &target,
            "/changes",
            "application/json",
            None,
            body.as_bytes(),
        )
        .await?;
        println!("POST /changes -> {}", reply.status);
    }
    let mut batches = expand(bundle, shift);
    batches.push(sentinel(bundle, "gateway", shift));
    let batches = Arc::new(batches);
    let mut lanes = Vec::new();
    for lane in 0..8_usize {
        let batches = Arc::clone(&batches);
        let target = target.clone();
        lanes.push(tokio::spawn(async move {
            let mut refusals = 0;
            for (i, batch) in batches.iter().enumerate().filter(|(i, _)| i % 8 == lane) {
                refusals += send_batch(&target, batch, i % 2 == 0, 50)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            Ok::<u32, String>(refusals)
        }));
    }
    let mut refusals = 0;
    for lane in lanes {
        refusals += lane.await??;
    }
    println!(
        "sent {} requests; the recorder said 503 {refusals} times and the sender retried",
        batches.len()
    );
    Ok(())
}
