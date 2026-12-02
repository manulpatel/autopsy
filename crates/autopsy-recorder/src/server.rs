//! The HTTP side: handlers, the bounded queue and the aggregator task.
//!
//! The one idea to learn here (spec 05, "Learn first" 5 and 6): handlers must
//! NEVER wait for the aggregator. They hand a batch over with `try_send` on a
//! bounded channel. If the channel is full they answer 503 and the sender
//! decides when to retry. That is backpressure.
//!
//! Order of checks is cheapest first, so a bad request costs us as little as
//! possible: method/path (axum) -> content type -> content encoding -> body
//! size -> gunzip size -> protobuf decode -> convert -> `try_send`.
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use autopsy_core::{Bundle, ChangeEvent};
use axum::body::{to_bytes, Body};
use axum::extract::State;
use axum::http::header::{CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, RETRY_AFTER};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use flate2::read::GzDecoder;
use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceResponse;
use prost::Message;
use serde::Serialize;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::aggregate::{Aggregator, ChangeDraft, ChangeError, Observation, Snapshot};
use crate::config::{ConfigError, Limits};
use crate::export::{write_bundle, ExportError};
use crate::flags::{
    parse_flag_file, FlagFileError, FlagSet, FlagWatcher, Planned, MAX_FLAG_FILE_BYTES,
};
use crate::otlp::{decode_request, to_observations, ConvertCounts};

const PROTOBUF: &str = "application/x-protobuf";
const JSON: &str = "application/json";
/// How long `POST /changes` waits for the aggregator's answer.
const CHANGE_REPLY_TIMEOUT: Duration = Duration::from_secs(2);

/// Where the current time comes from. A function, so tests can fix it.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// The real clock: whole Unix seconds. Only the recorder may read it (core may not).
pub fn system_clock() -> Clock {
    Arc::new(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
            .unwrap_or(0)
    })
}

/// What travels through the bounded channel to the aggregator.
#[derive(Debug)]
pub enum Msg {
    Spans {
        received_at_secs: i64,
        spans: Vec<Observation>,
        converted: ConvertCounts,
    },
    Change {
        received_at_secs: i64,
        draft: ChangeDraft,
        reply: oneshot::Sender<Result<ChangeEvent, ChangeError>>,
    },
    /// Build the bundle of everything recorded so far and KEEP RUNNING. The
    /// aggregator reads its statistics (`build_bundle` takes `&self`), so the
    /// compiler guarantees that taking a snapshot changes none of them.
    Snapshot {
        reply: oneshot::Sender<Result<Bundle, ExportError>>,
    },
    /// Stop after everything queued before it, and answer with the bundle.
    Finish {
        reply: oneshot::Sender<Result<Bundle, ExportError>>,
    },
}

/// Request-level counters, bumped by many handlers at once.
///
/// `AtomicU64::fetch_add` is safe from many threads without a lock.
/// `Relaxed` ordering is enough: each counter stands alone, and no other
/// data is published through it.
#[derive(Debug, Default)]
pub struct HandlerCounters {
    requests: AtomicU64,
    accepted: AtomicU64,
    rejected_overload: AtomicU64,
    rejected_bad_request: AtomicU64,
    rejected_unsupported: AtomicU64,
    rejected_too_large: AtomicU64,
    failed_internal: AtomicU64,
    snapshots_written: AtomicU64,
    flag_reads: AtomicU64,
    flag_read_errors: AtomicU64,
    flag_changes_sent: AtomicU64,
    flag_changes_no_service: AtomicU64,
}

/// A plain copy of `HandlerCounters`, for `/status` and tests.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct HandlerSnapshot {
    pub requests: u64,
    pub accepted: u64,
    pub rejected_overload: u64,
    pub rejected_bad_request: u64,
    pub rejected_unsupported: u64,
    pub rejected_too_large: u64,
    pub failed_internal: u64,
    pub snapshots_written: u64,
    pub flag_reads: u64,
    pub flag_read_errors: u64,
    pub flag_changes_sent: u64,
    pub flag_changes_no_service: u64,
}

impl HandlerCounters {
    pub fn snapshot(&self) -> HandlerSnapshot {
        let read = |c: &AtomicU64| c.load(Ordering::Relaxed);
        HandlerSnapshot {
            requests: read(&self.requests),
            accepted: read(&self.accepted),
            rejected_overload: read(&self.rejected_overload),
            rejected_bad_request: read(&self.rejected_bad_request),
            rejected_unsupported: read(&self.rejected_unsupported),
            rejected_too_large: read(&self.rejected_too_large),
            failed_internal: read(&self.failed_internal),
            snapshots_written: read(&self.snapshots_written),
            flag_reads: read(&self.flag_reads),
            flag_read_errors: read(&self.flag_read_errors),
            flag_changes_sent: read(&self.flag_changes_sent),
            flag_changes_no_service: read(&self.flag_changes_no_service),
        }
    }
}

fn bump(counter: &AtomicU64) {
    counter.fetch_add(1, Ordering::Relaxed);
}

/// Where snapshots go, and the two limits on them (spec 08, SNAP).
///
/// The file name is built HERE from `--out`; a request never supplies a path, so a
/// caller cannot make the recorder write anywhere it likes.
#[derive(Debug)]
pub struct SnapshotTarget {
    dir: PathBuf,
    stem: String,
    max_files: usize,
    /// One snapshot at a time: encoding and writing a bundle takes tens of milliseconds.
    busy: AtomicBool,
    written: AtomicU64,
}

impl SnapshotTarget {
    /// `incident.autopsy` gives files like `incident.snapshot-1700000000-1.autopsy`
    /// next to it.
    pub fn from_out(out: &Path, max_files: usize) -> Self {
        let dir = out
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let name = out.file_name().map_or_else(
            || "incident".to_owned(),
            |n| n.to_string_lossy().into_owned(),
        );
        let stem = name.strip_suffix(".autopsy").unwrap_or(&name).to_owned();
        Self {
            dir,
            stem,
            max_files,
            busy: AtomicBool::new(false),
            written: AtomicU64::new(0),
        }
    }

    fn path_for(&self, now_secs: i64, number: u64) -> PathBuf {
        self.dir.join(format!(
            "{}.snapshot-{now_secs}-{number}.autopsy",
            self.stem
        ))
    }
}

/// Clears the "a snapshot is running" flag when it goes out of scope.
///
/// `Drop` runs on EVERY way out of the handler: success, an early `?`, and the
/// handler's future being dropped when a client hangs up. Clearing the flag by hand
/// at the end would be skipped by an early return, and every later snapshot would be
/// refused for ever.
struct BusyGuard<'a>(&'a AtomicBool);

impl<'a> BusyGuard<'a> {
    /// `None` if a snapshot is already running.
    fn take(flag: &'a AtomicBool) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self(flag))
    }
}

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Everything a handler needs. Cloned per request: cloning a `Sender`, an
/// `Arc` or a `watch::Receiver` only bumps a reference count.
#[derive(Clone)]
pub struct AppState {
    tx: mpsc::Sender<Msg>,
    counters: Arc<HandlerCounters>,
    snapshot: watch::Receiver<Snapshot>,
    limits: Arc<Limits>,
    clock: Clock,
    snapshots: Option<Arc<SnapshotTarget>>,
    /// When set, requests whose `Host` header is not a local name get 403.
    local_host_only: bool,
}

impl AppState {
    /// Refuse requests whose `Host` header is not `localhost`, `127.0.0.1`, `[::1]` or
    /// `host.docker.internal`. Use it when the server listens on a loopback address.
    ///
    /// Why: a web page cannot read or write to `127.0.0.1` directly, but an attacker's
    /// domain can be pointed at `127.0.0.1` after the page loads (DNS rebinding). The
    /// browser then treats the recorder as the same site and sends any content type.
    /// The `Host` header still carries the attacker's name, so checking it closes that door.
    pub fn with_local_host_only(mut self) -> Self {
        self.local_host_only = true;
        self
    }

    /// Turn on `POST /snapshot`, writing next to `out`. Without this call the
    /// endpoint answers 409 ("snapshots are off"), so tests and embedders opt in.
    pub fn with_snapshots(mut self, out: &Path, max_files: usize) -> Self {
        self.snapshots = Some(Arc::new(SnapshotTarget::from_out(out, max_files)));
        self
    }

    pub fn counters(&self) -> HandlerSnapshot {
        self.counters.snapshot()
    }

    /// Ask the aggregator to finish and give back the bundle.
    ///
    /// Uses a waiting `send`, which is fine here: this runs once, from the
    /// shutdown code, never inside a request handler. The channel is first
    /// in, first out, so every batch queued earlier is processed before the
    /// aggregator sees `Finish`. That is the "drain".
    pub async fn finish(&self) -> Result<Bundle, ExportError> {
        let (reply, answer) = oneshot::channel();
        if self.tx.send(Msg::Finish { reply }).await.is_err() {
            return Err(ExportError::NothingRecorded);
        }
        answer.await.unwrap_or(Err(ExportError::NothingRecorded))
    }
}

/// Build the state and the receiving end of the channel, WITHOUT starting
/// the aggregator task. Tests use this to hold the receiver themselves, which
/// makes the queue fill up on purpose (the backpressure test).
pub fn new_state(
    limits: Limits,
    clock: Clock,
) -> Result<
    (
        AppState,
        mpsc::Receiver<Msg>,
        Aggregator,
        watch::Sender<Snapshot>,
    ),
    ConfigError,
> {
    limits.validate()?;
    // Bounded: this is the whole point of the design. See `try_send` below.
    let (tx, rx) = mpsc::channel(limits.queue_capacity);
    let aggregator = Aggregator::new(limits.clone());
    let (snapshot_tx, snapshot) = watch::channel(aggregator.snapshot());
    let state = AppState {
        tx,
        counters: Arc::new(HandlerCounters::default()),
        snapshot,
        limits: Arc::new(limits),
        clock,
        snapshots: None,
        local_host_only: false,
    };
    Ok((state, rx, aggregator, snapshot_tx))
}

/// Start the aggregator task and return the state for `router`.
pub fn spawn_recorder(
    limits: Limits,
    clock: Clock,
) -> Result<(AppState, JoinHandle<()>), ConfigError> {
    let (state, rx, aggregator, snapshot_tx) = new_state(limits, clock)?;
    let task = tokio::spawn(run_aggregator(rx, aggregator, snapshot_tx));
    Ok((state, task))
}

/// The only owner of the `Aggregator`. Runs until `Finish` or until every
/// sender is gone.
pub async fn run_aggregator(
    mut rx: mpsc::Receiver<Msg>,
    mut aggregator: Aggregator,
    snapshot_tx: watch::Sender<Snapshot>,
) {
    while let Some(msg) = rx.recv().await {
        match msg {
            Msg::Spans {
                received_at_secs,
                spans,
                converted,
            } => {
                aggregator.note_conversion(&converted);
                aggregator.ingest(received_at_secs, spans);
            }
            Msg::Change {
                received_at_secs,
                draft,
                reply,
            } => {
                // The handler may have timed out and gone: ignore a failed send.
                let _ = reply.send(aggregator.add_change(received_at_secs, draft));
            }
            Msg::Snapshot { reply } => {
                report_left_out(&aggregator);
                // The requester may have gone: ignore a failed send.
                let _ = reply.send(aggregator.build_bundle());
            }
            Msg::Finish { reply } => {
                report_left_out(&aggregator);
                let _ = reply.send(aggregator.build_bundle());
                snapshot_tx.send_replace(aggregator.snapshot());
                break;
            }
        }
        snapshot_tx.send_replace(aggregator.snapshot());
    }
}

/// Say so when an export leaves out spans from before the recording went live, or
/// derived deploys that do not fit. Run only at export (it scans the stored buckets),
/// never per batch.
fn report_left_out(aggregator: &Aggregator) {
    let left_out = aggregator.spans_before_live();
    if left_out > 0 {
        eprintln!(
            "note: {left_out} spans from before the recording went live (a slow exporter's late \
             spans) were left out of the bundle, so they do not stretch its start"
        );
    }
    // Spec 08, DEP-5: recorded changes always win the room under the bundle's limit.
    let dropped = aggregator.stats().deploys_dropped;
    if dropped > 0 {
        eprintln!(
            "note: {dropped} deploys seen in service.version were left out of the bundle \
             (the latest ones): the recorded changes already fill the 1000-change limit"
        );
    }
}

/// The routes. Unknown paths get 404 and wrong methods 405 from axum itself.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/v1/traces", post(traces))
        .route("/changes", post(changes))
        .route("/snapshot", post(snapshot))
        .route("/status", get(status))
        .with_state(state)
}

/// Whether the `Host` header names this machine (port ignored, case ignored).
fn host_is_local(headers: &HeaderMap) -> bool {
    let Some(raw) = headers.get(axum::http::header::HOST) else {
        return false;
    };
    let Ok(raw) = raw.to_str() else {
        return false;
    };
    let host = raw.trim().to_ascii_lowercase();
    // `[::1]:4318` keeps its brackets; `name:4318` loses the port.
    let name = if host.starts_with('[') {
        host.split(']').next().map(|h| format!("{h}]"))
    } else {
        host.split(':').next().map(str::to_owned)
    };
    matches!(
        name.as_deref(),
        Some("localhost" | "127.0.0.1" | "[::1]" | "host.docker.internal")
    )
}

/// `Some(403)` when the guard is on and the `Host` header is not local.
fn refuse_foreign_host(state: &AppState, headers: &HeaderMap) -> Option<Response> {
    if state.local_host_only && !host_is_local(headers) {
        bump(&state.counters.rejected_bad_request);
        return Some((StatusCode::FORBIDDEN, "unexpected Host header").into_response());
    }
    None
}

/// Why a request was refused, and with which status.
#[derive(Debug)]
enum Reject {
    Unsupported(&'static str),
    TooLarge(&'static str),
    BadRequest(String),
    Conflict(String),
    Overloaded,
    Internal(&'static str),
}

impl Reject {
    fn into_response(self, counters: &HandlerCounters) -> Response {
        let (status, text, counter) = match self {
            Reject::Unsupported(t) => (
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                t.to_owned(),
                &counters.rejected_unsupported,
            ),
            Reject::TooLarge(t) => (
                StatusCode::PAYLOAD_TOO_LARGE,
                t.to_owned(),
                &counters.rejected_too_large,
            ),
            Reject::BadRequest(t) => (StatusCode::BAD_REQUEST, t, &counters.rejected_bad_request),
            Reject::Conflict(t) => (StatusCode::CONFLICT, t, &counters.rejected_bad_request),
            Reject::Overloaded => (
                StatusCode::SERVICE_UNAVAILABLE,
                "queue full, retry later".to_owned(),
                &counters.rejected_overload,
            ),
            Reject::Internal(t) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                t.to_owned(),
                &counters.failed_internal,
            ),
        };
        bump(counter);
        let mut response = (status, text).into_response();
        if status == StatusCode::SERVICE_UNAVAILABLE {
            // The OTLP spec says clients should honour this on 503.
            response
                .headers_mut()
                .insert(RETRY_AFTER, HeaderValue::from_static("1"));
        }
        response
    }
}

/// `Content-Type` without parameters, lower-cased: `"Application/JSON; charset=utf-8"` -> `"application/json"`.
fn media_type(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(CONTENT_TYPE)?.to_str().ok()?;
    let essence = raw.split(';').next().unwrap_or("");
    Some(essence.trim().to_ascii_lowercase())
}

/// Read the whole body, at most `limit` bytes.
///
/// Memory stays bounded: `to_bytes` stops with an error as soon as the limit
/// is passed, it never buffers the rest.
async fn read_body(headers: &HeaderMap, body: Body, limit: usize) -> Result<Vec<u8>, Reject> {
    // A truthful Content-Length lets us refuse before reading a single byte.
    let declared = headers
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok());
    if declared.is_some_and(|n| n > limit) {
        return Err(Reject::TooLarge("body too large"));
    }
    match to_bytes(body, limit).await {
        Ok(bytes) => Ok(bytes.to_vec()),
        // Over the limit while streaming (a lying or missing Content-Length).
        // A dropped connection ends up here too; nobody reads that answer.
        Err(_) => Err(Reject::TooLarge("body too large")),
    }
}

/// Gunzip at most `limit` bytes. `take(limit + 1)` stops the decoder one byte
/// past the limit, so a gzip bomb is never inflated: we read `limit + 1`
/// bytes at most, notice we passed the limit, and refuse.
fn gunzip_bounded(compressed: &[u8], limit: usize) -> Result<Vec<u8>, Reject> {
    let cap = u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1);
    let mut out = Vec::new();
    GzDecoder::new(compressed)
        .take(cap)
        .read_to_end(&mut out)
        .map_err(|_| Reject::BadRequest("corrupt gzip data".to_owned()))?;
    if out.len() > limit {
        return Err(Reject::TooLarge("decompressed body too large"));
    }
    Ok(out)
}

async fn traces(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    bump(&state.counters.requests);
    if let Some(refusal) = refuse_foreign_host(&state, &headers) {
        return refusal;
    }
    match handle_traces(&state, &headers, body).await {
        Ok(()) => {
            bump(&state.counters.accepted);
            // 200 means "queued", not "counted" (limit 3 in the spec). An empty
            // ExportTraceServiceResponse encodes to zero bytes.
            (
                StatusCode::OK,
                [(CONTENT_TYPE, PROTOBUF)],
                ExportTraceServiceResponse::default().encode_to_vec(),
            )
                .into_response()
        }
        Err(reject) => reject.into_response(&state.counters),
    }
}

async fn handle_traces(state: &AppState, headers: &HeaderMap, body: Body) -> Result<(), Reject> {
    if media_type(headers).as_deref() != Some(PROTOBUF) {
        return Err(Reject::Unsupported(
            "send application/x-protobuf (JSON is not supported)",
        ));
    }
    let gzip = match headers.get(CONTENT_ENCODING).map(|v| v.to_str()) {
        None => false,
        Some(Ok(v)) if v.trim().eq_ignore_ascii_case("gzip") => true,
        Some(Ok(v)) if v.trim().eq_ignore_ascii_case("identity") => false,
        Some(_) => return Err(Reject::Unsupported("only gzip or no content encoding")),
    };
    let raw = read_body(headers, body, state.limits.max_body_bytes).await?;
    let bytes = if gzip {
        gunzip_bounded(&raw, state.limits.max_decompressed_bytes)?
    } else if raw.len() > state.limits.max_decompressed_bytes {
        return Err(Reject::TooLarge("body too large"));
    } else {
        raw
    };
    let request = decode_request(&bytes)
        .map_err(|_| Reject::BadRequest("not a valid ExportTraceServiceRequest".to_owned()))?;
    let (spans, converted) = to_observations(&request);
    let message = Msg::Spans {
        received_at_secs: (state.clock)(),
        spans,
        converted,
    };
    // `try_send` never waits. Full -> we answer 503 instead of piling up work.
    // On failure it hands the message back; we drop it (the sender retries).
    match state.tx.try_send(message) {
        Ok(()) => Ok(()),
        Err(mpsc::error::TrySendError::Full(_)) => Err(Reject::Overloaded),
        // The aggregator has stopped: retrying cannot help.
        Err(mpsc::error::TrySendError::Closed(_)) => Err(Reject::Internal("recorder is stopping")),
    }
}

async fn changes(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    bump(&state.counters.requests);
    if let Some(refusal) = refuse_foreign_host(&state, &headers) {
        return refusal;
    }
    match handle_change(&state, &headers, body).await {
        Ok(event) => match serde_json::to_vec(&event) {
            Ok(json) => {
                bump(&state.counters.accepted);
                ([(CONTENT_TYPE, JSON)], json).into_response()
            }
            Err(_) => {
                Reject::Internal("could not encode the answer").into_response(&state.counters)
            }
        },
        Err(reject) => reject.into_response(&state.counters),
    }
}

async fn handle_change(
    state: &AppState,
    headers: &HeaderMap,
    body: Body,
) -> Result<ChangeEvent, Reject> {
    // Only `application/json`. A web page cannot send that type to another
    // site without the site's permission, so a malicious page cannot forge
    // change events (a "simple" form post would use text/plain).
    if media_type(headers).as_deref() != Some(JSON) {
        return Err(Reject::Unsupported("send application/json"));
    }
    let bytes = read_body(headers, body, state.limits.max_change_body_bytes).await?;
    let draft: ChangeDraft = serde_json::from_slice(&bytes)
        .map_err(|e| Reject::BadRequest(format!("invalid change JSON: {e}")))?;
    let (reply, answer) = oneshot::channel();
    let message = Msg::Change {
        received_at_secs: (state.clock)(),
        draft,
        reply,
    };
    match state.tx.try_send(message) {
        Ok(()) => {}
        Err(mpsc::error::TrySendError::Full(_)) => return Err(Reject::Overloaded),
        Err(mpsc::error::TrySendError::Closed(_)) => {
            return Err(Reject::Internal("recorder is stopping"))
        }
    }
    // The aggregator owns the list of earlier changes, which the `reverts`
    // rules need, so we wait for its verdict, but not for ever.
    match tokio::time::timeout(CHANGE_REPLY_TIMEOUT, answer).await {
        Err(_) => Err(Reject::Overloaded),
        Ok(Err(_)) => Err(Reject::Internal("recorder is stopping")),
        Ok(Ok(Ok(event))) => Ok(event),
        Ok(Ok(Err(ChangeError::Full { max }))) => Err(Reject::Conflict(format!(
            "the recorder already holds {max} changes"
        ))),
        Ok(Ok(Err(error @ (ChangeError::Invalid(_) | ChangeError::Reserved)))) => {
            Err(Reject::BadRequest(error.to_string()))
        }
    }
}

// ----- the flag watcher (spec 08, FLAG) -----

/// How the watcher behaves. The defaults are the spec's; tests use shorter times.
#[derive(Debug, Clone, Copy)]
pub struct WatchConfig {
    /// How often the file is read.
    pub period: Duration,
    /// How long one change may wait for room in the queue before it is tried again
    /// on the next tick. (Rule 3 of `tech.md` is about HTTP handlers, which must answer
    /// at once. The watcher is one background task nobody waits on, so waiting a little
    /// for room is right, and the queue is still bounded.)
    pub send_timeout: Duration,
}

impl Default for WatchConfig {
    fn default() -> Self {
        Self {
            period: Duration::from_secs(1),
            send_timeout: Duration::from_secs(2),
        }
    }
}

/// Read at most `cap + 1` bytes from `reader`. `take(cap + 1)` stops the read one byte
/// past the limit, so an enormous or endless input cannot fill memory: we notice we
/// passed the limit and refuse, without having read the rest.
pub fn read_bounded(reader: impl Read, cap: usize) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(u64::try_from(cap).unwrap_or(u64::MAX).saturating_add(1))
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Read a flag file, never more than the cap.
pub fn read_flag_file(path: &std::path::Path) -> Result<FlagSet, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let bytes =
        read_bounded(file, MAX_FLAG_FILE_BYTES).map_err(|e| format!("{}: {e}", path.display()))?;
    parse_flag_file(&bytes).map_err(|e: FlagFileError| format!("{}: {e}", path.display()))
}

/// Re-read `path` every `config.period` and send each flag edit to the aggregator as a
/// change. Returns when the recorder is stopping.
///
/// Three rules keep it honest (spec 08, FLAG-8):
///  - an edit is sent through the same bounded queue as everything else;
///  - if the queue has no room for `send_timeout`, the edit is NOT marked as done, so the
///    next tick finds the same difference and tries again (never lost);
///  - once the edit is in the queue, the task waits for the answer and never sends it
///    again (never recorded twice). A timeout after queueing cannot mean "not done".
pub async fn run_flag_watcher(
    state: AppState,
    mut watcher: FlagWatcher,
    path: PathBuf,
    config: WatchConfig,
) {
    let mut ticker = tokio::time::interval(config.period);
    // If a tick is late (a slow disk, a stalled machine) skip the missed ones rather
    // than firing them all at once.
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        ticker.tick().await;
        let read_path = path.clone();
        // Reading a file is blocking work: keep it off the async worker threads.
        let reading = tokio::task::spawn_blocking(move || read_flag_file(&read_path)).await;
        let next = match reading {
            Ok(Ok(set)) => {
                bump(&state.counters.flag_reads);
                set
            }
            // A half-written file, a vanished file: skip this tick and change nothing.
            Ok(Err(_)) | Err(_) => {
                bump(&state.counters.flag_read_errors);
                continue;
            }
        };
        for planned in watcher.plan(&next, (state.clock)()) {
            match planned {
                Planned::NoServices { edit, first_time } => {
                    bump(&state.counters.flag_changes_no_service);
                    if first_time {
                        eprintln!(
                            "warning: flag \"{}\" changed but no service is known for it, so no change is recorded \
                             (add it to the service map, or set metadata.services on the flag)",
                            edit.key
                        );
                    }
                    watcher.settled(&edit, None);
                }
                Planned::Send { edit, draft } => {
                    let (reply, answer) = oneshot::channel();
                    let message = Msg::Change {
                        received_at_secs: (state.clock)(),
                        draft,
                        reply,
                    };
                    match state.tx.send_timeout(message, config.send_timeout).await {
                        Ok(()) => {}
                        // No room in time: leave the edit unsettled; the next tick tries again.
                        Err(mpsc::error::SendTimeoutError::Timeout(_)) => continue,
                        Err(mpsc::error::SendTimeoutError::Closed(_)) => return,
                    }
                    match answer.await {
                        Ok(Ok(event)) => {
                            bump(&state.counters.flag_changes_sent);
                            watcher.settled(
                                &edit,
                                Some((event.id, event.at_unix_secs, event.reverts)),
                            );
                        }
                        // The aggregator refused it for a reason a retry cannot fix
                        // (cap reached, a rule). Say so, and move on.
                        Ok(Err(error)) => {
                            eprintln!(
                                "warning: the change for flag \"{}\" was refused: {error}",
                                edit.key
                            );
                            watcher.settled(&edit, None);
                        }
                        // The aggregator is gone.
                        Err(_) => return,
                    }
                }
            }
        }
    }
}

/// What `POST /snapshot` answers.
#[derive(Serialize)]
struct SnapshotSummary {
    path: String,
    window_start: i64,
    window_end: i64,
    buckets: u32,
    changes: usize,
}

async fn snapshot(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    bump(&state.counters.requests);
    if let Some(refusal) = refuse_foreign_host(&state, &headers) {
        return refusal;
    }
    match handle_snapshot(&state, &headers, body).await {
        Ok(summary) => match serde_json::to_vec(&summary) {
            Ok(json) => {
                bump(&state.counters.accepted);
                ([(CONTENT_TYPE, JSON)], json).into_response()
            }
            Err(_) => {
                Reject::Internal("could not encode the answer").into_response(&state.counters)
            }
        },
        Err(reject) => reject.into_response(&state.counters),
    }
}

async fn handle_snapshot(
    state: &AppState,
    headers: &HeaderMap,
    body: Body,
) -> Result<SnapshotSummary, Reject> {
    let Some(target) = state.snapshots.as_ref() else {
        return Err(Reject::Conflict(
            "snapshots are off (the recorder was started without an output path)".to_owned(),
        ));
    };
    // Same rule as `/changes`: only application/json, so a web page in the browser
    // cannot make the recorder write files. The body itself is read and ignored,
    // which lets an alert webhook (whose body is its own JSON) call this endpoint.
    if media_type(headers).as_deref() != Some(JSON) {
        return Err(Reject::Unsupported("send application/json"));
    }
    read_body(headers, body, state.limits.max_change_body_bytes).await?;
    let written = target.written.load(Ordering::Acquire);
    if usize::try_from(written).unwrap_or(usize::MAX) >= target.max_files {
        return Err(Reject::Conflict(format!(
            "this recorder already wrote {} snapshots (the limit); restart it or raise the limit",
            target.max_files
        )));
    }
    let Some(_guard) = BusyGuard::take(&target.busy) else {
        return Err(Reject::Conflict(
            "another snapshot is being written".to_owned(),
        ));
    };
    let (reply, answer) = oneshot::channel();
    // `try_send` like everywhere else: a full queue is a 503, not a wait.
    match state.tx.try_send(Msg::Snapshot { reply }) {
        Ok(()) => {}
        Err(mpsc::error::TrySendError::Full(_)) => return Err(Reject::Overloaded),
        Err(mpsc::error::TrySendError::Closed(_)) => {
            return Err(Reject::Internal("recorder is stopping"))
        }
    }
    // The aggregator answers right after the batches queued before this message,
    // so this wait is bounded by the queue (at most `queue_capacity` batches).
    let bundle = match answer.await {
        Ok(Ok(bundle)) => bundle,
        Ok(Err(error @ ExportError::NothingRecorded)) => {
            return Err(Reject::Conflict(error.to_string()))
        }
        Ok(Err(_)) => return Err(Reject::Internal("could not build the bundle")),
        Err(_) => return Err(Reject::Internal("recorder is stopping")),
    };
    let path = target.path_for((state.clock)(), written + 1);
    let summary = SnapshotSummary {
        path: path.display().to_string(),
        window_start: bundle.window().start.secs(),
        window_end: bundle.window().end.secs(),
        buckets: bundle.window().bucket_count(),
        changes: bundle.changes().len(),
    };
    // Encoding (JSON, gzip) and the file write are blocking work. Done on a worker
    // thread of the async runtime they would stall every request scheduled on it.
    // `move` gives the closure ownership of the bundle and path: it may outlive this
    // handler, so it cannot borrow from it.
    let outcome = tokio::task::spawn_blocking(move || write_bundle(&path, &bundle)).await;
    match outcome {
        Ok(Ok(())) => {
            target.written.fetch_add(1, Ordering::AcqRel);
            bump(&state.counters.snapshots_written);
            Ok(summary)
        }
        Ok(Err(_)) | Err(_) => Err(Reject::Internal("could not write the snapshot file")),
    }
}

async fn status(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(refusal) = refuse_foreign_host(&state, &headers) {
        return refusal;
    }
    #[derive(Serialize)]
    struct Status<'a> {
        handler: HandlerSnapshot,
        aggregator: &'a Snapshot,
    }
    // `borrow()` holds a read lock inside the watch channel: finish with it
    // before any `.await` (there is none below).
    let snapshot = state.snapshot.borrow();
    let body = Status {
        handler: state.counters.snapshot(),
        aggregator: &snapshot,
    };
    match serde_json::to_string_pretty(&body) {
        Ok(json) => ([(CONTENT_TYPE, JSON)], json).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "could not encode status").into_response(),
    }
}
