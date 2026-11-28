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
