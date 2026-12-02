//! Turning a `Bundle` into bytes and back: JSON, then gzip.
//!
//! Reading is the dangerous direction, because the bytes may come from a
//! stranger. `decode` therefore runs four guarded steps, and each one returns
//! an error instead of panicking:
//!   1. decompress, but never more than a size limit (gzip-bomb guard)
//!   2. read only the `version` field and refuse versions we don't know
//!   3. parse the whole JSON into an unchecked `RawBundle`
//!   4. `Bundle::new` checks every rule and produces the checked `Bundle`

use std::io::{Read, Write};

use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use serde::Deserialize;

use crate::bundle::{Bundle, EdgeEntry, ExemplarEntry, SeriesEntry, Window, BUNDLE_FORMAT_VERSION};
use crate::change::ChangeEvent;
use crate::claims::parse_postmortem;
use crate::error::BundleError;

/// Most bytes we will ever inflate from one file: 64 MiB.
pub const MAX_DECOMPRESSED_BYTES: usize = 64 * 1024 * 1024;

/// Reads only the `version` field. serde ignores fields it does not know, so
/// this works even if a future format changed everything else.
#[derive(Deserialize)]
struct VersionProbe {
    version: u32,
}

/// "What the file says": same shape as `Bundle`, but nothing is checked yet.
/// It stays private so unchecked data can't leak out of this module.
#[derive(Deserialize)]
struct RawBundle {
    window: Window,
    series: Vec<SeriesEntry>,
    edges: Vec<EdgeEntry>,
    changes: Vec<ChangeEvent>,
    exemplars: Vec<ExemplarEntry>,
    /// Optional (spec 13): bundles written before it have none.
    #[serde(default)]
    client_calls: Vec<EdgeEntry>,
    /// Optional: bundles written before it existed have none.
    #[serde(default)]
    postmortem: Option<serde_json::Value>,
}

/// Bundle -> compact JSON -> gzip.
///
/// The JSON bytes are identical on every run: struct fields are written in
/// declaration order and every vector inside a `Bundle` is already sorted.
/// (The gzip bytes depend on the compressor version, so tests compare the
/// decoded value or the JSON, never the gzip bytes.)
pub fn encode(bundle: &Bundle) -> Result<Vec<u8>, BundleError> {
    let json = serde_json::to_vec(bundle)?;
    gzip(&json)
}

/// Read a `.autopsy` file with the default size limit.
pub fn decode(bytes: &[u8]) -> Result<Bundle, BundleError> {
    decode_with_limit(bytes, MAX_DECOMPRESSED_BYTES)
}

/// Read a `.autopsy` file, refusing to inflate more than `limit` bytes.
/// (Public mainly so tests can use a small limit.)
pub fn decode_with_limit(bytes: &[u8], limit: usize) -> Result<Bundle, BundleError> {
    // 1. Decompress, bounded.
    let json = gunzip_bounded(bytes, limit)?;

    // 2. Version first, so a future file gets a clear message.
    let probe: VersionProbe = serde_json::from_slice(&json)?;
    if probe.version != BUNDLE_FORMAT_VERSION {
        return Err(BundleError::UnsupportedVersion {
            found: probe.version,
            supported: BUNDLE_FORMAT_VERSION,
        });
    }

    // 3. Parse everything (unchecked), then 4. check everything.
    // `?` turns a ValidationError into BundleError::Invalid automatically.
    let raw: RawBundle = serde_json::from_slice(&json)?;
    let bundle = Bundle::new(
        raw.window,
        raw.series,
        raw.edges,
        raw.changes,
        raw.exemplars,
    )?
    .with_client_calls(raw.client_calls)?;
    // The postmortem goes through the SAME checks as a postmortem file: a bundle cannot be
    // used to smuggle in claims, sizes or tolerances the checker would refuse.
    match raw.postmortem {
        None | Some(serde_json::Value::Null) => Ok(bundle),
        Some(value) => {
            let bytes = serde_json::to_vec(&value)?;
            let postmortem = parse_postmortem(&bytes).map_err(BundleError::BadPostmortem)?;
            bundle
                .with_postmortem(postmortem)
                .map_err(BundleError::BadPostmortem)
        }
    }
}

/// Pretty-printed JSON for humans (not compressed).
pub fn to_json_pretty(bundle: &Bundle) -> Result<String, BundleError> {
    Ok(serde_json::to_string_pretty(bundle)?)
}

fn gzip(data: &[u8]) -> Result<Vec<u8>, BundleError> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).map_err(BundleError::Encode)?;
    encoder.finish().map_err(BundleError::Encode)
}

/// Inflate at most `limit` bytes.
///
/// `Read::take(n)` wraps a reader so it yields at most `n` bytes and then
/// reports "end of file". We allow `limit + 1`: if that extra byte shows up,
/// the real data was bigger than the limit.
fn gunzip_bounded(bytes: &[u8], limit: usize) -> Result<Vec<u8>, BundleError> {
    let allowed = u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1);
    let mut out = Vec::new();
    GzDecoder::new(bytes)
        .take(allowed)
        .read_to_end(&mut out)
        .map_err(BundleError::Decompress)?;
    if out.len() > limit {
        return Err(BundleError::TooLarge { limit });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ValidationError;
    use crate::test_support::{arb_bundle, sample_bundle};
    use proptest::prelude::*;

    fn gzip_bytes(data: &[u8]) -> Vec<u8> {
        gzip(data).expect("gzip into memory works")
    }

    /// The sample bundle as editable JSON.
    fn sample_json() -> serde_json::Value {
        let bytes = serde_json::to_vec(&sample_bundle()).expect("serializes");
        serde_json::from_slice(&bytes).expect("parses")
    }

    fn decode_json(value: &serde_json::Value) -> Result<Bundle, BundleError> {
        let json = serde_json::to_vec(value).expect("serializes");
        decode(&gzip_bytes(&json))
    }

    // ----- examples -----

    #[test]
    fn a_bundle_survives_encode_then_decode() {
        let b = sample_bundle();
        let bytes = b.encode().expect("encodes");
        assert_eq!(&bytes[..2], &[0x1f, 0x8b], "gzip magic number");
        assert_eq!(Bundle::decode(&bytes).expect("decodes"), b);
    }

    /// The two shipped sample files were written before `reverts` existed.
    /// They must still open, and writing them back must give the very same
    /// JSON bytes: the field is skipped when empty, so the format did not change.
    #[test]
    fn old_sample_files_still_load_and_re_encode_identically() {
        let samples: [&[u8]; 2] = [
            include_bytes!("../../../web/public/samples/shop-outage.autopsy"),
            include_bytes!("../../../web/public/samples/big-outage.autopsy"),
        ];
        for original in samples {
            let json_before = gunzip_bounded(original, MAX_DECOMPRESSED_BYTES).expect("inflates");
            let bundle = decode(original).expect("an old file still loads");
            assert!(bundle.changes().iter().all(|c| c.reverts.is_none()));
            let json_after = serde_json::to_vec(&bundle).expect("serializes");
            assert_eq!(json_after, json_before);
        }
    }

    fn small_postmortem() -> crate::claims::Postmortem {
        let text = r#"{"title":"t","claims":[{"text":"payment is the root cause",
            "check":{"type":"root_cause","service":"payment"}}]}"#;
        parse_postmortem(text.as_bytes()).expect("valid")
    }

    #[test]
    fn a_bundle_without_a_postmortem_has_no_postmortem_key() {
        let json = sample_json();
        assert!(json.get("postmortem").is_none());
        assert!(sample_bundle().postmortem().is_none());
    }

    #[test]
    fn a_postmortem_survives_encode_then_decode() {
        let b = sample_bundle()
            .with_postmortem(small_postmortem())
            .expect("valid");
        let back = decode(&b.encode().expect("encodes")).expect("decodes");
        assert_eq!(back.postmortem(), Some(&small_postmortem()));
        assert_eq!(back, b);
    }

    #[test]
    fn a_hostile_postmortem_inside_a_file_is_refused() {
        let mut json = sample_json();
        json["postmortem"] = serde_json::json!({
            "title": "t",
            "claims": [{"text": "x", "check": {"type": "error_rate", "service": "a",
                "phase": "after", "per_mille": 10, "tolerance_per_mille": 900}}]
        });
        let r = decode_json(&json);
        assert!(matches!(r, Err(BundleError::BadPostmortem(_))));

        json["postmortem"] = serde_json::json!({"title": 5});
        let r = decode_json(&json);
        assert!(matches!(r, Err(BundleError::BadPostmortem(_))));
    }

    #[test]
    fn json_bytes_are_identical_on_every_run() {
        let b = sample_bundle();
        let first = serde_json::to_vec(&b).expect("serializes");
        let second = serde_json::to_vec(&b).expect("serializes");
        assert_eq!(first, second);
    }

    #[test]
    fn pretty_json_is_readable() {
        let text = to_json_pretty(&sample_bundle()).expect("serializes");
        assert!(text.contains("\"version\": 1"));
        assert!(text.contains("\"payment\""));
        assert!(text.contains("\"feature_flag\""));
    }

    #[test]
    fn bytes_that_are_not_gzip_are_a_decompress_error() {
        let r = decode(b"hello, I am definitely not gzip");
        assert!(matches!(r, Err(BundleError::Decompress(_))));
        assert!(decode(&[]).is_err());
    }

    #[test]
    fn gzip_of_something_that_is_not_json_is_a_json_error() {
        let r = decode(&gzip_bytes(b"this is text, not JSON"));
        assert!(matches!(r, Err(BundleError::Json(_))));
    }

    #[test]
    fn a_file_without_a_version_is_a_json_error() {
        let r = decode(&gzip_bytes(br#"{"window":1}"#));
        assert!(matches!(r, Err(BundleError::Json(_))));
    }

    #[test]
    fn the_size_limit_is_exact() {
        let b = sample_bundle();
        let json_len = serde_json::to_vec(&b).expect("serializes").len();
        let bytes = encode(&b).expect("encodes");
        // Exactly at the limit: allowed.
        assert_eq!(decode_with_limit(&bytes, json_len).expect("fits"), b);
        // One byte under: refused.
        let r = decode_with_limit(&bytes, json_len - 1);
        assert!(matches!(r, Err(BundleError::TooLarge { limit }) if limit == json_len - 1));
    }

    #[test]
    fn a_gzip_bomb_is_refused_without_inflating_it() {
        // 8 MiB of zeros compresses to a few KiB. With a 1 KiB limit we must
        // stop after about 1 KiB instead of inflating all of it.
        let bomb = gzip_bytes(&vec![0_u8; 8 * 1024 * 1024]);
        assert!(bomb.len() < 100 * 1024, "zeros compress extremely well");
        let r = decode_with_limit(&bomb, 1024);
        assert!(matches!(r, Err(BundleError::TooLarge { limit: 1024 })));
    }

    #[test]
    fn a_future_version_gets_a_clear_error_even_if_the_rest_is_unreadable() {
        let json = br#"{"version":2,"window":"a different shape entirely"}"#;
        let r = decode(&gzip_bytes(json));
        assert!(matches!(
            r,
            Err(BundleError::UnsupportedVersion {
                found: 2,
                supported: 1
            })
        ));
        let message = r.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(message.contains("version 2") && message.contains("version 1"));
    }

    // ----- hostile files: JSON that parses but breaks a rule (B6 and friends) -----

    #[test]
    fn a_file_claiming_more_errors_than_requests_is_rejected() {
        let mut v = sample_json();
        let count = v["series"][0]["stats"]["count"]
            .as_u64()
            .expect("count is a number");
        v["series"][0]["stats"]["errors"] = serde_json::json!(count + 1);
        let r = decode_json(&v);
        assert!(matches!(
            r,
            Err(BundleError::Invalid(ValidationError::InconsistentStats {
                what: "series"
            }))
        ));
    }

    #[test]
    fn a_histogram_whose_total_is_wrong_is_rejected() {
        let mut v = sample_json();
        v["series"][0]["stats"]["hist"]["total"] = serde_json::json!(999);
        let r = decode_json(&v);
        assert!(matches!(
            r,
            Err(BundleError::Invalid(
                ValidationError::InconsistentStats { .. }
            ))
        ));
    }

    #[test]
    fn a_bucket_that_is_not_a_multiple_of_ten_is_rejected() {
        let mut v = sample_json();
        v["series"][0]["bucket"] = serde_json::json!(1_700_000_015 + 3);
        let r = decode_json(&v);
        assert!(matches!(
            r,
            Err(BundleError::Invalid(ValidationError::UnalignedBucket {
                what: "series"
            }))
        ));
    }

    #[test]
    fn an_absurdly_long_window_is_rejected() {
        let mut v = sample_json();
        v["window"]["end"] = serde_json::json!(4_000_000_000_i64);
        let r = decode_json(&v);
        assert!(matches!(
            r,
            Err(BundleError::Invalid(ValidationError::WindowTooLong { .. }))
        ));
    }

    #[test]
    fn an_invalid_trace_id_is_rejected() {
        let mut v = sample_json();
        v["exemplars"] = serde_json::json!([{
            "service": "payment",
            "bucket": 1_700_000_010_i64,
            "error_traces": ["NOT-A-TRACE-ID"]
        }]);
        assert!(matches!(decode_json(&v), Err(BundleError::Json(_))));
    }

    // ----- properties -----

    proptest! {
        // B1: decode(encode(b)) == b for every valid bundle.
        #[test]
        fn encode_then_decode_returns_the_same_bundle(bundle in arb_bundle()) {
            let bytes = encode(&bundle).expect("encodes");
            let back = decode(&bytes).expect("decodes");
            prop_assert_eq!(back, bundle);
        }

        // B3: arbitrary bytes never panic, whether or not they are gzip.
        #[test]
        fn random_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..2000)) {
            let _ = decode(&bytes);                   // as-is: almost always not gzip
            let _ = decode(&gzip_bytes(&bytes));      // valid gzip around garbage: reaches the JSON step
        }

        // B4: a valid file with one flipped byte, or cut short, never panics.
        #[test]
        fn damaged_files_never_panic(
            bundle in arb_bundle(),
            position in any::<usize>(),
            flip in 1_u8..=255,
            cut in any::<usize>(),
        ) {
            let mut bytes = encode(&bundle).expect("encodes");
            let index = position % bytes.len();
            bytes[index] ^= flip;
            let _ = decode(&bytes);
            let keep = cut % (bytes.len() + 1);
            let _ = decode(&bytes[..keep]);
        }

        // B5: any version other than 1 is reported as such, whatever else the file holds.
        #[test]
        fn other_versions_are_always_reported(version in any::<u32>().prop_filter("not 1", |v| *v != 1)) {
            let json = format!(r#"{{"version":{version},"anything":[1,2,3]}}"#);
            let r = decode(&gzip_bytes(json.as_bytes()));
            // Computed first: prop_assert! turns its argument into a format
            // string, and the braces in the pattern would break it.
            let reported = matches!(
                r,
                Err(BundleError::UnsupportedVersion { found, supported: 1 }) if found == version
            );
            prop_assert!(reported);
        }
    }
}
