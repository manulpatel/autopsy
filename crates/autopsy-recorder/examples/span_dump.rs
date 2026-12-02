//! Debug tool: listen like the recorder, print message producer and consumer spans.
//!
//! `cargo run -p autopsy-recorder --example span_dump -- 127.0.0.1:4318 30`
//!
//! Prints, for every PRODUCER and CONSUMER span, its service, name, trace id, span id,
//! parent and links, so you can see how a message consumer is tied to its producer.
//! Runs for the given number of seconds (default 30). Written on 2026-12-02 to find
//! why no producer-to-consumer edge was recorded on the OpenTelemetry Demo.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use flate2::read::GzDecoder;
use opentelemetry_proto::tonic::common::v1::any_value::Value;
use opentelemetry_proto::tonic::trace::v1::span::SpanKind;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let addr = args.next().unwrap_or_else(|| "127.0.0.1:4318".to_owned());
    let secs: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(30);
    // Third argument `client`: print CLIENT spans and the attributes that name the
    // service they call, instead of message spans.
    let client = args.next().as_deref() == Some("client");
    let listener = TcpListener::bind(&addr).with_context(|| format!("bind {addr}"))?;
    listener.set_nonblocking(true)?;
    let end = Instant::now() + Duration::from_secs(secs);
    let over = |printed: usize| Instant::now() >= end || printed >= 4000;
    let mut printed = 0_usize;
    while !over(printed) {
        let (stream, _) = match listener.accept() {
            Ok(pair) => pair,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut reader = BufReader::new(stream);
        // Keep-alive: serve requests on this connection until it closes or times out.
        while !over(printed) {
            let mut length = 0_usize;
            let mut gzip = false;
            let mut first = String::new();
            if reader.read_line(&mut first).unwrap_or(0) == 0 {
                break;
            }
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                let lower = line.to_ascii_lowercase();
                if let Some(v) = lower.strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap_or(0);
                }
                if lower.starts_with("content-encoding:") && lower.contains("gzip") {
                    gzip = true;
                }
            }
            let mut body = vec![0_u8; length];
            if reader.read_exact(&mut body).is_err() {
                break;
            }
            let reply = b"HTTP/1.1 200 OK\r\ncontent-type: application/x-protobuf\r\ncontent-length: 0\r\n\r\n";
            reader.get_mut().write_all(reply)?;
            if !first.contains("/v1/traces") {
                continue;
            }
            let bytes = if gzip {
                let mut out = Vec::new();
                GzDecoder::new(&body[..]).read_to_end(&mut out)?;
                out
            } else {
                body
            };
            let request = autopsy_recorder::otlp::decode_request(&bytes)?;
            for rs in &request.resource_spans {
                let service = rs
                    .resource
                    .as_ref()
                    .and_then(|r| r.attributes.iter().find(|a| a.key == "service.name"))
                    .and_then(|a| a.value.as_ref())
                    .and_then(|v| match &v.value {
                        Some(Value::StringValue(s)) => Some(s.clone()),
                        _ => None,
                    })
                    .unwrap_or_default();
                for ss in &rs.scope_spans {
                    for span in &ss.spans {
                        let kind = SpanKind::try_from(span.kind).unwrap_or(SpanKind::Unspecified);
                        if client {
                            if kind != SpanKind::Client {
                                continue;
                            }
                            let target: Vec<String> = span
                                .attributes
                                .iter()
                                .filter(|a| {
                                    matches!(
                                        a.key.as_str(),
                                        "server.address"
                                            | "net.peer.name"
                                            | "peer.service"
                                            | "rpc.service"
                                            | "http.host"
                                            | "url.full"
                                            | "http.url"
                                    )
                                })
                                .map(|a| {
                                    let v = match a.value.as_ref().and_then(|v| v.value.as_ref()) {
                                        Some(Value::StringValue(s)) => s.clone(),
                                        Some(other) => format!("{other:?}"),
                                        None => String::new(),
                                    };
                                    format!("{}={v}", a.key)
                                })
                                .collect();
                            println!("{service:16} CLIENT {:32} {}", span.name, target.join(" "));
                            printed += 1;
                            continue;
                        }
                        if !matches!(kind, SpanKind::Producer | SpanKind::Consumer) {
                            continue;
                        }
                        let links: Vec<String> = span
                            .links
                            .iter()
                            .map(|l| format!("{}/{}", hex(&l.trace_id), hex(&l.span_id)))
                            .collect();
                        println!(
                            "{service:16} {:9} {:28} trace {} span {} parent {:16} links {:?}",
                            kind.as_str_name(),
                            span.name,
                            hex(&span.trace_id),
                            hex(&span.span_id),
                            hex(&span.parent_span_id),
                            links
                        );
                        printed += 1;
                    }
                }
            }
        }
    }
    Ok(())
}
