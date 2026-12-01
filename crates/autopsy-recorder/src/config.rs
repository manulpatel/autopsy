//! Limits and settings of the recorder, in one readable place.
//!
//! Every structure that grows with traffic has a cap here (rule 4 of
//! `tech.md`). The defaults are the table in spec 05, requirement R5.
use std::net::SocketAddr;
use std::path::PathBuf;

use autopsy_core::bundle::{MAX_CHANGES, MAX_EDGE_ENTRIES, MAX_SERIES_ENTRIES, MAX_WINDOW_BUCKETS};
use thiserror::Error;

/// Default OTLP/HTTP address. Loopback only: there is no authentication.
pub const DEFAULT_LISTEN: &str = "127.0.0.1:4318";

/// Every cap of the recorder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// Batches waiting between the HTTP handlers and the aggregator.
    pub queue_capacity: usize,
    /// Largest accepted request body, as sent (maybe gzip).
    pub max_body_bytes: usize,
    /// Largest body after gunzip. Stops gzip bombs.
    pub max_decompressed_bytes: usize,
    /// Largest `POST /changes` body.
    pub max_change_body_bytes: usize,
    /// Distinct service names ever accepted.
    pub max_services: usize,
    /// Distinct caller -> callee pairs ever accepted.
    pub max_edges: usize,
    /// 10-second buckets kept (360 = one hour).
    pub retained_buckets: usize,
    /// Entries of the span -> service lookup (oldest removed first).
    pub max_span_index: usize,
    /// Children waiting for a parent that has not arrived (oldest removed first).
    pub max_orphans: usize,
    /// Change events kept. Equal to the bundle limit.
    pub max_changes: usize,
    /// Distinct `service.version` values remembered per service (spec 08, DEP-2).
    /// With 64 services that is at most 1024 entries of at most 32 bytes each.
    /// Further versions are ignored and counted in `versions_cap`; 0 turns deploy
    /// detection off.
    pub max_versions_per_service: usize,
    /// A span ending more than this many seconds after its arrival is dropped.
    pub future_slack_secs: i64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            queue_capacity: 32,
            max_body_bytes: 4 * 1024 * 1024,
            max_decompressed_bytes: 8 * 1024 * 1024,
            max_change_body_bytes: 64 * 1024,
            max_services: 64,
            max_edges: 256,
            retained_buckets: 360,
            max_span_index: 200_000,
            max_orphans: 50_000,
            max_changes: MAX_CHANGES,
            max_versions_per_service: 16,
            future_slack_secs: 60,
        }
    }
}

/// A setting that cannot work. The message says which and why.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("{what} must be at least 1")]
    Zero { what: &'static str },
    #[error("retained buckets ({got}) exceed the bundle window limit ({max})")]
    RetentionTooLong { got: usize, max: usize },
    #[error(
        "retained buckets x services = {product} would not fit in a bundle (limit {max}); \
         lower --retain-buckets or the service cap"
    )]
    SeriesTooMany { product: usize, max: usize },
    #[error(
        "retained buckets x edges = {product} would not fit in a bundle (limit {max}); \
         lower --retain-buckets or the edge cap"
    )]
    EdgesTooMany { product: usize, max: usize },
    #[error("change cap ({got}) exceeds the bundle limit ({max})")]
    ChangesTooMany { got: usize, max: usize },
}

impl Limits {
    /// Check the settings against each other and against the bundle limits.
    ///
    /// Why at startup: otherwise a full hour of recording could end in a
    /// failed export. `saturating_mul` keeps a silly input from overflowing.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let must_be_positive = [
            ("queue capacity", self.queue_capacity),
            ("body limit", self.max_body_bytes),
            ("decompressed limit", self.max_decompressed_bytes),
            ("service cap", self.max_services),
            ("edge cap", self.max_edges),
            ("retained buckets", self.retained_buckets),
            ("span index cap", self.max_span_index),
            ("orphan cap", self.max_orphans),
        ];
        for (what, value) in must_be_positive {
            if value == 0 {
                return Err(ConfigError::Zero { what });
            }
        }
        let window_max = MAX_WINDOW_BUCKETS as usize;
        if self.retained_buckets > window_max {
            return Err(ConfigError::RetentionTooLong {
                got: self.retained_buckets,
                max: window_max,
            });
        }
        let series = self.retained_buckets.saturating_mul(self.max_services);
        if series > MAX_SERIES_ENTRIES {
            return Err(ConfigError::SeriesTooMany {
                product: series,
                max: MAX_SERIES_ENTRIES,
            });
        }
        let edges = self.retained_buckets.saturating_mul(self.max_edges);
        if edges > MAX_EDGE_ENTRIES {
            return Err(ConfigError::EdgesTooMany {
                product: edges,
                max: MAX_EDGE_ENTRIES,
            });
        }
        if self.max_changes > MAX_CHANGES {
            return Err(ConfigError::ChangesTooMany {
                got: self.max_changes,
                max: MAX_CHANGES,
            });
        }
        Ok(())
    }
}

/// Everything `record` needs to start.
#[derive(Debug, Clone)]
pub struct Config {
    pub listen: SocketAddr,
    pub out: PathBuf,
    pub limits: Limits,
    /// A flag file (flagd's format) to watch for changes (spec 08, FLAG).
    pub flags: Option<PathBuf>,
    /// Optional map of flag key to service names, for flags that do not name them.
    pub flag_services: Option<PathBuf>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        assert_eq!(Limits::default().validate(), Ok(()));
    }

    #[test]
    fn zero_is_refused() {
        let limits = Limits {
            queue_capacity: 0,
            ..Limits::default()
        };
        assert_eq!(
            limits.validate(),
            Err(ConfigError::Zero {
                what: "queue capacity"
            })
        );
    }

    #[test]
    fn retention_beyond_the_bundle_window_is_refused() {
        let limits = Limits {
            retained_buckets: 3_000,
            max_services: 1,
            max_edges: 1,
            ..Limits::default()
        };
        assert!(matches!(
            limits.validate(),
            Err(ConfigError::RetentionTooLong { .. })
        ));
    }

    #[test]
    fn too_many_series_entries_are_refused() {
        let limits = Limits {
            retained_buckets: 2_000,
            max_services: 64,
            max_edges: 1,
            ..Limits::default()
        };
        assert!(matches!(
            limits.validate(),
            Err(ConfigError::SeriesTooMany { .. })
        ));
    }

    #[test]
    fn too_many_edge_entries_are_refused() {
        let limits = Limits {
            retained_buckets: 500,
            max_services: 1,
            max_edges: 256,
            ..Limits::default()
        };
        assert!(matches!(
            limits.validate(),
            Err(ConfigError::EdgesTooMany { .. })
        ));
    }
}
