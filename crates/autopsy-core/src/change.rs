//! Change events (the suspects) and trace ids (the evidence).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::bundle::{
    check_count, check_name, MAX_CHANGE_ID_BYTES, MAX_DESCRIPTION_BYTES, MAX_SERVICES_PER_CHANGE,
};

use crate::error::ValidationError;
use crate::ids::ServiceId;

/// A unique name for one change event, e.g. `"chg-3"`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ChangeId(String);

impl ChangeId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What sort of change it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")] // JSON shows "feature_flag", not "FeatureFlag"
pub enum ChangeKind {
    FeatureFlag,
    Deploy,
    Config,
    Other,
}

/// Where a change event came from. Absent means "unknown" (every bundle written
/// before this field existed). It is evidence about the evidence: a change that
/// a watcher saw on its own is more trustworthy than one somebody typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeSource {
    /// Posted by a person or a script (`POST /changes`).
    Manual,
    /// Noticed by the recorder's flag watcher in a flag file.
    FlagWatcher,
    /// Derived from a new `service.version` seen on the traces.
    TraceVersion,
}

/// Something that was altered at a moment in time.
///
/// Fields are public because this is plain data; `Bundle::new` checks the
/// rules that matter (unique ids, 1 to 16 distinct services, text lengths).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeEvent {
    pub id: ChangeId,
    /// Whole Unix seconds. Changes do not need 10-second buckets.
    pub at_unix_secs: i64,
    /// Services this change touches. A deploy can touch several.
    pub services: Vec<ServiceId>,
    pub kind: ChangeKind,
    /// Human text, e.g. "paymentFailure: off -> on".
    pub description: String,
    /// The change this one undoes (flag turned back off, deploy rolled back).
    ///
    /// `Bundle::new` requires the target to exist and to be strictly earlier
    /// in time, and each change can be undone by at most one other change.
    /// `default` lets bundles written before this field existed load as
    /// `None`; `skip_serializing_if` keeps bundles without reverts
    /// byte-identical to the old format, so the format version stays 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverts: Option<ChangeId>,
    /// Where this change came from. Left out of the JSON when unknown, so bundles
    /// and golden files written before the field existed stay byte-identical and
    /// the format version stays 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<ChangeSource>,
}

impl ChangeEvent {
    /// Check the rules that concern this one change alone: text lengths,
    /// 1 to 16 distinct services, each name short enough.
    ///
    /// Rules that need the other changes (unique ids, `reverts` targets) stay
    /// with whoever holds the list: `Bundle::new` and the recorder.
    /// `Bundle::new` calls this for every change, so the recorder can refuse a
    /// bad change when it arrives instead of failing at export time.
    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.id.as_str().len() > MAX_CHANGE_ID_BYTES {
            return Err(ValidationError::TooLong {
                what: "change id",
                max: MAX_CHANGE_ID_BYTES,
            });
        }
        if self.description.len() > MAX_DESCRIPTION_BYTES {
            return Err(ValidationError::TooLong {
                what: "change description",
                max: MAX_DESCRIPTION_BYTES,
            });
        }
        if self.services.is_empty() {
            return Err(ValidationError::EmptyChangeServices);
        }
        check_count(
            "services per change",
            self.services.len(),
            MAX_SERVICES_PER_CHANGE,
        )?;
        for service in &self.services {
            check_name(service)?;
        }
        // A set drops equal names, so a shorter set means a repeat. This does
        // not need the list sorted, unlike the old neighbour comparison.
        let distinct: BTreeSet<&ServiceId> = self.services.iter().collect();
        if distinct.len() != self.services.len() {
            return Err(ValidationError::Duplicate {
                what: "change service",
            });
        }
        Ok(())
    }
}
/// A trace id: exactly 32 lowercase hexadecimal characters.
///
/// OTLP carries trace ids as 16 raw bytes; as text that is 32 hex digits. We
/// validate when the value is built (and when it is read from JSON, through
/// `try_from`), so an invalid `TraceId` cannot exist in memory.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct TraceId(String);

impl TraceId {
    /// Accepts exactly 32 characters from `0-9a-f`.
    pub fn parse(s: &str) -> Result<Self, ValidationError> {
        let is_valid = s.len() == 32 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if is_valid {
            Ok(Self(s.to_owned()))
        } else {
            Err(ValidationError::InvalidTraceId)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

// serde's `try_from = "String"` needs this: "turn a String into a TraceId, or fail".
impl TryFrom<String> for TraceId {
    type Error = ValidationError;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        Self::parse(&s)
    }
}

// serde's `into = "String"` needs this: "turn a TraceId into a String".
impl From<TraceId> for String {
    fn from(id: TraceId) -> String {
        id.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn sample_change() -> ChangeEvent {
        ChangeEvent {
            id: ChangeId::new("chg-1"),
            at_unix_secs: 1,
            services: vec![ServiceId::new("a"), ServiceId::new("b")],
            kind: ChangeKind::Deploy,
            description: "x".to_owned(),
            reverts: None,
            source: None,
        }
    }

    #[test]
    fn validate_accepts_a_good_change_and_names_each_broken_rule() {
        assert_eq!(sample_change().validate(), Ok(()));
        let mut empty = sample_change();
        empty.services.clear();
        assert_eq!(empty.validate(), Err(ValidationError::EmptyChangeServices));
        let mut repeated = sample_change();
        repeated.services = vec![
            ServiceId::new("b"),
            ServiceId::new("a"),
            ServiceId::new("b"),
        ];
        assert_eq!(
            repeated.validate(),
            Err(ValidationError::Duplicate {
                what: "change service"
            })
        );
        let mut long = sample_change();
        long.description = "x".repeat(MAX_DESCRIPTION_BYTES + 1);
        assert!(matches!(
            long.validate(),
            Err(ValidationError::TooLong { .. })
        ));
        let mut many = sample_change();
        many.services = (0..=MAX_SERVICES_PER_CHANGE)
            .map(|i| ServiceId::new(format!("s{i}")))
            .collect();
        assert!(matches!(
            many.validate(),
            Err(ValidationError::TooMany { .. })
        ));
    }

    #[test]
    fn parses_32_lowercase_hex_digits() {
        assert!(TraceId::parse("0123456789abcdef0123456789abcdef").is_ok());
        assert!(TraceId::parse("00000000000000000000000000000000").is_ok());
    }

    #[test]
    fn rejects_everything_else() {
        assert!(TraceId::parse("").is_err());
        assert!(TraceId::parse("0123456789abcdef0123456789abcde").is_err()); // 31
        assert!(TraceId::parse("0123456789abcdef0123456789abcdef0").is_err()); // 33
        assert!(TraceId::parse("0123456789ABCDEF0123456789ABCDEF").is_err()); // uppercase
        assert!(TraceId::parse("0123456789abcdeg0123456789abcdef").is_err()); // 'g'
        assert!(TraceId::parse("0123456789abcdef0123456789abcdé").is_err()); // non-ASCII
    }

    #[test]
    fn invalid_trace_ids_are_rejected_when_read_from_json() {
        assert!(serde_json::from_str::<TraceId>("\"not-a-trace-id\"").is_err());
        let ok: TraceId =
            serde_json::from_str("\"0123456789abcdef0123456789abcdef\"").expect("valid id parses");
        assert_eq!(ok.as_str(), "0123456789abcdef0123456789abcdef");
        // And it is written back as a plain string.
        assert_eq!(
            serde_json::to_string(&ok).expect("serializes"),
            "\"0123456789abcdef0123456789abcdef\""
        );
    }

    fn example_change(reverts: Option<&str>) -> ChangeEvent {
        ChangeEvent {
            id: ChangeId::new("chg-2"),
            at_unix_secs: 1_700_000_100,
            services: vec![ServiceId::new("payment")],
            kind: ChangeKind::FeatureFlag,
            description: "paymentFailure: on -> off".to_owned(),
            reverts: reverts.map(ChangeId::new),
            source: None,
        }
    }

    #[test]
    fn reverts_is_left_out_of_the_json_when_empty() {
        let json = serde_json::to_string(&example_change(None)).expect("serializes");
        assert!(
            !json.contains("reverts"),
            "old format must not change: {json}"
        );
    }

    #[test]
    fn reverts_is_written_and_read_back_when_present() {
        let change = example_change(Some("chg-1"));
        let json = serde_json::to_string(&change).expect("serializes");
        assert!(json.contains(r#""reverts":"chg-1""#));
        let back: ChangeEvent = serde_json::from_str(&json).expect("parses");
        assert_eq!(back, change);
    }

    #[test]
    fn json_written_before_the_field_existed_still_reads() {
        let old =
            r#"{"id":"chg-1","at_unix_secs":5,"services":["a"],"kind":"deploy","description":"d"}"#;
        let change: ChangeEvent = serde_json::from_str(old).expect("old shape parses");
        assert_eq!(change.reverts, None);
    }

    #[test]
    fn change_kind_uses_snake_case_in_json() {
        let json = serde_json::to_string(&ChangeKind::FeatureFlag).expect("serializes");
        assert_eq!(json, "\"feature_flag\"");
    }

    proptest! {
        // B14: accepted exactly when it is 32 characters of 0-9a-f.
        #[test]
        fn parse_accepts_exactly_valid_ids(s in ".{0,40}") {
            let expected = s.len() == 32 && s.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'));
            prop_assert_eq!(TraceId::parse(&s).is_ok(), expected);
        }

        #[test]
        fn every_32_hex_string_is_accepted(s in "[0-9a-f]{32}") {
            prop_assert!(TraceId::parse(&s).is_ok());
        }
    }
}
