// Tests may panic on failure; the no-expect rule is for production code.
#![allow(clippy::expect_used)]
//! End to end over a real socket (spec 08, DEP): one service switches from version
//! 1.0.0 to 1.1.0 and starts failing. Nobody posts a change. The exported bundle must
//! hold exactly one derived deploy, `dep-1`, at the first 1.1.0 span's end time, and
//! the analysis must list it as the suspect.
mod common;

use std::future::IntoFuture;
use std::sync::Arc;

use autopsy_core::{analyze, BucketTs, ChangeId, ChangeKind, ChangeSource, ServiceId};
use autopsy_recorder::config::Limits;
use autopsy_recorder::server::{router, spawn_recorder};
use common::replay::{tcp_get, tcp_post};
use common::{encode, span, versioned_request};
use opentelemetry_proto::tonic::trace::v1::Span;

/// Start of the recording, on a bucket boundary.
const T: u64 = 1_700_000_000;
/// Buckets 0..15 run 1.0.0; the deploy starts in bucket 15; bucket 30 closes the last one.
const DEPLOY_BUCKET: u64 = 15;
const LAST_BUCKET: u64 = 30;
const PER_BUCKET: u8 = 20;

/// One request: `version`'s spans of `payment` in `bucket`, for span numbers `ks`.
/// 1.1.0 fails every other request; 1.0.0 never fails.
fn batch(bucket: u64, version: &str, ks: std::ops::Range<u8>) -> (String, Vec<Span>) {
    let mut spans = Vec::new();
    for k in ks {
        // Trace id from the bucket, span id from k: unique, never all zeros.
        let trace = u8::try_from(bucket + 1).expect("small");
        let end = T + bucket * 10 + 1 + u64::from(k % 8);
        let failing = version == "1.1.0" && k % 2 == 0;
        spans.push(span(trace, k + 1, None, end, 20, failing));
    }
    (version.to_owned(), spans)
}

#[tokio::test]
async fn a_new_service_version_becomes_one_deploy_that_the_analysis_ranks() {
    let now = i64::try_from(T + LAST_BUCKET * 10 + 20).expect("fits");
    let (state, _task) = spawn_recorder(Limits::default(), Arc::new(move || now)).expect("limits");
    // Port 0: the system picks a free port, so this never meets a real recorder.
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

    let mut batches = Vec::new();
    for bucket in 0..DEPLOY_BUCKET {
        batches.push(batch(bucket, "1.0.0", 0..PER_BUCKET));
    }
    // A rolling deploy: half the bucket still runs the old version.
    batches.push(batch(DEPLOY_BUCKET, "1.0.0", 0..PER_BUCKET / 2));
    batches.push(batch(DEPLOY_BUCKET, "1.1.0", PER_BUCKET / 2..PER_BUCKET));
    for bucket in DEPLOY_BUCKET + 1..=LAST_BUCKET {
        batches.push(batch(bucket, "1.1.0", 0..PER_BUCKET));
    }
    // The 1.1.0 span that ENDS first: in the deploy bucket, k = 16 has k % 8 == 0, so it
    // ends at T + 150 + 1. It is not the first one written into its request.
    let first_new = batches
        .iter()
        .filter(|(version, _)| version == "1.1.0")
        .flat_map(|(_, spans)| spans.iter().map(|s| s.end_time_unix_nano / common::NANOS))
        .min()
        .expect("1.1.0 spans");
    assert_eq!(first_new, T + 151);
    // Newest first: the span that dates the deploy arrives after later 1.1.0 spans.
    batches.reverse();
    for (version, spans) in &batches {
        let body = encode(&versioned_request("payment", version, spans.clone()));
        let reply = tcp_post(&addr, "/v1/traces", "application/x-protobuf", None, &body)
            .await
            .expect("post spans");
        assert_eq!(reply.status, 200);
    }
    // One more batch whose version is too long (33 bytes): its spans count, its
    // version does not, and `/status` says so.
    let too_long = "9".repeat(33);
    let body = encode(&versioned_request(
        "payment",
        &too_long,
        vec![span(200, 1, None, T + 35, 20, false)],
    ));
    let reply = tcp_post(&addr, "/v1/traces", "application/x-protobuf", None, &body)
        .await
        .expect("post spans");
    assert_eq!(reply.status, 200);

    // 200 means "queued": wait until the aggregator has counted every span.
    let total_spans = u64::from(PER_BUCKET) * (LAST_BUCKET + 1) + 1;
    let mut status = serde_json::Value::Null;
    for _ in 0..500 {
        let reply = tcp_get(&addr, "/status").await.expect("status");
        status = serde_json::from_slice(&reply.body).expect("status json");
        if status["aggregator"]["stats"]["spans_counted"] == total_spans {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let stats = &status["aggregator"]["stats"];
    assert_eq!(stats["spans_counted"], total_spans, "{status}");
    assert_eq!(stats["versions_too_long"], 1);
    assert_eq!(stats["versions_cap"], 0);
    assert_eq!(stats["deploys_dropped"], 0);
    assert_eq!(status["aggregator"]["sizes"]["versions"], 2);

    // Ctrl-C equivalent: stop accepting, drain, export.
    let _ = stop_tx.send(());
    server.await.expect("server task").expect("server");
    let bundle = state.finish().await.expect("bundle");

    // Exactly one change, derived by the recorder itself.
    assert_eq!(bundle.changes().len(), 1, "{:?}", bundle.changes());
    let deploy = &bundle.changes()[0];
    assert_eq!(deploy.id, ChangeId::new("dep-1"));
    assert_eq!(deploy.kind, ChangeKind::Deploy);
    assert_eq!(deploy.source, Some(ChangeSource::TraceVersion));
    assert_eq!(deploy.services, vec![ServiceId::new("payment")]);
    assert_eq!(deploy.description, "payment: 1.0.0 -> 1.1.0");
    assert_eq!(deploy.at_unix_secs, i64::try_from(first_new).expect("fits"));
    assert_eq!(deploy.reverts, None);

    // The analysis ranks it like any other change on the broken service.
    let report = analyze(&bundle, &[]);
    let deploy_bucket =
        BucketTs::from_unix_secs(i64::try_from(T + DEPLOY_BUCKET * 10).expect("fits"));
    assert_eq!(report.incident_onset, Some(deploy_bucket));
    let top = report.ranking.first().expect("a suspect");
    assert_eq!(top.change, ChangeId::new("dep-1"));
    assert_eq!(top.kind, ChangeKind::Deploy);
    assert_eq!(top.service, ServiceId::new("payment"));
}
