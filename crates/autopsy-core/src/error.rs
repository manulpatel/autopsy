//! Error types for reading and building bundles.
//!
//! Two enums, because there are two kinds of failure:
//! - `ValidationError`: the data was readable but breaks a rule.
//! - `BundleError`: anything that can go wrong while encoding or decoding a
//!   file, including a validation failure.

use thiserror::Error;

/// A rule about the *meaning* of a bundle was broken.
///
/// `what` is always a string literal from our own source (like `"series"`), so
/// no user data ends up inside an error message. It derives `PartialEq` so
/// tests can write `assert_eq!(result, Err(ValidationError::SelfLoop))`.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ValidationError {
    #[error("window is empty or reversed")]
    EmptyWindow,

    #[error("window has {buckets} buckets, the maximum is {max}")]
    WindowTooLong { buckets: u32, max: u32 },

    #[error("too many {what}: {count} (maximum {max})")]
    TooMany {
        what: &'static str,
        count: usize,
        max: usize,
    },

    #[error("duplicate {what} entry")]
    Duplicate { what: &'static str },

    #[error("{what} entry lies outside the window")]
    OutsideWindow { what: &'static str },

    #[error("{what} is not a multiple of 10 seconds")]
    UnalignedBucket { what: &'static str },

    #[error("{what} entry has inconsistent statistics")]
    InconsistentStats { what: &'static str },

    #[error("an edge from a service to itself is not allowed")]
    SelfLoop,

    #[error("duplicate change id")]
    DuplicateChangeId,

    #[error("a change event must affect at least one service")]
    EmptyChangeServices,

    #[error("a change reverts a change id that is not in the bundle")]
    UnknownRevertTarget,

    #[error("a change cannot revert itself")]
    RevertsItself,

    #[error("a change can only revert a strictly earlier change")]
    RevertNotEarlier,

    #[error("a change is reverted by more than one change")]
    RevertedTwice,

    #[error("{what} is longer than {max} bytes")]
    TooLong { what: &'static str, max: usize },

    #[error("a trace id must be 32 lowercase hex characters")]
    InvalidTraceId,
}

/// Anything that can go wrong when turning a bundle into bytes or back.
///
/// This one cannot derive `PartialEq`, because `std::io::Error` and
/// `serde_json::Error` cannot be compared. Tests use `matches!` instead.
#[derive(Debug, Error)]
pub enum BundleError {
    /// Not a gzip stream, or the stream is damaged.
    #[error("could not decompress the file: {0}")]
    Decompress(#[source] std::io::Error),

    /// The decompressed data is bigger than the allowed limit (gzip bomb guard).
    #[error("file expands to more than {limit} bytes")]
    TooLarge { limit: usize },

    /// The text is not valid JSON, or does not have the expected shape.
    /// `#[from]` makes `?` convert a `serde_json::Error` into this variant.
    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),

    /// The file declares a format version this build does not understand.
    #[error("unsupported bundle version {found} (this build reads version {supported})")]
    UnsupportedVersion { found: u32, supported: u32 },

    /// The data parsed but breaks a rule. `#[from]` lets `?` convert a
    /// `ValidationError` into this variant.
    #[error("invalid bundle: {0}")]
    Invalid(#[from] ValidationError),

    /// The attached postmortem breaks the rules `parse_postmortem` enforces.
    #[error("invalid postmortem in bundle: {0}")]
    BadPostmortem(#[source] crate::claims::PostmortemError),

    /// Writing the compressed bytes failed.
    #[error("could not write the file: {0}")]
    Encode(#[source] std::io::Error),
}
