// Tests may panic on failure; the no-expect rule is for production code.
#![allow(clippy::expect_used)]
//! End to end without Docker: synthetic incident -> spans -> real TCP ->
//! recorder -> bundle -> analysis finds the true cause.
mod common;

use std::collections::BTreeMap;
use std::future::IntoFuture;
use std::sync::Arc;

use autopsy_core::synth::{generate, Scenario, SynthConfig};
use autopsy_core::{analyze, Bundle, EdgeKey, ServiceId};
use autopsy_recorder::config::Limits;
use autopsy_recorder::server::{router, spawn_recorder};
use common::replay::{change_bodies, expand, send_batch, sentinel, tcp_post};

type Counts = BTreeMap<(i64, ServiceId), (u64, u64)>;

fn series_counts(bundle: &Bundle) -> Counts {
    bundle
        .series()
        .iter()
        .map(|e| {
            (
                (e.bucket.secs(), e.service.clone()),
                (e.stats.count(), e.stats.errors()),
            )
        })
        .collect()
}

fn edge_counts(bundle: &Bundle) -> BTreeMap<(i64, EdgeKey), (u64, u64)> {
    bundle
        .edges()
        .iter()
        .map(|e| {
            (
                (e.bucket.secs(), e.edge.clone()),
                (e.stats.count(), e.stats.errors()),
            )
        })
        .collect()
}

/// The report minus `example_traces`, which hold ids the replay made up.
fn without_example_traces(value: serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .filter(|(key, _)| key != "example_traces")
                .map(|(key, v)| (key, without_example_traces(v)))
                .collect(),
        ),
        Value::Array(items) => {
            Value::Array(items.into_iter().map(without_example_traces).collect())
        }
        other => other,
    }
}

/// Run one scenario through a real socket and return the recorded bundle,
/// plus how many times the recorder answered 503.
async fn record(original: &Bundle, queue: usize) -> (Bundle, u32) {
    let now = original.window().end.secs() + 10;
    let limits = Limits {
        queue_capacity: queue,
        ..Limits::default()
    };
    let (state, _task) = spawn_recorder(limits, Arc::new(move || now)).expect("limits");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr").to_string();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(
        axum::serve(listener, router(state.clone()))
            .with_graceful_shutdown(async {
                let _ = stop_rx.await;
            })
            .into_future(),
    );

    // Changes first, one by one, in time order (reverts need their target).
    for body in change_bodies(original, 0) {
        let reply = tcp_post(&addr, "/changes", "application/json", None, body.as_bytes())
            .await
            .expect("post change");
        assert_eq!(
            reply.status,
            200,
            "{}",
            String::from_utf8_lossy(&reply.body)
        );
    }

    // Spans: 8 concurrent senders, so batches arrive in no particular order.
    let mut batches = expand(original, 0);
    batches.push(sentinel(original, "gateway", 0));
    let batches = Arc::new(batches);
    let mut senders = Vec::new();
    for lane in 0..8_usize {
        let batches = Arc::clone(&batches);
        let addr = addr.clone();
        senders.push(tokio::spawn(async move {
            let mut refusals = 0;
            for (i, batch) in batches.iter().enumerate().filter(|(i, _)| i % 8 == lane) {
                refusals += send_batch(&addr, batch, i % 2 == 0, 5).await.expect("send");
            }
            refusals
        }));
    }
    let mut refusals = 0;
    for sender in senders {
        refusals += sender.await.expect("sender task");
    }

    // Ctrl-C equivalent: stop accepting, drain, export.
    let _ = stop_tx.send(());
    server.await.expect("server task").expect("server");
    (state.finish().await.expect("bundle"), refusals)
}

async fn check_scenario(scenario: Scenario) {
    let original = generate(&SynthConfig {
        seed: 3,
        // Long enough for the revert scenarios (a fault, its revert, 10 buckets of calm).
        buckets: 150,
        fault_bucket: 50,
        scenario,
        ..SynthConfig::default()
    })
    .expect("synth");
    // A small queue so that concurrent senders really meet backpressure sometimes.
    let (recorded, refusals) = record(&original.bundle, 2).await;
    eprintln!("{scenario:?}: {refusals} requests were answered 503 and retried");

    // 1. The pipe lost nothing: counts and errors are exact.
    assert_eq!(series_counts(&recorded), series_counts(&original.bundle));
    // 2. Edges are rebuilt exactly too (parents were assigned from the edge stats).
    assert_eq!(edge_counts(&recorded), edge_counts(&original.bundle));
    // 3. Changes survived with their revert links. The recorder marks a change that was
    // posted by hand as `manual`, and the generator leaves the source unknown, so the
    // source is the one field compared separately: every recorded change says "manual".
    let without_source = |changes: &[autopsy_core::ChangeEvent]| -> Vec<autopsy_core::ChangeEvent> {
        changes
            .iter()
            .cloned()
            .map(|mut c| {
                c.source = None;
                c
            })
            .collect()
    };
    assert_eq!(
        without_source(recorded.changes()),
        without_source(original.bundle.changes())
    );
    assert!(recorded
        .changes()
        .iter()
        .all(|c| c.source == Some(autopsy_core::ChangeSource::Manual)));
    assert_eq!(recorded.window(), original.bundle.window());

    // 4. The analysis of the recording says exactly what the analysis of the
    // original says. Only the example trace ids differ: the replay invents its own.
    // (Latency numbers match too, because the histogram midpoints land back in
    // the same histogram ranges.)
    let from_recording = analyze(&recorded, &[]);
    let from_original = analyze(&original.bundle, &[]);
    assert_eq!(
        without_example_traces(serde_json::to_value(&from_recording).expect("json")),
        without_example_traces(serde_json::to_value(&from_original).expect("json"))
    );
    // And it is the answer the generator knows to be true.
    assert_eq!(from_recording.incident_onset, Some(original.truth.onset));
    let truth_suspects: Vec<_> = original
        .truth
        .sites
        .iter()
        .flat_map(|site| site.steps.iter().map(|step| step.change.clone()))
        .collect();
    let top = from_recording.ranking.first().expect("a suspect");
    assert!(
        truth_suspects.contains(&top.change),
        "top suspect {:?} is not a true cause",
        top.change
    );
}

#[tokio::test]
async fn single_incident_is_recorded_and_attributed() {
    check_scenario(Scenario::Single).await;
}

#[tokio::test]
async fn two_site_incident_is_recorded_and_attributed() {
    check_scenario(Scenario::TwoSites).await;
}

#[tokio::test]
async fn reverted_incident_keeps_its_revert_link() {
    check_scenario(Scenario::RevertedFull).await;
}

#[tokio::test]
async fn shared_change_incident_is_recorded_and_attributed() {
    check_scenario(Scenario::SharedChange).await;
}

#[tokio::test]
async fn complex_incident_is_recorded_and_attributed() {
    check_scenario(Scenario::Complex).await;
}
