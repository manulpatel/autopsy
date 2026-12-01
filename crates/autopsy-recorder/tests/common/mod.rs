//! Helpers shared by the integration tests and the `replay_synth` example.
//! Builds OTLP messages by hand and talks plain HTTP/1.1 over a TCP socket,
//! so no HTTP client crate is needed.
#![allow(dead_code)] // each test file uses a different part

use std::io::Write;

use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
use opentelemetry_proto::tonic::common::v1::any_value::Value;
use opentelemetry_proto::tonic::common::v1::{AnyValue, KeyValue};
use opentelemetry_proto::tonic::resource::v1::Resource;
use opentelemetry_proto::tonic::trace::v1::{ResourceSpans, ScopeSpans, Span, Status};
use prost::Message;

pub const NANOS: u64 = 1_000_000_000;

/// A SERVER span (kind 2) ending at `end_secs`, with 8-byte ids built from one byte each.
pub fn span(
    trace: u8,
    id: u8,
    parent: Option<u8>,
    end_secs: u64,
    latency_ms: u64,
    error: bool,
) -> Span {
    Span {
        trace_id: vec![trace; 16],
        span_id: vec![id; 8],
        parent_span_id: parent.map(|p| vec![p; 8]).unwrap_or_default(),
        kind: 2,
        start_time_unix_nano: end_secs * NANOS - latency_ms * 1_000_000,
        end_time_unix_nano: end_secs * NANOS,
        status: error.then(|| Status {
            code: 2,
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// One request holding the spans of ONE service.
pub fn request(service: &str, spans: Vec<Span>) -> ExportTraceServiceRequest {
    ExportTraceServiceRequest {
        resource_spans: vec![ResourceSpans {
            resource: Some(Resource {
                attributes: vec![KeyValue {
                    key: "service.name".to_owned(),
                    value: Some(AnyValue {
                        value: Some(Value::StringValue(service.to_owned())),
                    }),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            scope_spans: vec![ScopeSpans {
                spans,
                ..Default::default()
            }],
            ..Default::default()
        }],
    }
}

/// Like `request`, with the resource attribute `service.version` set too, the way an
/// OpenTelemetry SDK sends it when `OTEL_RESOURCE_ATTRIBUTES=service.version=...` is set.
pub fn versioned_request(
    service: &str,
    version: &str,
    spans: Vec<Span>,
) -> ExportTraceServiceRequest {
    let mut built = request(service, spans);
    if let Some(resource) = built
        .resource_spans
        .first_mut()
        .and_then(|r| r.resource.as_mut())
    {
        resource.attributes.push(KeyValue {
            key: "service.version".to_owned(),
            value: Some(AnyValue {
                value: Some(Value::StringValue(version.to_owned())),
            }),
            ..Default::default()
        });
    }
    built
}

pub fn encode(request: &ExportTraceServiceRequest) -> Vec<u8> {
    request.encode_to_vec()
}

pub fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    // Writing to a Vec cannot fail; the fallbacks keep the helper panic-free.
    let _ = encoder.write_all(bytes);
    encoder.finish().unwrap_or_default()
}

pub mod replay;
