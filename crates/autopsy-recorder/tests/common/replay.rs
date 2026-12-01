//! Turn a synthetic incident back into OTLP spans, and send them over TCP.
//!
//! Why: it proves the whole pipe (HTTP -> queue -> aggregator -> bundle ->
//! analysis) without the 6 GB OpenTelemetry Demo. The synthetic bundle only
//! has aggregates, so the spans we rebuild are approximate:
//! - counts and error totals per (service, 10 s bucket) are EXACT,
//! - latencies are the midpoints of the histogram ranges,
//! - edges are rebuilt by giving callee spans a parent in the caller,
//! - every span of one bucket shares one trace id (synthetic).
use std::collections::BTreeMap;

use autopsy_core::{bucket_bounds, BucketTs, Bundle, ServiceId};
use opentelemetry_proto::tonic::trace::v1::{Span, Status};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::{encode, gzip, request, NANOS};

/// One request to send: the service it speaks for and its spans.
pub struct Batch {
    pub service: String,
    pub spans: Vec<Span>,
}

/// Spans of one (service, bucket), before they get parents.
struct Pool {
    spans: Vec<Span>,
    /// Indexes of error spans not yet used as a linked child.
    free_errors: Vec<usize>,
    free_oks: Vec<usize>,
}

/// Expand every series and edge of `bundle` into spans.
/// `shift_secs` moves every timestamp (use a multiple of 10 so buckets stay aligned).
pub fn expand(bundle: &Bundle, shift_secs: i64) -> Vec<Batch> {
    let mut next_id: u64 = 0;
    let mut pools: BTreeMap<(BucketTs, ServiceId), Pool> = BTreeMap::new();
    for entry in bundle.series() {
        let count = entry.stats.count();
        let errors = entry.stats.errors();
        // Latencies, smallest first: the midpoint of each histogram range.
        let mut latencies_us: Vec<u64> = Vec::new();
        for (index, n) in entry.stats.hist().buckets() {
            let (lo, hi) = bucket_bounds(index);
            for _ in 0..n {
                latencies_us.push(lo + (hi - lo) / 2);
            }
        }
        // Trace ids are shifted with the times; the id only has to be the same
        // for every span of one bucket.
        let trace = trace_id(entry.bucket);
        let mut pool = Pool {
            spans: Vec::new(),
            free_errors: Vec::new(),
            free_oks: Vec::new(),
        };
        for (i, latency_us) in latencies_us.iter().enumerate() {
            next_id += 1;
            // Spread the errors evenly over the latencies (Bresenham style):
            // span i is an error when the running total steps up.
            let i64_i = i as u64;
            let is_error = (i64_i + 1) * errors / count > i64_i * errors / count;
            let end_secs =
                u64::try_from(entry.bucket.secs() + shift_secs).unwrap_or(0) + 1 + i64_i % 8;
            pool.spans.push(Span {
                trace_id: trace.clone(),
                span_id: next_id.to_be_bytes().to_vec(),
                kind: 2,
                start_time_unix_nano: end_secs * NANOS - latency_us * 1_000,
                end_time_unix_nano: end_secs * NANOS,
                status: is_error.then(|| Status {
                    code: 2,
                    ..Default::default()
                }),
                ..Default::default()
            });
            if is_error {
                pool.free_errors.push(i);
            } else {
                pool.free_oks.push(i);
            }
        }
        pools.insert((entry.bucket, entry.service.clone()), pool);
    }
    // Edges: give `n` callee spans (`e` of them errors) a parent in the caller.
    for entry in bundle.edges() {
        let caller_ids: Vec<Vec<u8>> = match pools.get(&(entry.bucket, entry.edge.caller.clone())) {
            Some(p) if !p.spans.is_empty() => p.spans.iter().map(|s| s.span_id.clone()).collect(),
            _ => continue,
        };
        let Some(callee) = pools.get_mut(&(entry.bucket, entry.edge.callee.clone())) else {
            continue;
        };
        let want_errors = usize::try_from(entry.stats.errors()).unwrap_or(0);
        let want_oks = usize::try_from(entry.stats.count() - entry.stats.errors()).unwrap_or(0);
        let mut chosen: Vec<usize> = Vec::new();
        for _ in 0..want_errors {
            chosen.extend(callee.free_errors.pop());
        }
        for _ in 0..want_oks {
            chosen.extend(callee.free_oks.pop());
        }
        for (k, index) in chosen.into_iter().enumerate() {
            callee.spans[index].parent_span_id = caller_ids[k % caller_ids.len()].clone();
        }
    }
    // Requests in time order, one per (bucket, service), chunked.
    let mut batches = Vec::new();
    for ((_, service), pool) in pools {
        for chunk in pool.spans.chunks(400) {
            batches.push(Batch {
                service: service.as_str().to_owned(),
                spans: chunk.to_vec(),
            });
        }
    }
    batches
}

fn trace_id(bucket: BucketTs) -> Vec<u8> {
    let mut id = vec![0_u8; 16];
    id[8..].copy_from_slice(&bucket.secs().to_be_bytes());
    // The bucket time is never 0 here, so the id is never all zeros.
    id
}

/// One span in the bucket AFTER the window, to close the last real bucket
/// (the newest bucket is "still filling" and is not exported).
pub fn sentinel(bundle: &Bundle, service: &str, shift_secs: i64) -> Batch {
    let end = u64::try_from(bundle.window().end.secs() + shift_secs).unwrap_or(0) + 5;
    Batch {
        service: service.to_owned(),
        spans: vec![Span {
            trace_id: vec![9; 16],
            span_id: vec![9; 8],
            kind: 2,
            start_time_unix_nano: end * NANOS - 1_000_000,
            end_time_unix_nano: end * NANOS,
            ..Default::default()
        }],
    }
}

/// The body of `POST /changes` for each change, in time order.
pub fn change_bodies(bundle: &Bundle, shift_secs: i64) -> Vec<String> {
    let mut bodies = Vec::new();
    for change in bundle.changes() {
        let Ok(mut json) = serde_json::to_value(change) else {
            continue;
        };
        json["at_unix_secs"] = serde_json::json!(change.at_unix_secs + shift_secs);
        bodies.push(json.to_string());
    }
    bodies
}

/// What came back from one HTTP exchange.
pub struct Reply {
    pub status: u16,
    pub head: String,
    pub body: Vec<u8>,
}

/// POST over a fresh TCP connection (`Connection: close`, so reading to the
/// end of the stream gives the whole answer).
pub async fn tcp_post(
    addr: &str,
    path: &str,
    content_type: &str,
    encoding: Option<&str>,
    body: &[u8],
) -> std::io::Result<Reply> {
    let mut stream = TcpStream::connect(addr).await?;
    let mut head = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(encoding) = encoding {
        head.push_str(&format!("Content-Encoding: {encoding}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    read_reply(stream).await
}

/// GET over a fresh TCP connection, for `/status`.
pub async fn tcp_get(addr: &str, path: &str) -> std::io::Result<Reply> {
    let mut stream = TcpStream::connect(addr).await?;
    let head = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream.write_all(head.as_bytes()).await?;
    read_reply(stream).await
}

/// Read the whole answer (the server closes the connection) and split head and body.
async fn read_reply(mut stream: TcpStream) -> std::io::Result<Reply> {
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|p| p + 4)
        .unwrap_or(raw.len());
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    Ok(Reply {
        status,
        head,
        body: raw[split..].to_vec(),
    })
}

/// Send one batch, retrying on 503 the way a correct OTLP client does.
/// Returns how many times the recorder said "not now".
pub async fn send_batch(
    addr: &str,
    batch: &Batch,
    gzip_it: bool,
    retry_sleep_ms: u64,
) -> std::io::Result<u32> {
    let body = encode(&request(&batch.service, batch.spans.clone()));
    let (payload, encoding) = if gzip_it {
        (gzip(&body), Some("gzip"))
    } else {
        (body, None)
    };
    let mut refusals = 0;
    loop {
        let reply = tcp_post(
            addr,
            "/v1/traces",
            "application/x-protobuf",
            encoding,
            &payload,
        )
        .await?;
        match reply.status {
            200 => return Ok(refusals),
            503 => {
                refusals += 1;
                tokio::time::sleep(std::time::Duration::from_millis(retry_sleep_ms)).await;
            }
            other => {
                return Err(std::io::Error::other(format!(
                    "unexpected status {other}: {}",
                    String::from_utf8_lossy(&reply.body)
                )))
            }
        }
    }
}
