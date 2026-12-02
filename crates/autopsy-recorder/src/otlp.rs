//! From OTLP protobuf bytes to our compact `Observation`s.
//!
//! Pure functions of bytes: no sockets, no clock, no tokio. That makes them
//! easy to test with hand-built messages (see the tests at the bottom).
//!
//! Reminder of the shape (spec 05, "Learn first" 3):
//! `ExportTraceServiceRequest` -> `ResourceSpans` (carries `service.name` and
//! `service.version`)
//! -> `ScopeSpans` -> `Span`.
use autopsy_core::ServiceId;
use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
use opentelemetry_proto::tonic::common::v1::any_value::Value;
use opentelemetry_proto::tonic::trace::v1::Span;
use prost::Message;

use crate::aggregate::{Kind, Observation, MAX_VERSION_BYTES};

/// Name used when a sender gives no `service.name`.
pub const UNKNOWN_SERVICE: &str = "unknown_service";
/// Longest accepted service name. Equal to the bundle limit, so an accepted
/// name can always be exported.
pub const MAX_SERVICE_NAME_BYTES: usize = 128;

/// OTLP `SpanKind` numbers we care about.
const KIND_SERVER: i32 = 2;
const KIND_CONSUMER: i32 = 5;
const KIND_CLIENT: i32 = 3;
/// OTLP `Status.code` for ERROR.
const STATUS_ERROR: i32 = 2;
const NANOS_PER_SEC: u64 = 1_000_000_000;
const NANOS_PER_MICRO: u64 = 1_000;

/// What the conversion threw away or noticed, per batch.
///
/// Conservation (property A2): `spans_seen == observations + spans_bad_ids +
/// spans_name_too_long`. `spans_bad_times` and `versions_too_long` are NOT
/// drops: such a span is kept (with latency 0, or without a version).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConvertCounts {
    pub spans_seen: u64,
    pub spans_bad_ids: u64,
    pub spans_name_too_long: u64,
    pub spans_bad_times: u64,
    /// Kept spans whose `service.version` was longer than `MAX_VERSION_BYTES`.
    pub versions_too_long: u64,
}

/// What a resource says about `service.version` (spec 08, DEP-1).
#[derive(Debug, Clone, PartialEq, Eq)]
enum ResourceVersion {
    /// Absent, empty, or not a string: the spans have no version.
    Missing,
    /// A string longer than `MAX_VERSION_BYTES`: ignored, but counted.
    TooLong,
    Found(String),
}

/// Turn request bytes into the protobuf structs. `prost` does the parsing.
pub fn decode_request(bytes: &[u8]) -> Result<ExportTraceServiceRequest, prost::DecodeError> {
    ExportTraceServiceRequest::decode(bytes)
}

/// Reduce every span of a request to an `Observation`.
pub fn to_observations(request: &ExportTraceServiceRequest) -> (Vec<Observation>, ConvertCounts) {
    let mut observations = Vec::new();
    let mut counts = ConvertCounts::default();
    for resource_spans in &request.resource_spans {
        // One name for the whole ResourceSpans (all its spans share the resource).
        let attributes = resource_spans
            .resource
            .as_ref()
            .map(|r| r.attributes.as_slice());
        let name = service_name(attributes);
        // The version is a resource attribute too: every span of this resource has it.
        let version = service_version(attributes);
        let version_text = match &version {
            ResourceVersion::Found(text) => Some(text.as_str()),
            ResourceVersion::Missing | ResourceVersion::TooLong => None,
        };
        for scope_spans in &resource_spans.scope_spans {
            for span in &scope_spans.spans {
                counts.spans_seen += 1;
                if name.len() > MAX_SERVICE_NAME_BYTES {
                    counts.spans_name_too_long += 1;
                    continue;
                }
                match convert_span(span, &name, version_text, &mut counts) {
                    Some(observation) => {
                        // Counted per kept span, like the other counters, so the
                        // number says how much traffic lost its version.
                        if version == ResourceVersion::TooLong {
                            counts.versions_too_long += 1;
                        }
                        observations.push(observation);
                    }
                    None => counts.spans_bad_ids += 1,
                }
            }
        }
    }
    (observations, counts)
}

/// `service.name` from the resource attributes, or `unknown_service`.
fn service_name(attributes: Option<&[opentelemetry_proto::tonic::common::v1::KeyValue]>) -> String {
    let found = attributes.and_then(|list| {
        list.iter().find_map(|kv| {
            if kv.key != "service.name" {
                return None;
            }
            match kv.value.as_ref().and_then(|v| v.value.as_ref()) {
                Some(Value::StringValue(s)) if !s.is_empty() => Some(s.clone()),
                _ => None,
            }
        })
    });
    found.unwrap_or_else(|| UNKNOWN_SERVICE.to_owned())
}

/// `service.version` from the resource attributes (spec 08, DEP-1).
///
/// Only a non-empty string of at most `MAX_VERSION_BYTES` counts. The limit keeps
/// a deploy's description ("<service>: <old> -> <new>") under the bundle's 200 bytes,
/// so a derived deploy can never make an export fail.
fn service_version(
    attributes: Option<&[opentelemetry_proto::tonic::common::v1::KeyValue]>,
) -> ResourceVersion {
    let Some(list) = attributes else {
        return ResourceVersion::Missing;
    };
    for kv in list {
        if kv.key != "service.version" {
            continue;
        }
        return match kv.value.as_ref().and_then(|v| v.value.as_ref()) {
            Some(Value::StringValue(s)) if s.is_empty() => ResourceVersion::Missing,
            Some(Value::StringValue(s)) if s.len() > MAX_VERSION_BYTES => ResourceVersion::TooLong,
            Some(Value::StringValue(s)) => ResourceVersion::Found(s.clone()),
            _ => ResourceVersion::Missing,
        };
    }
    ResourceVersion::Missing
}

/// `None` means "bad ids, drop it".
fn convert_span(
    span: &Span,
    service: &str,
    version: Option<&str>,
    counts: &mut ConvertCounts,
) -> Option<Observation> {
    let trace_id = <[u8; 16]>::try_from(span.trace_id.as_slice()).ok()?;
    let span_id = <[u8; 8]>::try_from(span.span_id.as_slice()).ok()?;
    // All-zero ids are "invalid" in the OTLP spec: they would glue unrelated
    // spans together in the parent lookup.
    if trace_id == [0; 16] || span_id == [0; 8] {
        return None;
    }
    // A parent id of the wrong length is treated as "no parent": the span
    // itself is fine, only the edge is lost (documented limit 5).
    let parent_span_id = match <[u8; 8]>::try_from(span.parent_span_id.as_slice()) {
        Ok(id) if id != [0; 8] => Some(id),
        _ => None,
    };
    // A consumer with no parent is linked to its producer (see `Observation::link`). Take
    // the first link whose ids are valid; ignore the others (a batch consumer may have many).
    let link = span.links.iter().find_map(|l| {
        let trace = <[u8; 16]>::try_from(l.trace_id.as_slice()).ok()?;
        let id = <[u8; 8]>::try_from(l.span_id.as_slice()).ok()?;
        (trace != [0; 16] && id != [0; 8]).then_some((trace, id))
    });
    let kind = match span.kind {
        KIND_SERVER => Kind::Server,
        KIND_CONSUMER => Kind::Consumer,
        _ => Kind::Other,
    };
    // An unset start time (0) or an end before the start gives latency 0.
    let start = span.start_time_unix_nano;
    let end = span.end_time_unix_nano;
    let latency_us = if start == 0 || end < start {
        counts.spans_bad_times += 1;
        0
    } else {
        (end - start) / NANOS_PER_MICRO
    };
    let is_error = span.status.as_ref().is_some_and(|s| s.code == STATUS_ERROR);
    let peer = if span.kind == KIND_CLIENT {
        client_peer(&span.attributes)
    } else {
        None
    };
    Some(Observation {
        service: ServiceId::new(service),
        kind,
        trace_id,
        span_id,
        parent_span_id,
        link,
        // Bucketing is by END time (R3.6): a slow failing request belongs to
        // the moment it failed, not to when it started.
        end_secs: i64::try_from(end / NANOS_PER_SEC).unwrap_or(i64::MAX),
        latency_us,
        is_error,
        version: version.map(str::to_owned),
        peer,
    })
}

/// Which service a CLIENT span calls, from `server.address` (spec 13).
///
/// The demo's services name each other by host (`http://quote:8090` gives
/// `server.address=quote`), so the address IS the callee's service name. Addresses
/// that are not a recorded service (an IP, a database host) are dropped at export,
/// not here, because the callee may simply not have sent a span yet. A port suffix
/// is cut; anything longer than a service name may be is ignored.
fn client_peer(attributes: &[opentelemetry_proto::tonic::common::v1::KeyValue]) -> Option<String> {
    let value = attributes
        .iter()
        .find(|kv| kv.key == "server.address")
        .and_then(|kv| kv.value.as_ref())
        .and_then(|v| v.value.as_ref())?;
    let Value::StringValue(text) = value else {
        return None;
    };
    let host = text.split(':').next().unwrap_or("");
    (!host.is_empty() && host.len() <= autopsy_core::bundle::MAX_NAME_BYTES)
        .then(|| host.to_owned())
}

#[cfg(test)]
mod tests {
    use opentelemetry_proto::tonic::common::v1::{AnyValue, KeyValue};
    use opentelemetry_proto::tonic::resource::v1::Resource;
    use opentelemetry_proto::tonic::trace::v1::{ResourceSpans, ScopeSpans, Status};

    use super::*;

    fn attr(key: &str, value: Value) -> KeyValue {
        KeyValue {
            key: key.to_owned(),
            value: Some(AnyValue { value: Some(value) }),
            ..Default::default()
        }
    }

    fn good_span() -> Span {
        Span {
            trace_id: vec![1; 16],
            span_id: vec![2; 8],
            parent_span_id: vec![3; 8],
            kind: KIND_SERVER,
            start_time_unix_nano: 1_700_000_000 * NANOS_PER_SEC,
            end_time_unix_nano: 1_700_000_000 * NANOS_PER_SEC + 41_000_000,
            status: Some(Status {
                code: STATUS_ERROR,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn request(attrs: Vec<KeyValue>, spans: Vec<Span>) -> ExportTraceServiceRequest {
        ExportTraceServiceRequest {
            resource_spans: vec![ResourceSpans {
                resource: Some(Resource {
                    attributes: attrs,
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

    fn named(name: &str) -> Vec<KeyValue> {
        vec![attr("service.name", Value::StringValue(name.to_owned()))]
    }

    #[test]
    fn a_good_span_becomes_one_observation() {
        let (obs, counts) = to_observations(&request(named("payment"), vec![good_span()]));
        assert_eq!(obs.len(), 1);
        let o = &obs[0];
        assert_eq!(o.service.as_str(), "payment");
        assert_eq!(o.kind, Kind::Server);
        assert_eq!(o.latency_us, 41_000);
        assert!(o.is_error);
        assert_eq!(o.end_secs, 1_700_000_000);
        assert_eq!(o.parent_span_id, Some([3; 8]));
        assert_eq!(counts.spans_seen, 1);
    }

    #[test]
    fn missing_or_empty_service_name_becomes_unknown_service() {
        let (a, _) = to_observations(&request(vec![], vec![good_span()]));
        let (b, _) = to_observations(&request(named(""), vec![good_span()]));
        let (c, _) = to_observations(&request(
            vec![attr("service.name", Value::IntValue(7))],
            vec![good_span()],
        ));
        for obs in [a, b, c] {
            assert_eq!(obs[0].service.as_str(), UNKNOWN_SERVICE);
        }
    }

    #[test]
    fn long_service_names_drop_the_span_and_count_it() {
        let long = "x".repeat(MAX_SERVICE_NAME_BYTES + 1);
        let (obs, counts) = to_observations(&request(named(&long), vec![good_span()]));
        assert!(obs.is_empty());
        assert_eq!(counts.spans_name_too_long, 1);
        assert_eq!(counts.spans_seen, 1);
    }

    #[test]
    fn bad_ids_drop_the_span_and_count_it() {
        let mut short_trace = good_span();
        short_trace.trace_id = vec![1; 15];
        let mut short_span = good_span();
        short_span.span_id = vec![];
        let mut zero_trace = good_span();
        zero_trace.trace_id = vec![0; 16];
        let (obs, counts) = to_observations(&request(
            named("a"),
            vec![short_trace, short_span, zero_trace],
        ));
        assert!(obs.is_empty());
        assert_eq!(counts.spans_bad_ids, 3);
    }

    #[test]
    fn end_before_start_keeps_the_span_with_latency_zero() {
        let mut span = good_span();
        span.end_time_unix_nano = span.start_time_unix_nano - 1;
        let (obs, counts) = to_observations(&request(named("a"), vec![span]));
        assert_eq!(obs[0].latency_us, 0);
        assert_eq!(counts.spans_bad_times, 1);
    }

    #[test]
    fn kinds_and_status_map_as_specified() {
        let mut client = good_span();
        client.kind = 3;
        client.span_id = vec![9; 8];
        let mut consumer = good_span();
        consumer.kind = KIND_CONSUMER;
        consumer.span_id = vec![8; 8];
        consumer.status = None;
        let (obs, _) = to_observations(&request(named("a"), vec![client, consumer]));
        assert_eq!(obs[0].kind, Kind::Other);
        assert_eq!(obs[1].kind, Kind::Consumer);
        assert!(!obs[1].is_error);
    }

    #[test]
    fn a_root_span_has_no_parent_and_a_bad_parent_length_is_ignored() {
        let mut root = good_span();
        root.parent_span_id = vec![];
        let mut weird = good_span();
        weird.span_id = vec![7; 8];
        weird.parent_span_id = vec![1; 3];
        let (obs, counts) = to_observations(&request(named("a"), vec![root, weird]));
        assert_eq!(obs[0].parent_span_id, None);
        assert_eq!(obs[1].parent_span_id, None);
        assert_eq!(counts.spans_bad_ids, 0);
    }

    #[test]
    fn a_client_span_names_its_callee_from_server_address() {
        let addr = |v: &str| vec![attr("server.address", Value::StringValue(v.to_owned()))];
        assert_eq!(client_peer(&addr("quote")), Some("quote".to_owned()));
        assert_eq!(
            client_peer(&addr("shipping:50050")),
            Some("shipping".to_owned())
        );
        assert_eq!(client_peer(&addr("")), None);
        assert_eq!(client_peer(&addr(&"x".repeat(200))), None);
        assert_eq!(client_peer(&[]), None);
        let not_text = vec![attr("server.address", Value::IntValue(7))];
        assert_eq!(client_peer(&not_text), None);
    }

    #[test]
    fn a_consumer_span_keeps_its_first_valid_link() {
        use opentelemetry_proto::tonic::trace::v1::span::Link;
        let link = |trace: Vec<u8>, id: Vec<u8>| Link {
            trace_id: trace,
            span_id: id,
            ..Default::default()
        };
        let mut span = good_span();
        span.kind = KIND_CONSUMER;
        span.parent_span_id = vec![];
        span.links = vec![
            link(vec![0; 16], vec![1; 8]), // all-zero trace id: invalid
            link(vec![9; 3], vec![1; 8]),  // wrong length
            link(vec![7; 16], vec![8; 8]), // the first valid one
            link(vec![6; 16], vec![5; 8]),
        ];
        let (obs, _) = to_observations(&request(named("accounting"), vec![span]));
        assert_eq!(obs[0].link, Some(([7; 16], [8; 8])));
        // No links: none.
        let mut plain = good_span();
        plain.span_id = vec![4; 8];
        let (obs, _) = to_observations(&request(named("a"), vec![plain]));
        assert_eq!(obs[0].link, None);
    }

    fn versioned(name: &str, version: Value) -> Vec<KeyValue> {
        let mut attrs = named(name);
        attrs.push(attr("service.version", version));
        attrs
    }

    #[test]
    fn service_version_is_read_from_the_resource_for_every_span() {
        let mut second = good_span();
        second.span_id = vec![5; 8];
        let (obs, counts) = to_observations(&request(
            versioned("payment", Value::StringValue("1.1.0".to_owned())),
            vec![good_span(), second],
        ));
        assert_eq!(obs.len(), 2);
        assert!(obs.iter().all(|o| o.version.as_deref() == Some("1.1.0")));
        assert_eq!(counts.versions_too_long, 0);
    }

    #[test]
    fn a_missing_empty_or_non_string_version_is_no_version_and_not_counted() {
        for attrs in [
            named("payment"),
            versioned("payment", Value::StringValue(String::new())),
            versioned("payment", Value::IntValue(3)),
        ] {
            let (obs, counts) = to_observations(&request(attrs, vec![good_span()]));
            assert_eq!(obs[0].version, None);
            assert_eq!(counts.versions_too_long, 0);
        }
    }

    #[test]
    fn a_version_over_32_bytes_is_ignored_and_counted_per_kept_span() {
        let at_limit = "v".repeat(MAX_VERSION_BYTES);
        let (obs, counts) = to_observations(&request(
            versioned("payment", Value::StringValue(at_limit.clone())),
            vec![good_span()],
        ));
        assert_eq!(obs[0].version.as_deref(), Some(at_limit.as_str()));
        assert_eq!(counts.versions_too_long, 0);

        let mut bad_ids = good_span();
        bad_ids.trace_id = vec![1; 3];
        let mut second = good_span();
        second.span_id = vec![5; 8];
        let (obs, counts) = to_observations(&request(
            versioned(
                "payment",
                Value::StringValue("v".repeat(MAX_VERSION_BYTES + 1)),
            ),
            vec![good_span(), second, bad_ids],
        ));
        // The spans themselves are kept; only the version is dropped.
        assert_eq!(obs.len(), 2);
        assert!(obs.iter().all(|o| o.version.is_none()));
        // The span with bad ids is dropped for that reason and not counted twice.
        assert_eq!(counts.versions_too_long, 2);
        assert_eq!(counts.spans_bad_ids, 1);
    }

    #[test]
    fn garbage_bytes_do_not_decode() {
        assert!(decode_request(&[0xFF, 0xFF, 0xFF, 0xFF, 0xFF]).is_err());
    }

    #[test]
    fn encoded_requests_round_trip() {
        let original = request(named("a"), vec![good_span()]);
        let bytes = original.encode_to_vec();
        assert_eq!(decode_request(&bytes), Ok(original));
    }
}
