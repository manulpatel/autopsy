// Tests may panic on failure; the no-expect rule is for production code.
#![allow(clippy::expect_used)]
//! HTTP behaviour of the receiver, tested without a real socket: a `Router`
//! is a function from request to response, so `oneshot` calls it directly.
mod common;

use std::sync::Arc;

use autopsy_recorder::config::Limits;
use autopsy_recorder::server::{new_state, router, spawn_recorder, AppState, Clock, Msg};
use axum::body::Body;
use axum::http::{header, Request, Response, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use tower::ServiceExt;

use common::{encode, gzip, request, span};

const NOW: i64 = 1_700_000_100;

fn clock() -> Clock {
    Arc::new(|| NOW)
}

fn post(path: &str, content_type: &str, encoding: Option<&str>, body: Vec<u8>) -> Request<Body> {
    let mut builder = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, content_type);
    if let Some(encoding) = encoding {
        builder = builder.header(header::CONTENT_ENCODING, encoding);
    }
    builder.body(Body::from(body)).expect("request")
}

fn good_body() -> Vec<u8> {
    encode(&request(
        "payment",
        vec![span(1, 1, None, 1_700_000_050, 20, false)],
    ))
}

async fn send(app: &Router, req: Request<Body>) -> Response<Body> {
    app.clone().oneshot(req).await.expect("infallible")
}

async fn text(response: Response<Body>) -> String {
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn running(limits: Limits) -> (AppState, Router) {
    let (state, _task) = spawn_recorder(limits, clock()).expect("valid limits");
    let app = router(state.clone());
    (state, app)
}

#[tokio::test]
async fn a_good_protobuf_request_gets_200_and_an_empty_protobuf_answer() {
    let (_, app) = running(Limits::default());
    let response = send(
        &app,
        post("/v1/traces", "application/x-protobuf", None, good_body()),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/x-protobuf"
    );
    assert!(text(response).await.is_empty());
}

#[tokio::test]
async fn content_type_parameters_and_case_are_accepted() {
    let (_, app) = running(Limits::default());
    let response = send(
        &app,
        post(
            "/v1/traces",
            "Application/X-Protobuf; charset=binary",
            None,
            good_body(),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn gzip_is_accepted() {
    let (_, app) = running(Limits::default());
    let response = send(
        &app,
        post(
            "/v1/traces",
            "application/x-protobuf",
            Some("gzip"),
            gzip(&good_body()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn json_and_other_encodings_get_415() {
    let (state, app) = running(Limits::default());
    let json = send(
        &app,
        post("/v1/traces", "application/json", None, b"{}".to_vec()),
    )
    .await;
    assert_eq!(json.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let brotli = send(
        &app,
        post(
            "/v1/traces",
            "application/x-protobuf",
            Some("br"),
            good_body(),
        ),
    )
    .await;
    assert_eq!(brotli.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let none = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/v1/traces")
            .body(Body::empty())
            .expect("req"),
    )
    .await;
    assert_eq!(none.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(state.counters().rejected_unsupported, 3);
}

#[tokio::test]
async fn garbage_protobuf_and_garbage_gzip_get_400() {
    let (_, app) = running(Limits::default());
    let garbage = send(
        &app,
        post("/v1/traces", "application/x-protobuf", None, vec![0xFF; 20]),
    )
    .await;
    assert_eq!(garbage.status(), StatusCode::BAD_REQUEST);
    let bad_gzip = send(
        &app,
        post(
            "/v1/traces",
            "application/x-protobuf",
            Some("gzip"),
            vec![1, 2, 3, 4],
        ),
    )
    .await;
    assert_eq!(bad_gzip.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_gzip_bomb_gets_413() {
    // 10 MB of zeros gzips to about 10 KB: small on the wire, huge inflated.
    let limits = Limits {
        max_decompressed_bytes: 1_000,
        ..Limits::default()
    };
    let (_, app) = running(limits);
    let bomb = gzip(&vec![0_u8; 10_000_000]);
    assert!(bomb.len() < 100_000, "the bomb must be small on the wire");
    let response = send(
        &app,
        post("/v1/traces", "application/x-protobuf", Some("gzip"), bomb),
    )
    .await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn an_oversized_body_gets_413() {
    let limits = Limits {
        max_body_bytes: 100,
        ..Limits::default()
    };
    let (_, app) = running(limits);
    let response = send(
        &app,
        post("/v1/traces", "application/x-protobuf", None, vec![0; 101]),
    )
    .await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn unknown_paths_get_404_and_wrong_methods_get_405() {
    let (_, app) = running(Limits::default());
    let not_found = send(
        &app,
        post("/v1/metrics", "application/x-protobuf", None, vec![]),
    )
    .await;
    assert_eq!(not_found.status(), StatusCode::NOT_FOUND);
    let wrong_method = send(
        &app,
        Request::builder()
            .method("GET")
            .uri("/v1/traces")
            .body(Body::empty())
            .expect("req"),
    )
    .await;
    assert_eq!(wrong_method.status(), StatusCode::METHOD_NOT_ALLOWED);
}

/// The main property: a full queue gives 503, never waiting, never growth.
#[tokio::test]
async fn a_full_queue_gives_503_with_retry_after_and_a_closed_one_gives_500() {
    let limits = Limits {
        queue_capacity: 2,
        ..Limits::default()
    };
    // `new_state` gives us the receiver and starts NO consumer.
    let (state, mut rx, _aggregator, _snapshot) = new_state(limits, clock()).expect("valid");
    let app = router(state.clone());
    let mut statuses = Vec::new();
    for _ in 0..5 {
        let response = send(
            &app,
            post("/v1/traces", "application/x-protobuf", None, good_body()),
        )
        .await;
        if response.status() == StatusCode::SERVICE_UNAVAILABLE {
            assert_eq!(response.headers()[header::RETRY_AFTER], "1");
        }
        statuses.push(response.status().as_u16());
    }
    assert_eq!(statuses, vec![200, 200, 503, 503, 503]);
    assert_eq!(state.counters().rejected_overload, 3);
    // Exactly `capacity` batches are waiting; nothing else is held anywhere.
    assert!(matches!(rx.try_recv(), Ok(Msg::Spans { .. })));
    assert!(matches!(rx.try_recv(), Ok(Msg::Spans { .. })));
    assert!(rx.try_recv().is_err());
    // Room again: accepted again. This is what a retrying sender experiences.
    let again = send(
        &app,
        post("/v1/traces", "application/x-protobuf", None, good_body()),
    )
    .await;
    assert_eq!(again.status(), StatusCode::OK);
    // The aggregator is gone: retrying cannot help, so 500, not 503.
    drop(rx);
    let closed = send(
        &app,
        post("/v1/traces", "application/x-protobuf", None, good_body()),
    )
    .await;
    assert_eq!(closed.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn a_change_is_recorded_and_bad_ones_are_refused_at_once() {
    let (_, app) = running(Limits::default());
    let json = |body: &str| {
        post(
            "/changes",
            "application/json",
            None,
            body.as_bytes().to_vec(),
        )
    };
    let ok = send(&app, json(r#"{"services":["payment"],"kind":"feature_flag","description":"paymentFailure on","at_unix_secs":1700000000}"#)).await;
    assert_eq!(ok.status(), StatusCode::OK);
    let body = text(ok).await;
    assert!(body.contains("\"chg-1\""), "{body}");
    let undo = send(&app, json(r#"{"services":["payment"],"kind":"feature_flag","description":"off","at_unix_secs":1700000100,"reverts":"chg-1"}"#)).await;
    assert_eq!(undo.status(), StatusCode::OK);
    let unknown = send(
        &app,
        json(r#"{"services":["payment"],"kind":"deploy","description":"x","reverts":"nope"}"#),
    )
    .await;
    assert_eq!(unknown.status(), StatusCode::BAD_REQUEST);
    let no_services = send(
        &app,
        json(r#"{"services":[],"kind":"deploy","description":"x"}"#),
    )
    .await;
    assert_eq!(no_services.status(), StatusCode::BAD_REQUEST);
    let not_json = send(&app, json("this is not json")).await;
    assert_eq!(not_json.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn changes_need_application_json_so_a_web_page_cannot_forge_them() {
    let (_, app) = running(Limits::default());
    let body = br#"{"services":["a"],"kind":"deploy","description":"x"}"#.to_vec();
    // A plain HTML form can only send these three types without permission.
    for forbidden in [
        "text/plain",
        "application/x-www-form-urlencoded",
        "multipart/form-data",
    ] {
        let response = send(&app, post("/changes", forbidden, None, body.clone())).await;
        assert_eq!(
            response.status(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "{forbidden}"
        );
    }
}

#[tokio::test]
async fn the_change_cap_gives_409() {
    let limits = Limits {
        max_changes: 1,
        ..Limits::default()
    };
    let (_, app) = running(limits);
    let body = br#"{"services":["a"],"kind":"deploy","description":"x"}"#.to_vec();
    let first = send(
        &app,
        post("/changes", "application/json", None, body.clone()),
    )
    .await;
    assert_eq!(first.status(), StatusCode::OK);
    let second = send(&app, post("/changes", "application/json", None, body)).await;
    assert_eq!(second.status(), StatusCode::CONFLICT);
}

/// Spec 08, DEP-4: the `dep-` ids and the `trace_version` source belong to the deploys
/// the recorder derives from `service.version`, so a poster cannot take them.
#[tokio::test]
async fn changes_with_a_dep_id_or_the_trace_version_source_get_400() {
    let (_, app) = running(Limits::default());
    let json = |body: &str| {
        post(
            "/changes",
            "application/json",
            None,
            body.as_bytes().to_vec(),
        )
    };
    for refused in [
        r#"{"id":"dep-1","services":["payment"],"kind":"deploy","description":"x"}"#,
        r#"{"id":"dep-anything","services":["payment"],"kind":"deploy","description":"x"}"#,
        r#"{"services":["payment"],"kind":"deploy","description":"x","source":"trace_version"}"#,
    ] {
        let response = send(&app, json(refused)).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{refused}");
        let body = text(response).await;
        assert!(body.contains("reserved"), "{body}");
    }
    // Other ids and the other sources are fine.
    let ok = send(
        &app,
        json(r#"{"id":"deploy-7","services":["payment"],"kind":"deploy","description":"x","source":"manual"}"#),
    )
    .await;
    assert_eq!(ok.status(), StatusCode::OK);
}

#[tokio::test]
async fn status_shows_the_counters_as_json() {
    let (_, app) = running(Limits::default());
    send(
        &app,
        post("/v1/traces", "application/x-protobuf", None, good_body()),
    )
    .await;
    send(&app, post("/v1/traces", "application/json", None, vec![])).await;
    let response = send(
        &app,
        Request::builder()
            .uri("/status")
            .body(Body::empty())
            .expect("req"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let json: serde_json::Value = serde_json::from_str(&text(response).await).expect("json");
    assert_eq!(json["handler"]["requests"], 2);
    assert_eq!(json["handler"]["accepted"], 1);
    assert_eq!(json["handler"]["rejected_unsupported"], 1);
    // The counters of spec 08, DEP are there from the start, at zero.
    for counter in ["versions_too_long", "versions_cap", "deploys_dropped"] {
        assert_eq!(json["aggregator"]["stats"][counter], 0, "{counter}");
    }
    assert_eq!(json["aggregator"]["sizes"]["versions"], 0);
}

/// Ctrl-C path: everything queued BEFORE `finish` ends up in the bundle.
#[tokio::test]
async fn finish_drains_the_queue_and_returns_a_valid_bundle() {
    let (state, app) = running(Limits::default());
    // Spans in buckets ...000, ...010, ...020; the last one is "still filling".
    for end in [1_700_000_005_u64, 1_700_000_015, 1_700_000_025] {
        let body = encode(&request(
            "payment",
            vec![span(1, end as u8, None, end, 20, end == 1_700_000_005)],
        ));
        let response = send(
            &app,
            post("/v1/traces", "application/x-protobuf", None, body),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    let bundle = state.finish().await.expect("bundle");
    assert_eq!(bundle.series().len(), 2);
    assert_eq!(bundle.series()[0].stats.errors(), 1);
    assert!(autopsy_core::Bundle::decode(&bundle.encode().expect("encode")).is_ok());
    // After finish the aggregator is gone: handlers answer 500.
    let late = send(
        &app,
        post("/v1/traces", "application/x-protobuf", None, good_body()),
    )
    .await;
    assert_eq!(late.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn finish_with_nothing_recorded_is_an_error() {
    let (state, _) = running(Limits::default());
    assert!(state.finish().await.is_err());
}

// ----- POST /snapshot (spec 08, SNAP) -----

/// A temp folder that is removed at the end of the test.
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("autopsy-snap-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        Self(dir)
    }

    fn out(&self) -> std::path::PathBuf {
        self.0.join("incident.autopsy")
    }

    fn snapshot_files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.0)
            .expect("read dir")
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".snapshot-"))
            .collect();
        names.sort();
        names
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn snapshot_request() -> Request<Body> {
    post(
        "/snapshot",
        "application/json",
        None,
        b"{\"alert\":\"firing\"}".to_vec(),
    )
}

/// Spans of one service ending at each second in `ends`, one span per second.
fn spans_at(service: &str, ends: &[u64], first_id: u8) -> Vec<u8> {
    let spans = ends
        .iter()
        .enumerate()
        .map(|(i, end)| {
            let id = first_id.wrapping_add(u8::try_from(i).unwrap_or(0));
            span(id, id, None, *end, 20, i % 4 == 0)
        })
        .collect();
    encode(&request(service, spans))
}

async fn send_spans(app: &Router, body: Vec<u8>) {
    let response = send(
        app,
        post("/v1/traces", "application/x-protobuf", None, body),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
}

/// Wait until the aggregator has taken `n` span requests (the channel is asynchronous).
async fn settle(state: &AppState) {
    // A snapshot or finish message goes through the same queue, so a short pause is
    // enough for earlier batches to be processed in these small tests.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let _ = state;
}

#[tokio::test]
async fn a_snapshot_writes_a_file_that_decodes_and_the_recorder_keeps_recording() {
    let dir = TempDir::new("basic");
    let (state, _task) = spawn_recorder(Limits::default(), clock()).expect("valid");
    let state = state.with_snapshots(&dir.out(), 50);
    let app = router(state.clone());
    // Spans in three buckets: the newest bucket is not exported (it is still filling).
    send_spans(
        &app,
        spans_at("payment", &[1_700_000_050, 1_700_000_060, 1_700_000_072], 1),
    )
    .await;
    settle(&state).await;
    let response = send(&app, snapshot_request()).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    let summary: serde_json::Value = serde_json::from_str(&text(response).await).expect("json");
    let path = summary["path"].as_str().expect("path");
    assert!(
        path.ends_with("incident.snapshot-1700000100-1.autopsy"),
        "unexpected name: {path}"
    );
    assert_eq!(summary["buckets"], 2);
    let bytes = std::fs::read(path).expect("file exists");
    assert!(autopsy_core::Bundle::decode(&bytes).is_ok());
    assert_eq!(dir.snapshot_files().len(), 1);
    assert_eq!(state.counters().snapshots_written, 1);
    // Still recording: more spans are accepted, and a final bundle covers them.
    send_spans(
        &app,
        spans_at("payment", &[1_700_000_083, 1_700_000_095], 40),
    )
    .await;
    let bundle = state.finish().await.expect("final bundle");
    assert!(bundle.window().bucket_count() >= 4);
}

/// The key property: a snapshot neither changes nor loses data. Every series entry of
/// the snapshot equals the same entry of the final bundle.
#[tokio::test]
async fn every_bucket_of_a_snapshot_equals_the_same_bucket_of_the_final_bundle() {
    let dir = TempDir::new("equal");
    let (state, _task) = spawn_recorder(Limits::default(), clock()).expect("valid");
    let state = state.with_snapshots(&dir.out(), 50);
    let app = router(state.clone());
    let early: Vec<u64> = (0..30).map(|i| 1_700_000_040 + i * 2).collect(); // buckets 40..90
    send_spans(&app, spans_at("payment", &early, 1)).await;
    send_spans(&app, spans_at("cart", &early, 100)).await;
    settle(&state).await;
    let response = send(&app, snapshot_request()).await;
    assert_eq!(response.status(), StatusCode::OK);
    let summary: serde_json::Value = serde_json::from_str(&text(response).await).expect("json");
    let snap = autopsy_core::Bundle::decode(
        &std::fs::read(summary["path"].as_str().expect("path")).expect("read"),
    )
    .expect("decode");
    // Later spans only (buckets 100 and after), then the final bundle.
    let later: Vec<u64> = (0..12).map(|i| 1_700_000_100 + i * 3).collect();
    send_spans(&app, spans_at("payment", &later, 200)).await;
    let last = state.finish().await.expect("final");
    assert!(!snap.series().is_empty());
    for entry in snap.series() {
        let same = last
            .series()
            .iter()
            .find(|e| e.service == entry.service && e.bucket == entry.bucket)
            .expect("the final bundle has the snapshot's bucket");
        assert_eq!(
            same.stats, entry.stats,
            "bucket {:?} of {:?}",
            entry.bucket, entry.service
        );
    }
    assert!(last.window().end > snap.window().end);
}

#[tokio::test]
async fn a_snapshot_with_nothing_recorded_is_a_409_and_the_next_one_still_works() {
    let dir = TempDir::new("empty");
    let (state, _task) = spawn_recorder(Limits::default(), clock()).expect("valid");
    let state = state.with_snapshots(&dir.out(), 50);
    let app = router(state.clone());
    let nothing = send(&app, snapshot_request()).await;
    assert_eq!(nothing.status(), StatusCode::CONFLICT);
    assert!(dir.snapshot_files().is_empty());
    // The failed request must not leave the "busy" flag set (the RAII guard).
    send_spans(
        &app,
        spans_at("payment", &[1_700_000_050, 1_700_000_064, 1_700_000_072], 1),
    )
    .await;
    settle(&state).await;
    let again = send(&app, snapshot_request()).await;
    assert_eq!(again.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_snapshot_needs_json_and_a_json_body_is_ignored_even_when_it_is_junk() {
    let dir = TempDir::new("types");
    let (state, _task) = spawn_recorder(Limits::default(), clock()).expect("valid");
    let state = state.with_snapshots(&dir.out(), 50);
    let app = router(state.clone());
    send_spans(
        &app,
        spans_at("payment", &[1_700_000_050, 1_700_000_064, 1_700_000_072], 1),
    )
    .await;
    settle(&state).await;
    // What an HTML form can send cross-site: refused.
    for content_type in [
        "text/plain",
        "application/x-www-form-urlencoded",
        "multipart/form-data",
    ] {
        let r = send(&app, post("/snapshot", content_type, None, b"x".to_vec())).await;
        assert_eq!(
            r.status(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "{content_type}"
        );
    }
    // Any JSON body is accepted and ignored: an alert webhook has its own shape.
    let hook = post(
        "/snapshot",
        "application/json",
        None,
        b"[1,2,{\"x\":\"y\"}] not even json".to_vec(),
    );
    assert_eq!(send(&app, hook).await.status(), StatusCode::OK);
    // Over 64 KiB: refused.
    let big = post("/snapshot", "application/json", None, vec![b' '; 70 * 1024]);
    assert_eq!(
        send(&app, big).await.status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
}

#[tokio::test]
async fn a_request_cannot_choose_where_the_file_goes() {
    let dir = TempDir::new("path");
    let (state, _task) = spawn_recorder(Limits::default(), clock()).expect("valid");
    let state = state.with_snapshots(&dir.out(), 50);
    let app = router(state.clone());
    send_spans(
        &app,
        spans_at("payment", &[1_700_000_050, 1_700_000_064, 1_700_000_072], 1),
    )
    .await;
    settle(&state).await;
    let evil = post(
        "/snapshot",
        "application/json",
        None,
        b"{\"path\":\"/tmp/evil.autopsy\",\"out\":\"/etc/x\"}".to_vec(),
    );
    let response = send(&app, evil).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(!std::path::Path::new("/tmp/evil.autopsy").exists());
    assert_eq!(dir.snapshot_files().len(), 1);
}

#[tokio::test]
async fn at_most_the_configured_number_of_snapshots_are_written() {
    let dir = TempDir::new("cap");
    let (state, _task) = spawn_recorder(Limits::default(), clock()).expect("valid");
    let state = state.with_snapshots(&dir.out(), 2);
    let app = router(state.clone());
    send_spans(
        &app,
        spans_at("payment", &[1_700_000_050, 1_700_000_064, 1_700_000_072], 1),
    )
    .await;
    settle(&state).await;
    let statuses: Vec<u16> = {
        let mut v = Vec::new();
        for _ in 0..3 {
            v.push(send(&app, snapshot_request()).await.status().as_u16());
        }
        v
    };
    assert_eq!(statuses, vec![200, 200, 409]);
    assert_eq!(dir.snapshot_files().len(), 2);
}

#[tokio::test]
async fn without_an_output_path_snapshots_are_off() {
    let (_, app) = running(Limits::default());
    let response = send(&app, snapshot_request()).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert!(text(response).await.contains("snapshots are off"));
}

#[tokio::test]
async fn a_full_queue_gives_503_to_a_snapshot_and_a_second_snapshot_at_once_gives_409() {
    let dir = TempDir::new("busy");
    let limits = Limits {
        queue_capacity: 2,
        ..Limits::default()
    };
    // No consumer: the first snapshot is queued and then waits for an answer that
    // never comes, which is exactly "a snapshot is being written".
    let (state, mut rx, _aggregator, _watch) = new_state(limits, clock()).expect("valid");
    let state = state.with_snapshots(&dir.out(), 50);
    let app = router(state.clone());
    let first = {
        let app = app.clone();
        tokio::spawn(async move { send(&app, snapshot_request()).await.status() })
    };
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    // A second one while the first is waiting: refused, not queued. The timeout turns a
    // missing busy check into a failing test instead of a hang (the second request would
    // wait for an answer that never comes).
    let second = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        send(&app, snapshot_request()),
    )
    .await
    .expect("the second snapshot must be refused at once, not queued");
    assert_eq!(second.status(), StatusCode::CONFLICT);
    // Free the first: dropping the receiver drops its reply handle, so it fails cleanly
    // with 500, and the busy flag is cleared by the guard.
    assert!(matches!(rx.try_recv(), Ok(Msg::Snapshot { .. })));
    drop(rx);
    assert_eq!(
        first.await.expect("task"),
        StatusCode::INTERNAL_SERVER_ERROR
    );

    // A full queue gives 503 to a snapshot like to any other request.
    let limits = Limits {
        queue_capacity: 1,
        ..Limits::default()
    };
    let (state, _rx, _aggregator, _watch) = new_state(limits, clock()).expect("valid");
    let state = state.with_snapshots(&dir.out(), 50);
    let app = router(state.clone());
    send_spans(&app, good_body()).await; // fills the only slot
    let full = send(&app, snapshot_request()).await;
    assert_eq!(full.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(full.headers()[header::RETRY_AFTER], "1");
}

// ----- the flag watcher (spec 08, FLAG) -----

use autopsy_recorder::flags::{parse_flag_file, FlagWatcher};
use autopsy_recorder::server::{read_flag_file, run_flag_watcher, WatchConfig};

fn flag_text(variant: &str) -> String {
    format!(
        r#"{{"flags":{{"paymentFailure":{{"state":"ENABLED","defaultVariant":"{variant}","variants":{{"off":0,"50%":0.5}}}}}}}}"#
    )
}

fn fast() -> WatchConfig {
    WatchConfig {
        period: std::time::Duration::from_millis(20),
        send_timeout: std::time::Duration::from_millis(150),
    }
}

fn watcher_for(text: &str) -> FlagWatcher {
    let mut map = std::collections::BTreeMap::new();
    map.insert("paymentFailure".to_owned(), vec!["payment".to_owned()]);
    FlagWatcher::new(parse_flag_file(text.as_bytes()).expect("valid"), map)
}

async fn pause(ms: u64) {
    tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
}

#[tokio::test]
async fn the_watcher_records_a_flip_and_its_undo_with_the_revert_link_and_its_source() {
    let dir = TempDir::new("watch1");
    let path = dir.0.join("flags.json");
    std::fs::write(&path, flag_text("off")).expect("write");
    let (state, _task) = spawn_recorder(Limits::default(), clock()).expect("valid");
    let handle = tokio::spawn(run_flag_watcher(
        state.clone(),
        watcher_for(&flag_text("off")),
        path.clone(),
        fast(),
    ));
    pause(80).await;
    // Nothing changed yet: the first reading is only the starting point.
    assert_eq!(state.counters().flag_changes_sent, 0);
    std::fs::write(&path, flag_text("50%")).expect("write");
    pause(120).await;
    std::fs::write(&path, flag_text("off")).expect("write");
    pause(120).await;
    handle.abort();
    assert_eq!(state.counters().flag_changes_sent, 2);
    // Data for the final bundle (two buckets), then finish and read the changes back.
    send_spans(
        &router(state.clone()),
        spans_at("payment", &[1_700_000_050, 1_700_000_064, 1_700_000_072], 1),
    )
    .await;
    pause(100).await;
    let bundle = state.finish().await.expect("bundle");
    let changes = bundle.changes();
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].description, "paymentFailure: off -> 50%");
    assert_eq!(
        changes[0].source,
        Some(autopsy_core::ChangeSource::FlagWatcher)
    );
    assert_eq!(changes[1].reverts.as_ref(), Some(&changes[0].id));
}

#[tokio::test]
async fn a_half_written_or_missing_file_is_skipped_counted_and_survived() {
    let dir = TempDir::new("watch2");
    let path = dir.0.join("flags.json");
    std::fs::write(&path, flag_text("off")).expect("write");
    let (state, _task) = spawn_recorder(Limits::default(), clock()).expect("valid");
    let handle = tokio::spawn(run_flag_watcher(
        state.clone(),
        watcher_for(&flag_text("off")),
        path.clone(),
        fast(),
    ));
    pause(60).await;
    std::fs::write(&path, r#"{"flags":{"paymentFailure":{"state":"ENA"#).expect("write");
    pause(80).await;
    std::fs::remove_file(&path).expect("remove");
    pause(80).await;
    // The file comes back unchanged: no change is recorded for the outage.
    std::fs::write(&path, flag_text("off")).expect("write");
    pause(80).await;
    handle.abort();
    let counters = state.counters();
    assert!(counters.flag_read_errors >= 2, "{counters:?}");
    assert_eq!(counters.flag_changes_sent, 0);
}

/// FLAG-8: no room in the queue means the edit is tried again, never lost, and once
/// it is in, never recorded twice.
#[tokio::test]
async fn a_change_that_finds_no_room_is_retried_and_recorded_exactly_once() {
    let dir = TempDir::new("watch3");
    let path = dir.0.join("flags.json");
    std::fs::write(&path, flag_text("off")).expect("write");
    let limits = Limits {
        queue_capacity: 1,
        ..Limits::default()
    };
    // No consumer yet: fill the only slot, so the watcher's change has to wait.
    let (state, mut rx, aggregator, snapshot_tx) = new_state(limits, clock()).expect("valid");
    let app = router(state.clone());
    send_spans(&app, good_body()).await;
    let handle = tokio::spawn(run_flag_watcher(
        state.clone(),
        watcher_for(&flag_text("off")),
        path.clone(),
        fast(),
    ));
    pause(60).await;
    std::fs::write(&path, flag_text("50%")).expect("write");
    // Several ticks pass with a full queue. Nothing is lost and nothing is sent yet.
    pause(500).await;
    assert_eq!(state.counters().flag_changes_sent, 0);
    // Now start the consumer: it drains the queue, and the watcher's retry gets in.
    let consumer = tokio::spawn(autopsy_recorder::server::run_aggregator(
        std::mem::replace(&mut rx, tokio::sync::mpsc::channel(1).1),
        aggregator,
        snapshot_tx,
    ));
    pause(600).await;
    handle.abort();
    // Exactly one change, however many ticks retried it.
    assert_eq!(state.counters().flag_changes_sent, 1);
    send_spans(
        &app,
        spans_at("payment", &[1_700_000_050, 1_700_000_064, 1_700_000_072], 1),
    )
    .await;
    pause(100).await;
    let bundle = state.finish().await.expect("bundle");
    assert_eq!(bundle.changes().len(), 1);
    let _ = consumer.await;
}

/// A reader that hands out zeros for ever and counts how many it gave. If the bound is
/// missing, reading it would never finish (and fill memory); the test would hang.
struct Endless(std::rc::Rc<std::cell::Cell<usize>>);

impl std::io::Read for Endless {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        // Never hand out more than a safety margin, so a missing bound FAILS the
        // assertion below instead of hanging or exhausting memory.
        if self.0.get() > 1_000_000 {
            return Err(std::io::Error::other("the reader was drained past 1 MB"));
        }
        buf.fill(0);
        self.0.set(self.0.get() + buf.len());
        Ok(buf.len())
    }
}

#[test]
fn reading_stops_one_byte_past_the_cap_however_much_more_is_available() {
    let given = std::rc::Rc::new(std::cell::Cell::new(0));
    let bytes =
        autopsy_recorder::server::read_bounded(Endless(given.clone()), 1_000).expect("bounded");
    // cap + 1: enough to know the input is too big, and not one byte more is kept.
    assert_eq!(bytes.len(), 1_001);
    // The reader was asked for a small multiple of the cap, not "everything".
    assert!(given.get() < 100_000, "{} bytes were pulled", given.get());
}

#[test]
fn a_flag_file_over_the_cap_is_refused() {
    let dir = TempDir::new("watch4");
    let path = dir.0.join("flags.json");
    let file = std::fs::File::create(&path).expect("create");
    file.set_len(2 * 1024 * 1024).expect("sparse"); // 2 MiB of zeros, over the 1 MiB cap
    let result = read_flag_file(&path);
    assert!(result.err().is_some_and(|e| e.contains("larger than")));
}

#[tokio::test]
async fn a_loopback_recorder_refuses_a_foreign_host_name() {
    // DNS rebinding: the attacker's page reaches 127.0.0.1 under the attacker's own name.
    let (state, _task) = spawn_recorder(Limits::default(), clock()).expect("valid limits");
    let app = router(state.with_local_host_only());
    let with_host = |host: &str, path: &str| {
        let mut request = post(path, "application/json", None, b"{}".to_vec());
        if path == "/status" {
            *request.method_mut() = axum::http::Method::GET;
        }
        request
            .headers_mut()
            .insert("host", host.parse().expect("header value"));
        request
    };
    for path in ["/changes", "/snapshot", "/status", "/v1/traces"] {
        for foreign in [
            "evil.example",
            "evil.example:4318",
            "127.0.0.1.evil.example",
        ] {
            let response = send(&app, with_host(foreign, path)).await;
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{foreign} {path}");
        }
    }
    for local in [
        "127.0.0.1:4318",
        "localhost:4318",
        "LOCALHOST",
        "[::1]:4318",
        "host.docker.internal:4318",
    ] {
        let response = send(&app, with_host(local, "/status")).await;
        assert_eq!(response.status(), StatusCode::OK, "{local}");
    }
    // No Host header at all is refused too.
    let mut bare = post("/changes", "application/json", None, b"{}".to_vec());
    bare.headers_mut().remove("host");
    assert_eq!(send(&app, bare).await.status(), StatusCode::FORBIDDEN);
}
