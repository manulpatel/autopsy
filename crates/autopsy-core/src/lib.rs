//! autopsy-core: the pure heart of Autopsy.
//!
//! Rule: this crate must never depend on tokio, the filesystem, or the
//! network. Everything here takes plain data in and returns plain data out,
//! so the exact same code runs natively in the recorder and as WebAssembly
//! in the browser viewer.
//!
//! Optional Cargo feature `synth`: a deterministic fake-incident generator
//! used by tests and the `synth` example. Off by default so the browser build
//! stays lean.

pub mod analysis;
pub mod bundle;
pub mod change;
pub mod claims;
pub mod codec;
pub mod error;
pub mod histogram;
pub mod ids;
pub mod markdown;
pub mod red;
pub mod steps;
#[cfg(feature = "synth")]
pub mod synth;
pub mod time;
pub mod wording;

#[cfg(test)]
mod test_support;

pub use analysis::{analyze, Report};
pub use bundle::{Bundle, EdgeEntry, ExemplarEntry, SeriesEntry, Window, BUNDLE_FORMAT_VERSION};
pub use change::{ChangeEvent, ChangeId, ChangeKind, ChangeSource, TraceId};
pub use claims::{check_postmortem, parse_postmortem, Postmortem};
pub use codec::{decode, decode_with_limit, encode, to_json_pretty, MAX_DECOMPRESSED_BYTES};
pub use error::{BundleError, ValidationError};
pub use histogram::{bucket_bounds, bucket_index, LogHistogram, Permille, NUM_BUCKETS};
pub use ids::{EdgeKey, ServiceId};
pub use markdown::{to_markdown, MAX_MARKDOWN_BYTES};
pub use red::RedStats;
pub use time::{BucketTs, BUCKET_SECS};
pub use wording::{Wording, WordingStatus};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_format_version_is_set() {
        assert_eq!(BUNDLE_FORMAT_VERSION, 1);
    }
}
