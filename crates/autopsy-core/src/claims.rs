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
use crate::wording::{check_wording, Wording};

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
    /// "This service broke on its own": it is a fault site, not a victim.
    /// Unlike `root_cause`, this may be true for several services at once.
    FaultSite { service: ServiceId },
    /// "This change is the most likely cause of THIS service's failure."
    /// Unlike `top_change`, it speaks about one site, not the whole incident.
    SiteCause {
        service: ServiceId,
        change_id: ChangeId,
    },
    /// "This change made this service's error rate rise by about X per mille."
    StepRise {
        service: ServiceId,
        change_id: ChangeId,
        per_mille: u64,
        tolerance_per_mille: u64,
    },
    /// "This change was undone, and the service recovered." `change_id` is the
    /// change that was undone, not the one that undid it.
    RecoveredAfterRevert { change_id: ChangeId },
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
    /// Does the sentence say what the check says? Separate from `status`:
    /// the verdict never depends on the sentence.
    pub wording: Wording,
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
            Check::StepRise {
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
            Check::RootCause { .. }
            | Check::TopChange { .. }
            | Check::FaultSite { .. }
            | Check::SiteCause { .. }
            | Check::RecoveredAfterRevert { .. } => {}
        }
    }
    Ok(postmortem)
}

/// Check every claim against the report (which comes from the bundle).
///
/// Each result has a verdict (from the checked assertion only) and a
/// `wording` (does the sentence agree with the assertion).
pub fn check_postmortem(report: &Report, postmortem: &Postmortem) -> Vec<ClaimResult> {
    // Every change id the report knows, so a sentence naming a different
    // change than its check can be flagged.
    let known_changes: Vec<&ChangeId> = report
        .ranking
        .iter()
        .map(|r| &r.change)
        .chain(report.unranked.iter().map(|u| &u.change))
        .collect();
    postmortem
        .claims
        .iter()
        .map(|claim| {
            let (status, detail) = check_one(report, &claim.check);
            ClaimResult {
                text: claim.text.clone(),
                status,
                detail,
                wording: check_wording(&claim.text, &claim.check, &known_changes),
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
        Check::FaultSite { service } => check_fault_site(report, service),
        Check::SiteCause { service, change_id } => check_site_cause(report, service, change_id),
        Check::StepRise {
            service,
            change_id,
            per_mille,
            tolerance_per_mille,
        } => check_step_rise(report, service, change_id, *per_mille, *tolerance_per_mille),
        Check::RecoveredAfterRevert { change_id } => check_recovered(report, change_id),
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

fn no_incident() -> (Status, String) {
    (
        Status::Unverifiable,
        "No incident was detected in this bundle, so there are no fault sites.".to_owned(),
    )
}

fn knows_change(report: &Report, change_id: &ChangeId) -> bool {
    report.ranking.iter().any(|r| &r.change == change_id)
        || report.unranked.iter().any(|u| &u.change == change_id)
}

fn check_fault_site(report: &Report, service: &ServiceId) -> (Status, String) {
    let Some(entry) = report.service(service) else {
        return unknown_service(service);
    };
    if report.incident_onset.is_none() {
        return no_incident();
    }
    if report.site(service).is_some() || entry.is_root_candidate {
        return (
            Status::Supported,
            format!(
                "{} is a fault site: it broke at unix {} and none of the services it calls did.",
                service.as_str(),
                entry.onset.map_or(0, |o| o.secs())
            ),
        );
    }
    (
        Status::Contradicted,
        format!(
            "{} is not a fault site: it is {}.",
            service.as_str(),
            describe_status(entry.status)
        ),
    )
}

fn check_site_cause(
    report: &Report,
    service: &ServiceId,
    change_id: &ChangeId,
) -> (Status, String) {
    let Some(entry) = report.service(service) else {
        return unknown_service(service);
    };
    if !knows_change(report, change_id) {
        return (
            Status::Unverifiable,
            format!("The bundle has no change named {}.", change_id.as_str()),
        );
    }
    if report.incident_onset.is_none() {
        return no_incident();
    }
    let Some(site) = report.site(service) else {
        return (
            Status::Contradicted,
            format!(
                "{} is not a fault site ({}), so no change is its cause.",
                service.as_str(),
                describe_status(entry.status)
            ),
        );
    };
    let Some(top) = site.suspects.first() else {
        return (
            Status::Unverifiable,
            format!(
                "No change is a suspect for {}: nothing touched it before it broke, or all were ruled out.",
                service.as_str()
            ),
        );
    };
    if &top.change == change_id {
        return (
            Status::Supported,
            format!(
                "{} is the top suspect for {} (score {}/1000): it touched {} {} s before that service broke.",
                change_id.as_str(),
                service.as_str(),
                top.score,
                service.as_str(),
                top.seconds_before_onset
            ),
        );
    }
    let state = match site.suspects.iter().position(|s| &s.change == change_id) {
        Some(i) => format!("it is ranked #{} for this service", i + 1),
        None => "it is not a suspect for this service (it touches other services, happened after it broke, or was ruled out)".to_owned(),
    };
    (
        Status::Contradicted,
        format!(
            "{} is the top suspect for {} (score {}/1000), not {}: {state}.",
            top.change.as_str(),
            service.as_str(),
            top.score,
            change_id.as_str()
        ),
    )
}

/// "+25.0 points" for a signed per-mille rise.
fn points(rise_per_mille: i64) -> String {
    let sign = if rise_per_mille < 0 { "-" } else { "+" };
    let n = rise_per_mille.unsigned_abs();
    format!("{sign}{}.{} points", n / 10, n % 10)
}

fn check_step_rise(
    report: &Report,
    service: &ServiceId,
    change_id: &ChangeId,
    claimed: u64,
    tolerance: u64,
) -> (Status, String) {
    if report.service(service).is_none() {
        return unknown_service(service);
    }
    if !knows_change(report, change_id) {
        return (
            Status::Unverifiable,
            format!("The bundle has no change named {}.", change_id.as_str()),
        );
    }
    let Some(site) = report.site(service) else {
        return (
            Status::Unverifiable,
            format!(
                "{} is not a fault site, so it has no steps.",
                service.as_str()
            ),
        );
    };
    if site.steps.is_empty() {
        return (
            Status::Unverifiable,
            format!(
                "No steps were measured for {} (its error rate did not jump, or it had too little traffic).",
                service.as_str()
            ),
        );
    }
    let explained: Vec<&crate::analysis::Step> = site
        .steps
        .iter()
        .filter(|s| s.explained_by.contains(change_id))
        .collect();
    if explained.is_empty() {
        let all: Vec<String> = site
            .steps
            .iter()
            .map(|s| format!("{} at unix {}", points(s.rise_per_mille), s.at.secs()))
            .collect();
        return (
            Status::Contradicted,
            format!(
                "No step of {} is explained by {}. Its steps: {}.",
                service.as_str(),
                change_id.as_str(),
                all.join(", ")
            ),
        );
    }
    // The claim is about a RISE; look at the up-steps this change explains.
    let rises: Vec<&&crate::analysis::Step> =
        explained.iter().filter(|s| s.rise_per_mille > 0).collect();
    let close = rises
        .iter()
        .find(|s| s.rise_per_mille.unsigned_abs().abs_diff(claimed) <= tolerance);
    if let Some(step) = close {
        return (
            Status::Supported,
            format!(
                "{} explains a rise of {} at {} starting at unix {} (claimed {}, tolerance {}).",
                change_id.as_str(),
                points(step.rise_per_mille),
                service.as_str(),
                step.at.secs(),
                percent(claimed),
                percent(tolerance)
            ),
        );
    }
    let actual: Vec<String> = explained
        .iter()
        .map(|s| format!("{} at unix {}", points(s.rise_per_mille), s.at.secs()))
        .collect();
    (
        Status::Contradicted,
        format!(
            "{} explains {} at {}, not a rise of {} (tolerance {}).",
            change_id.as_str(),
            actual.join(" and "),
            service.as_str(),
            percent(claimed),
            percent(tolerance)
        ),
    )
}

fn check_recovered(report: &Report, change_id: &ChangeId) -> (Status, String) {
    use crate::analysis::RevertStatus;
    if !knows_change(report, change_id) {
        return (
            Status::Unverifiable,
            format!("The bundle has no change named {}.", change_id.as_str()),
        );
    }
    if report.incident_onset.is_none() {
        return no_incident();
    }
    // Every site this change is a suspect for, with the evidence measured there.
    let found: Vec<(&ServiceId, &crate::analysis::RevertEvidence)> = report
        .sites
        .iter()
        .filter_map(|site| {
            site.suspects
                .iter()
                .find(|s| &s.change == change_id)
                .map(|s| (&site.service, &s.evidence))
        })
        .collect();
    let informative = found
        .iter()
        .find(|(_, e)| !matches!(e.status, RevertStatus::NoRevert | RevertStatus::NoData));
    let Some((service, evidence)) = informative.or(found.first()) else {
        return (
            Status::Unverifiable,
            format!(
                "{} is not a suspect for any fault site, so no recovery was measured.",
                change_id.as_str()
            ),
        );
    };
    let revert = evidence
        .reverted_by
        .as_ref()
        .map_or("another change", |c| c.as_str());
    let numbers = || {
        format!(
            "{}'s error rate went from {} to {} (recovery {})",
            service.as_str(),
            percent(evidence.before_per_mille.unwrap_or(0)),
            percent(evidence.after_per_mille.unwrap_or(0)),
            percent(evidence.recovery_per_mille.unwrap_or(0))
        )
    };
    match evidence.status {
        RevertStatus::Confirmed => (
            Status::Supported,
            format!("{} was undone by {revert}: {}.", change_id.as_str(), numbers()),
        ),
        RevertStatus::Partial => (
            Status::Contradicted,
            format!(
                "{} was undone by {revert}, but the service recovered only partly: {}.",
                change_id.as_str(),
                numbers()
            ),
        ),
        RevertStatus::NotRecovered => (
            Status::Contradicted,
            format!(
                "{} was undone by {revert}, but the service did not recover: {}.",
                change_id.as_str(),
                numbers()
            ),
        ),
        RevertStatus::NoData => (
            Status::Unverifiable,
            format!(
                "{} was undone by {revert}, but the bundle has too little data around the revert to measure recovery.",
                change_id.as_str()
            ),
        ),
        RevertStatus::NoRevert => (
            Status::Unverifiable,
            format!("{} was never undone in this bundle.", change_id.as_str()),
        ),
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
pub(crate) fn percent(per_mille: u64) -> String {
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

    #[test]
    fn the_new_claim_kinds_parse_and_keep_their_limits() {
        let json = r#"{
            "title": "Two culprits",
            "claims": [
              {"text": "a broke.", "check": {"type": "fault_site", "service": "a"}},
              {"text": "chg-1 did it.", "check": {"type": "site_cause", "service": "a", "change_id": "chg-1"}},
              {"text": "a rose by 25%.", "check": {"type": "step_rise", "service": "a",
                 "change_id": "chg-1", "per_mille": 250, "tolerance_per_mille": 60}}
            ]}"#;
        assert_eq!(
            parse_postmortem(json.as_bytes())
                .expect("valid")
                .claims
                .len(),
            3
        );
        let bad = |per_mille: u64, tolerance: u64| {
            format!(
                r#"{{"title":"t","claims":[{{"text":"x","check":{{"type":"step_rise","service":"a",
                "change_id":"c","per_mille":{per_mille},"tolerance_per_mille":{tolerance}}}}}]}}"#
            )
        };
        assert!(parse_postmortem(bad(250, 900).as_bytes()).is_err());
        assert!(parse_postmortem(bad(2000, 10).as_bytes()).is_err());
        assert!(parse_postmortem(bad(250, 100).as_bytes()).is_ok());
    }

    #[cfg(feature = "synth")]
    mod with_synth {
        use super::*;
        use crate::analysis::analyze;
        use crate::analysis::ServiceStatus;
        use crate::synth::{generate, Scenario, SynthConfig, SynthIncident};
        use crate::wording::WordingStatus;

        fn setup() -> (SynthIncident, Report) {
            let inc = generate(&SynthConfig::default()).expect("valid");
            let report = analyze(&inc.bundle, &[]);
            (inc, report)
        }

        fn one(report: &Report, check: Check) -> ClaimResult {
            one_with_text(report, "claim", check)
        }

        fn one_with_text(report: &Report, text: &str, check: Check) -> ClaimResult {
            let pm = Postmortem {
                title: "t".to_owned(),
                claims: vec![Claim {
                    text: text.to_owned(),
                    check,
                }],
            };
            check_postmortem(report, &pm).remove(0)
        }

        /// One check of every kind, about the true root cause.
        fn every_kind_of_check(inc: &SynthIncident, report: &Report) -> Vec<Check> {
            let root = inc.truth.root_service.clone();
            let after = report
                .service(&root)
                .and_then(|s| s.after.error_per_mille)
                .unwrap_or(0);
            vec![
                Check::RootCause {
                    service: root.clone(),
                },
                Check::TopChange {
                    change_id: inc.truth.change_id.clone(),
                },
                Check::ErrorRate {
                    service: root.clone(),
                    phase: Phase::After,
                    per_mille: after,
                    tolerance_per_mille: 20,
                },
                Check::Onset {
                    service: root.clone(),
                    at_unix_secs: inc.truth.onset.secs(),
                    tolerance_secs: 10,
                },
                Check::FaultSite {
                    service: root.clone(),
                },
                Check::SiteCause {
                    service: root.clone(),
                    change_id: inc.truth.change_id.clone(),
                },
                Check::StepRise {
                    service: root,
                    change_id: inc.truth.change_id.clone(),
                    per_mille: 400,
                    tolerance_per_mille: 60,
                },
                Check::RecoveredAfterRevert {
                    change_id: inc.truth.change_id.clone(),
                },
            ]
        }

        // W4: the sentence can change the wording, never the verdict.
        #[test]
        fn the_sentence_never_changes_the_verdict() {
            let (inc, report) = setup();
            let sentences = [
                "",
                "payment 12% at 14:03",
                "chg-999 is to blame, says unix 1700000000",
                "é≈ 99999999999999999999999999%",
            ];
            for check in every_kind_of_check(&inc, &report) {
                let baseline = one_with_text(&report, "", check.clone());
                for sentence in sentences {
                    let other = one_with_text(&report, sentence, check.clone());
                    assert_eq!(other.status, baseline.status);
                    assert_eq!(other.detail, baseline.detail);
                }
            }
        }

        proptest::proptest! {
            #![proptest_config(proptest::prelude::ProptestConfig::with_cases(16))]

            // W4 again, with arbitrary sentences.
            #[test]
            fn any_sentence_leaves_the_verdict_alone(text in ".{0,120}") {
                let (inc, report) = setup();
                for check in every_kind_of_check(&inc, &report) {
                    let baseline = one_with_text(&report, "", check.clone());
                    let other = one_with_text(&report, &text, check);
                    proptest::prop_assert_eq!(other.status, baseline.status);
                    proptest::prop_assert_eq!(other.detail, baseline.detail);
                }
            }
        }

        #[test]
        fn a_wrong_sentence_is_flagged_even_when_the_check_is_right() {
            let (inc, report) = setup();
            let root = inc.truth.root_service.as_str().to_owned();
            let after = report
                .service(&inc.truth.root_service)
                .and_then(|s| s.after.error_per_mille)
                .expect("had traffic");
            let check = Check::ErrorRate {
                service: inc.truth.root_service.clone(),
                phase: Phase::After,
                per_mille: after,
                tolerance_per_mille: 20,
            };
            let honest = one_with_text(
                &report,
                &format!("{root} failed on {} of requests.", percent(after)),
                check.clone(),
            );
            assert_eq!(honest.status, Status::Supported);
            assert_eq!(honest.wording.status, WordingStatus::Matches);

            // Same check, so the same verdict, but the sentence lies.
            let lie = one_with_text(&report, &format!("{root} failed on 3% of requests."), check);
            assert_eq!(lie.status, Status::Supported);
            assert_eq!(lie.wording.status, WordingStatus::Mismatch);
        }

        #[test]
        fn a_sentence_naming_another_change_is_flagged() {
            let (inc, report) = setup();
            let decoy = report
                .unranked
                .first()
                .map(|u| u.change.clone())
                .expect("there are decoys");
            let check = Check::TopChange {
                change_id: inc.truth.change_id.clone(),
            };
            let result = one_with_text(
                &report,
                &format!("{} caused the outage.", decoy.as_str()),
                check,
            );
            assert_eq!(result.status, Status::Supported); // the check is right
            assert_eq!(result.wording.status, WordingStatus::Mismatch);
        }

        fn svc(name: &str) -> ServiceId {
            ServiceId::new(name)
        }

        fn scenario_setup(seed: u64, scenario: Scenario) -> (SynthIncident, Report) {
            let inc = generate(&SynthConfig {
                seed,
                services: 10,
                buckets: 100,
                fault_bucket: 40,
                requests_per_bucket: 100,
                scenario,
                noise_pm: 0,
            })
            .expect("valid");
            let report = analyze(&inc.bundle, &[]);
            (inc, report)
        }

        #[test]
        fn a_fault_site_is_supported_and_a_victim_or_a_healthy_service_is_not() {
            let (inc, report) = setup();
            let root = inc.truth.root_service.clone();
            assert_eq!(
                one(&report, Check::FaultSite { service: root }).status,
                Status::Supported
            );
            // Find a seed where some service is a victim (anomalous with an anomalous callee).
            let (inc, report) = (0..20)
                .map(|seed| scenario_setup(seed, Scenario::Single))
                .find(|(_, r)| {
                    r.services
                        .iter()
                        .any(|s| s.status == ServiceStatus::Anomalous && !s.is_root_candidate)
                })
                .expect("some seed has a victim");
            let victim = report
                .services
                .iter()
                .find(|s| s.status == ServiceStatus::Anomalous && !s.is_root_candidate)
                .map(|s| s.service.clone())
                .expect("a victim");
            let r = one(&report, Check::FaultSite { service: victim });
            assert_eq!(r.status, Status::Contradicted);
            assert!(r.detail.contains("callees broke too"), "{}", r.detail);
            let healthy = report
                .services
                .iter()
                .find(|s| s.status == ServiceStatus::Healthy)
                .map(|s| s.service.clone())
                .expect("a healthy service");
            assert_eq!(
                one(&report, Check::FaultSite { service: healthy }).status,
                Status::Contradicted
            );
            assert_eq!(
                one(
                    &report,
                    Check::FaultSite {
                        service: svc("no-such-service")
                    }
                )
                .status,
                Status::Unverifiable
            );
            drop(inc);
        }

        #[test]
        fn two_independent_culprits_can_both_be_claimed_with_their_own_cause() {
            let (inc, report) = scenario_setup(5, Scenario::TwoSites);
            for site in &inc.truth.sites {
                let fault = one(
                    &report,
                    Check::FaultSite {
                        service: site.service.clone(),
                    },
                );
                assert_eq!(fault.status, Status::Supported, "{}", fault.detail);
                let cause = one(
                    &report,
                    Check::SiteCause {
                        service: site.service.clone(),
                        change_id: site.steps[0].change.clone(),
                    },
                );
                assert_eq!(cause.status, Status::Supported, "{}", cause.detail);
            }
            // The first site's change is not a suspect for the second site.
            let cross = one(
                &report,
                Check::SiteCause {
                    service: inc.truth.sites[1].service.clone(),
                    change_id: inc.truth.sites[0].steps[0].change.clone(),
                },
            );
            assert_eq!(cross.status, Status::Contradicted);
            assert!(
                cross.detail.contains("not a suspect for this service"),
                "{}",
                cross.detail
            );
            // root_cause keeps its old meaning: exactly one service is "the" root.
            let both: Vec<Status> = inc
                .truth
                .sites
                .iter()
                .map(|s| {
                    one(
                        &report,
                        Check::RootCause {
                            service: s.service.clone(),
                        },
                    )
                    .status
                })
                .collect();
            assert_eq!(both.iter().filter(|s| **s == Status::Supported).count(), 1);
        }

        #[test]
        fn a_site_cause_about_a_victim_an_unknown_change_or_a_decoy_is_not_supported() {
            let (inc, report) = setup();
            let root = inc.truth.root_service.clone();
            let decoy = report
                .unranked
                .first()
                .map(|u| u.change.clone())
                .expect("there are decoys");
            let r = one(
                &report,
                Check::SiteCause {
                    service: root.clone(),
                    change_id: decoy,
                },
            );
            assert_eq!(r.status, Status::Contradicted);
            let r = one(
                &report,
                Check::SiteCause {
                    service: root.clone(),
                    change_id: ChangeId::new("chg-999"),
                },
            );
            assert_eq!(r.status, Status::Unverifiable);
            let gateway = one(
                &report,
                Check::SiteCause {
                    service: svc("gateway"),
                    change_id: inc.truth.change_id.clone(),
                },
            );
            assert_eq!(gateway.status, Status::Contradicted);
            assert!(
                gateway.detail.contains("not a fault site"),
                "{}",
                gateway.detail
            );
        }

        #[test]
        fn a_step_rise_is_checked_against_the_measured_step() {
            let (inc, report) = scenario_setup(7, Scenario::Stepwise);
            let site = &inc.truth.sites[0];
            let (c1, c2) = (site.steps[0].change.clone(), site.steps[1].change.clone());
            let claim = |change: &ChangeId, per_mille: u64, tolerance: u64| {
                one(
                    &report,
                    Check::StepRise {
                        service: site.service.clone(),
                        change_id: change.clone(),
                        per_mille,
                        tolerance_per_mille: tolerance,
                    },
                )
            };
            assert_eq!(claim(&c1, 250, 60).status, Status::Supported);
            assert_eq!(claim(&c2, 150, 60).status, Status::Supported);
            // Swapped numbers are contradicted, with the real ones in the detail.
            let swapped = claim(&c2, 250, 20);
            assert_eq!(swapped.status, Status::Contradicted);
            assert!(
                swapped.detail.contains("not a rise of 25.0%"),
                "{}",
                swapped.detail
            );
            assert_eq!(claim(&c1, 400, 20).status, Status::Contradicted);
            // A change that explains no step.
            let decoy = report
                .unranked
                .iter()
                .find(|u| u.reason == crate::analysis::UnrankedReason::NoMatchingService)
                .map(|u| u.change.clone())
                .expect("a decoy");
            let none = claim(&decoy, 250, 60);
            assert_eq!(none.status, Status::Contradicted);
            assert!(none.detail.contains("No step"), "{}", none.detail);
            assert_eq!(
                claim(&ChangeId::new("chg-999"), 250, 60).status,
                Status::Unverifiable
            );
            let not_a_site = one(
                &report,
                Check::StepRise {
                    service: svc("gateway"),
                    change_id: c1.clone(),
                    per_mille: 250,
                    tolerance_per_mille: 60,
                },
            );
            assert_eq!(not_a_site.status, Status::Unverifiable);
        }

        #[test]
        fn the_wording_of_the_new_claims_is_checked_apart_from_the_verdict() {
            let (inc, report) = scenario_setup(7, Scenario::Stepwise);
            let site = &inc.truth.sites[0];
            let name = site.service.as_str().to_owned();
            let (c1, c2) = (site.steps[0].change.clone(), site.steps[1].change.clone());
            let step = Check::StepRise {
                service: site.service.clone(),
                change_id: c1.clone(),
                per_mille: 250,
                tolerance_per_mille: 60,
            };
            let honest = one_with_text(
                &report,
                &format!("{name} rose by 25% after {}.", c1.as_str()),
                step.clone(),
            );
            assert_eq!(
                (honest.status, honest.wording.status),
                (Status::Supported, WordingStatus::Matches)
            );
            let lie = one_with_text(
                &report,
                &format!("{name} rose by 4% after {}.", c1.as_str()),
                step,
            );
            assert_eq!(
                (lie.status, lie.wording.status),
                (Status::Supported, WordingStatus::Mismatch)
            );

            let cause = Check::SiteCause {
                service: site.service.clone(),
                change_id: c1.clone(),
            };
            let wrong_change = one_with_text(
                &report,
                &format!("{name} broke because of {}.", c2.as_str()),
                cause.clone(),
            );
            assert_eq!(
                (wrong_change.status, wrong_change.wording.status),
                (Status::Supported, WordingStatus::Mismatch)
            );
            let wrong_service = one_with_text(
                &report,
                &format!("gateway broke because of {}.", c1.as_str()),
                cause,
            );
            assert_eq!(wrong_service.wording.status, WordingStatus::Mismatch);

            let fault = Check::FaultSite {
                service: site.service.clone(),
            };
            let lie = one_with_text(&report, "The gateway broke by itself.", fault);
            assert_eq!(
                (lie.status, lie.wording.status),
                (Status::Supported, WordingStatus::Mismatch)
            );
        }

        #[test]
        fn a_recovery_claim_is_checked_against_the_measured_recovery() {
            for (scenario, expected) in [
                (Scenario::RevertedFull, Status::Supported),
                (Scenario::RevertedPartial, Status::Contradicted),
            ] {
                let (inc, report) = scenario_setup(3, scenario);
                let cause = inc.truth.sites[0].steps[0].change.clone();
                let r = one(&report, Check::RecoveredAfterRevert { change_id: cause });
                assert_eq!(r.status, expected, "{}", r.detail);
                if expected == Status::Contradicted {
                    assert!(r.detail.contains("only partly"), "{}", r.detail);
                }
            }
            // Never undone, or unknown: the bundle cannot say.
            let (inc, report) = setup();
            let never = one(
                &report,
                Check::RecoveredAfterRevert {
                    change_id: inc.truth.change_id.clone(),
                },
            );
            assert_eq!(never.status, Status::Unverifiable);
            assert!(never.detail.contains("never undone"), "{}", never.detail);
            let unknown = one(
                &report,
                Check::RecoveredAfterRevert {
                    change_id: ChangeId::new("chg-999"),
                },
            );
            assert_eq!(unknown.status, Status::Unverifiable);
        }

        // A drop is not a rise, even when its size matches the claim.
        #[test]
        fn a_step_rise_claim_is_not_satisfied_by_a_drop() {
            let (inc, report) = scenario_setup(3, Scenario::RevertedFull);
            let revert = inc.truth.sites[0].steps[1].change.clone();
            let r = one(
                &report,
                Check::StepRise {
                    service: inc.truth.sites[0].service.clone(),
                    change_id: revert,
                    per_mille: 400,
                    tolerance_per_mille: 60,
                },
            );
            assert_eq!(r.status, Status::Contradicted, "{}", r.detail);
            assert!(
                r.detail.contains('-'),
                "the real step is a drop: {}",
                r.detail
            );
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
