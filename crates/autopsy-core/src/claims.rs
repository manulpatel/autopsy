//! Checked claims: an AI writes a postmortem, the engine verifies it.
//!
//! The AI (Kiro, through the MCP server) writes each statement twice: as a
//! sentence for humans (`text`) and as a small structured assertion (`check`).
//! This module compares every assertion against the bundle and returns a
//! verdict: supported, contradicted, or unverifiable.
//!
//! Honest limit: we verify the STRUCTURED assertion, not the prose. The UI
//! shows both side by side, so a sentence that says something different from
//! its assertion is visible to a human reader.
//!
//! An AI that writes "tolerance: everything" would pass anything, so
//! tolerances are capped when the postmortem is parsed.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::analysis::Report;
use crate::change::ChangeId;
use crate::ids::ServiceId;
use crate::time::BUCKET_SECS;

pub const MAX_POSTMORTEM_BYTES: usize = 1024 * 1024;
pub const MAX_CLAIMS: usize = 100;
pub const MAX_TEXT_BYTES: usize = 600;
pub const MAX_TITLE_BYTES: usize = 200;
/// Widest error-rate tolerance accepted: 10 percentage points.
pub const MAX_TOLERANCE_PM: u64 = 100;
/// Widest time tolerance accepted, in seconds.
pub const MAX_TOLERANCE_SECS: i64 = 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Postmortem {
    pub title: String,
    pub claims: Vec<Claim>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    /// The sentence a human reads.
    pub text: String,
    /// The assertion the engine checks.
    pub check: Check,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Before the incident onset.
    Before,
    /// From the incident onset on.
    After,
}

/// What can be asserted. Small on purpose: each kind has an exact meaning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Check {
    /// "This service is where the incident started."
    RootCause { service: ServiceId },
    /// "This change is the most likely cause."
    TopChange { change_id: ChangeId },
    /// "This service's error rate was about X per mille in this phase."
    ErrorRate {
        service: ServiceId,
        phase: Phase,
        per_mille: u64,
        tolerance_per_mille: u64,
    },
    /// "This service started failing around this time."
    Onset {
        service: ServiceId,
        at_unix_secs: i64,
        tolerance_secs: i64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// The bundle agrees.
    Supported,
    /// The bundle disagrees.
    Contradicted,
    /// The bundle cannot say (unknown service, no incident found...).
    Unverifiable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClaimResult {
    pub text: String,
    pub status: Status,
    /// Plain-language reason, with the actual numbers.
    pub detail: String,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PostmortemError {
    #[error("postmortem is larger than {max} bytes")]
    TooLarge { max: usize },
    #[error("invalid postmortem JSON: {0}")]
    Json(String),
    #[error("invalid postmortem: {0}")]
    Invalid(&'static str),
}

/// Read and validate a postmortem from JSON bytes.
pub fn parse_postmortem(bytes: &[u8]) -> Result<Postmortem, PostmortemError> {
    if bytes.len() > MAX_POSTMORTEM_BYTES {
        return Err(PostmortemError::TooLarge {
            max: MAX_POSTMORTEM_BYTES,
        });
    }
    let postmortem: Postmortem =
        serde_json::from_slice(bytes).map_err(|e| PostmortemError::Json(e.to_string()))?;
    if postmortem.title.len() > MAX_TITLE_BYTES {
        return Err(PostmortemError::Invalid("title is too long"));
    }
    if postmortem.claims.len() > MAX_CLAIMS {
        return Err(PostmortemError::Invalid("too many claims"));
    }
    for claim in &postmortem.claims {
        if claim.text.len() > MAX_TEXT_BYTES {
            return Err(PostmortemError::Invalid("a claim's text is too long"));
        }
        match &claim.check {
            Check::ErrorRate {
                per_mille,
                tolerance_per_mille,
                ..
            } => {
                if *per_mille > 1000 {
                    return Err(PostmortemError::Invalid("per_mille is above 1000"));
                }
                if *tolerance_per_mille > MAX_TOLERANCE_PM {
                    return Err(PostmortemError::Invalid(
                        "error-rate tolerance is wider than 10 percentage points",
                    ));
                }
            }
            Check::Onset { tolerance_secs, .. } => {
                if !(0..=MAX_TOLERANCE_SECS).contains(tolerance_secs) {
                    return Err(PostmortemError::Invalid(
                        "time tolerance must be between 0 and 60 seconds",
                    ));
                }
            }
            Check::RootCause { .. } | Check::TopChange { .. } => {}
        }
    }
    Ok(postmortem)
}

/// Check every claim against the report (which comes from the bundle).
pub fn check_postmortem(report: &Report, postmortem: &Postmortem) -> Vec<ClaimResult> {
    postmortem
        .claims
        .iter()
        .map(|claim| {
            let (status, detail) = check_one(report, &claim.check);
            ClaimResult {
                text: claim.text.clone(),
                status,
                detail,
            }
        })
        .collect()
}

fn check_one(report: &Report, check: &Check) -> (Status, String) {
    match check {
        Check::RootCause { service } => check_root_cause(report, service),
        Check::TopChange { change_id } => check_top_change(report, change_id),
        Check::ErrorRate {
            service,
            phase,
            per_mille,
            tolerance_per_mille,
        } => check_error_rate(report, service, *phase, *per_mille, *tolerance_per_mille),
        Check::Onset {
            service,
            at_unix_secs,
            tolerance_secs,
        } => check_onset(report, service, *at_unix_secs, *tolerance_secs),
    }
}

fn check_root_cause(report: &Report, service: &ServiceId) -> (Status, String) {
    let Some(claimed) = report.service(service) else {
        return unknown_service(service);
    };
    let Some(top) = report.top_service() else {
        return (
            Status::Unverifiable,
            "No incident was detected in this bundle, so no root cause can be confirmed."
                .to_owned(),
        );
    };
    if top == service {
        return (
            Status::Supported,
            format!(
                "{} is the root-cause service: it broke and none of its callees did.",
                service.as_str()
            ),
        );
    }
    let why = if claimed.is_root_candidate {
        "it is also a root candidate, but its changes score lower".to_owned()
    } else {
        format!("it is {}", describe_status(claimed.status))
    };
    (
        Status::Contradicted,
        format!(
            "Autopsy points to {}, not {} ({why}).",
            top.as_str(),
            service.as_str()
        ),
    )
}

fn check_top_change(report: &Report, change_id: &ChangeId) -> (Status, String) {
    let known = report.ranking.iter().any(|r| &r.change == change_id)
        || report.unranked.iter().any(|u| &u.change == change_id);
    if !known {
        return (
            Status::Unverifiable,
            format!("The bundle has no change named {}.", change_id.as_str()),
        );
    }
    let Some(top) = report.ranking.first() else {
        return (
            Status::Unverifiable,
            "No change is ranked: no incident was detected, or all suspects were excluded."
                .to_owned(),
        );
    };
    if &top.change == change_id {
        return (
            Status::Supported,
            format!(
                "{} is ranked first (score {}/1000): it touched {} {} s before that service broke.",
                change_id.as_str(),
                top.score,
                top.service.as_str(),
                top.seconds_before_onset
            ),
        );
    }
    let position = report.ranking.iter().position(|r| &r.change == change_id);
    let claimed_state = match position {
        Some(i) => format!("it is ranked #{}", i + 1),
        None => "it is not a suspect (wrong service, after the onset, or excluded)".to_owned(),
    };
    (
        Status::Contradicted,
        format!(
            "{} is ranked first (score {}/1000), not {}: {claimed_state}.",
            top.change.as_str(),
            top.score,
            change_id.as_str()
        ),
    )
}

fn check_error_rate(
    report: &Report,
    service: &ServiceId,
    phase: Phase,
    claimed: u64,
    tolerance: u64,
) -> (Status, String) {
    let Some(entry) = report.service(service) else {
        return unknown_service(service);
    };
    if report.incident_onset.is_none() {
        return (
            Status::Unverifiable,
            "No incident onset was found, so \"before\" and \"after\" are undefined.".to_owned(),
        );
    }
    let summary = match phase {
        Phase::Before => &entry.before,
        Phase::After => &entry.after,
    };
    let Some(actual) = summary.error_per_mille else {
        return (
            Status::Unverifiable,
            format!("{} had no requests in that period.", service.as_str()),
        );
    };
    let label = match phase {
        Phase::Before => "before",
        Phase::After => "after",
    };
    let message = format!(
        "{} error rate {label} the incident: claimed {}, bundle says {} over {} requests (tolerance {}).",
        service.as_str(),
        percent(claimed),
        percent(actual),
        summary.requests,
        percent(tolerance)
    );
    if claimed.abs_diff(actual) <= tolerance {
        (Status::Supported, message)
    } else {
        (Status::Contradicted, message)
    }
}

fn check_onset(
    report: &Report,
    service: &ServiceId,
    at_unix_secs: i64,
    tolerance_secs: i64,
) -> (Status, String) {
    let Some(entry) = report.service(service) else {
        return unknown_service(service);
    };
    let Some(onset) = entry.onset else {
        return (
            Status::Contradicted,
            format!(
                "{} never left its normal range in this bundle ({}).",
                service.as_str(),
                describe_status(entry.status)
            ),
        );
    };
    // The onset is a 10-second bucket; accept any time inside it, plus tolerance.
    let from = onset.secs().saturating_sub(tolerance_secs);
    let to = onset
        .secs()
        .saturating_add(BUCKET_SECS)
        .saturating_add(tolerance_secs);
    let message = format!(
        "{} started failing in the bucket beginning at unix {}; claimed {} (tolerance {} s).",
        service.as_str(),
        onset.secs(),
        at_unix_secs,
        tolerance_secs
    );
    if (from..=to).contains(&at_unix_secs) {
        (Status::Supported, message)
    } else {
        (Status::Contradicted, message)
    }
}

fn unknown_service(service: &ServiceId) -> (Status, String) {
    (
        Status::Unverifiable,
        format!("The bundle has no service named {}.", service.as_str()),
    )
}

fn describe_status(status: crate::analysis::ServiceStatus) -> &'static str {
    match status {
        crate::analysis::ServiceStatus::Anomalous => "anomalous, but one of its callees broke too",
        crate::analysis::ServiceStatus::Healthy => "healthy",
        crate::analysis::ServiceStatus::NoBaseline => "unjudged (too little baseline traffic)",
    }
}

/// 310 -> "31.0%".
fn percent(per_mille: u64) -> String {
    format!("{}.{}%", per_mille / 10, per_mille % 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_formats_per_mille() {
        assert_eq!(percent(0), "0.0%");
        assert_eq!(percent(310), "31.0%");
        assert_eq!(percent(1000), "100.0%");
        assert_eq!(percent(7), "0.7%");
    }

    #[test]
    fn a_valid_postmortem_parses() {
        let json = r#"{
            "title": "Payment outage",
            "claims": [
              {"text": "Payment broke.", "check": {"type": "root_cause", "service": "payment"}},
              {"text": "Flag did it.", "check": {"type": "top_change", "change_id": "chg-1"}},
              {"text": "31% errors.", "check": {"type": "error_rate", "service": "payment",
                 "phase": "after", "per_mille": 310, "tolerance_per_mille": 20}},
              {"text": "At 14:02.", "check": {"type": "onset", "service": "payment",
                 "at_unix_secs": 1700000600, "tolerance_secs": 10}}
            ]}"#;
        let pm = parse_postmortem(json.as_bytes()).expect("valid");
        assert_eq!(pm.claims.len(), 4);
    }

    #[test]
    fn bad_postmortems_are_rejected_with_a_reason() {
        let parse = |s: &str| parse_postmortem(s.as_bytes());
        assert!(matches!(parse("not json"), Err(PostmortemError::Json(_))));
        assert!(matches!(
            parse(r#"{"title":"t","claims":[{"text":"x","check":{"type":"nonsense"}}]}"#),
            Err(PostmortemError::Json(_))
        ));
        // Tolerances cannot be widened to make anything pass.
        let wide = r#"{"title":"t","claims":[{"text":"x","check":{"type":"error_rate",
            "service":"a","phase":"after","per_mille":10,"tolerance_per_mille":900}}]}"#;
        assert!(matches!(parse(wide), Err(PostmortemError::Invalid(_))));
        let over = r#"{"title":"t","claims":[{"text":"x","check":{"type":"error_rate",
            "service":"a","phase":"after","per_mille":2000,"tolerance_per_mille":10}}]}"#;
        assert!(matches!(parse(over), Err(PostmortemError::Invalid(_))));
        let late = r#"{"title":"t","claims":[{"text":"x","check":{"type":"onset",
            "service":"a","at_unix_secs":1,"tolerance_secs":3600}}]}"#;
        assert!(matches!(parse(late), Err(PostmortemError::Invalid(_))));
        let long = format!(
            r#"{{"title":"t","claims":[{{"text":"{}","check":{{"type":"root_cause","service":"a"}}}}]}}"#,
            "x".repeat(MAX_TEXT_BYTES + 1)
        );
        assert!(matches!(parse(&long), Err(PostmortemError::Invalid(_))));
        let huge = vec![b' '; MAX_POSTMORTEM_BYTES + 1];
        assert!(matches!(
            parse_postmortem(&huge),
            Err(PostmortemError::TooLarge { .. })
        ));
    }

    #[cfg(feature = "synth")]
    mod with_synth {
        use super::*;
        use crate::analysis::analyze;
        use crate::synth::{generate, SynthConfig, SynthIncident};

        fn setup() -> (SynthIncident, Report) {
            let inc = generate(&SynthConfig::default()).expect("valid");
            let report = analyze(&inc.bundle, &[]);
            (inc, report)
        }

        fn one(report: &Report, check: Check) -> ClaimResult {
            let pm = Postmortem {
                title: "t".to_owned(),
                claims: vec![Claim {
                    text: "claim".to_owned(),
                    check,
                }],
            };
            check_postmortem(report, &pm).remove(0)
        }

        fn svc(name: &str) -> ServiceId {
            ServiceId::new(name)
        }

        #[test]
        fn the_true_root_cause_is_supported_and_others_are_contradicted() {
            let (inc, report) = setup();
            let right = one(
                &report,
                Check::RootCause {
                    service: inc.truth.root_service.clone(),
                },
            );
            assert_eq!(right.status, Status::Supported);

            let wrong = one(
                &report,
                Check::RootCause {
                    service: svc("gateway"),
                },
            );
            assert_eq!(wrong.status, Status::Contradicted);
            assert!(wrong.detail.contains(inc.truth.root_service.as_str()));

            let unknown = one(
                &report,
                Check::RootCause {
                    service: svc("no-such-service"),
                },
            );
            assert_eq!(unknown.status, Status::Unverifiable);
        }

        #[test]
        fn the_top_change_is_supported_and_a_decoy_is_contradicted() {
            let (inc, report) = setup();
            let right = one(
                &report,
                Check::TopChange {
                    change_id: inc.truth.change_id.clone(),
                },
            );
            assert_eq!(right.status, Status::Supported);

            let decoy = report
                .unranked
                .first()
                .map(|u| u.change.clone())
                .expect("there are decoys");
            let wrong = one(&report, Check::TopChange { change_id: decoy });
            assert_eq!(wrong.status, Status::Contradicted);
            assert!(wrong.detail.contains(inc.truth.change_id.as_str()));

            let unknown = one(
                &report,
                Check::TopChange {
                    change_id: ChangeId::new("chg-999"),
                },
            );
            assert_eq!(unknown.status, Status::Unverifiable);
        }

        #[test]
        fn error_rates_are_checked_against_the_numbers() {
            let (inc, report) = setup();
            let root = report.service(&inc.truth.root_service).expect("present");
            let actual = root.after.error_per_mille.expect("had traffic");
            let claim = |per_mille: u64, tolerance: u64| Check::ErrorRate {
                service: inc.truth.root_service.clone(),
                phase: Phase::After,
                per_mille,
                tolerance_per_mille: tolerance,
            };
            assert_eq!(one(&report, claim(actual, 0)).status, Status::Supported);
            assert_eq!(
                one(&report, claim(actual + 15, 20)).status,
                Status::Supported
            );
            assert_eq!(
                one(&report, claim(actual + 21, 20)).status,
                Status::Contradicted
            );
            assert_eq!(
                one(&report, claim(actual.saturating_sub(300), 20)).status,
                Status::Contradicted
            );
        }

        #[test]
        fn onset_claims_accept_the_bucket_and_tolerance_but_no_more() {
            let (inc, report) = setup();
            let at = inc.truth.onset.secs();
            let claim = |when: i64, tolerance: i64| Check::Onset {
                service: inc.truth.root_service.clone(),
                at_unix_secs: when,
                tolerance_secs: tolerance,
            };
            assert_eq!(one(&report, claim(at + 4, 0)).status, Status::Supported); // inside the bucket
            assert_eq!(one(&report, claim(at - 5, 10)).status, Status::Supported);
            assert_eq!(
                one(&report, claim(at - 120, 10)).status,
                Status::Contradicted
            );
            // A healthy service never had an onset.
            let healthy = report
                .services
                .iter()
                .find(|s| s.onset.is_none())
                .map(|s| s.service.clone());
            if let Some(healthy) = healthy {
                let c = Check::Onset {
                    service: healthy,
                    at_unix_secs: at,
                    tolerance_secs: 10,
                };
                assert_eq!(one(&report, c).status, Status::Contradicted);
            }
        }

        #[test]
        fn claims_about_before_and_after_need_an_incident() {
            let (inc, _) = setup();
            // Exclude nothing, but ask about a window with no incident by
            // checking against a report built from a healthy-only bundle.
            let healthy_report = {
                use crate::bundle::{Bundle, Window};
                let keep = |b: crate::time::BucketTs| b < inc.truth.onset;
                let window = Window {
                    start: inc.bundle.window().start,
                    end: inc.truth.onset,
                };
                let bundle = Bundle::new(
                    window,
                    inc.bundle
                        .series()
                        .iter()
                        .filter(|e| keep(e.bucket))
                        .cloned()
                        .collect(),
                    vec![],
                    vec![],
                    vec![],
                )
                .expect("valid");
                analyze(&bundle, &[])
            };
            let r = one(
                &healthy_report,
                Check::ErrorRate {
                    service: inc.truth.root_service.clone(),
                    phase: Phase::After,
                    per_mille: 300,
                    tolerance_per_mille: 20,
                },
            );
            assert_eq!(r.status, Status::Unverifiable);
            let r = one(
                &healthy_report,
                Check::RootCause {
                    service: inc.truth.root_service.clone(),
                },
            );
            assert_eq!(r.status, Status::Unverifiable);
        }
    }
}
