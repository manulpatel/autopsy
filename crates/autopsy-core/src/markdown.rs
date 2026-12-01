//! Markdown export of one incident (spec 11).
//!
//! `to_markdown` turns the analysis report, the bundle and an optional
//! postmortem into a Markdown document that a team can paste into a ticket or
//! a wiki. The command line (`analyze --markdown`) and the browser viewer call
//! this same function, so both give the same bytes.
//!
//! Two rules shape this file:
//!
//! - **Honesty.** The ranking is written as a hypothesis with its evidence, and
//!   every AI-written sentence is printed next to the engine's verdict, never
//!   on its own as a fact.
//! - **Untrusted text.** Service names, change ids, descriptions and claim
//!   sentences come from a file anyone can write. Every one of them goes
//!   through [`escape`], so it is shown as text and cannot add a table cell,
//!   start a heading, make a link or inject HTML. Fixed text in this file
//!   never uses a raw `<`, `>`, `*`, `_`, `[`, `]` or backtick, so a test can
//!   check the whole output for them.
//!
//! The function is pure: no clock, no locale, no files. Dates are computed
//! from unix seconds with integer maths ([`utc`]).

use std::fmt::Write;

use crate::analysis::{
    Confidence, FaultSite, Report, RevertEvidence, RevertStatus, ServiceStatus, Signal, Summary,
    UnrankedReason,
};
use crate::bundle::{
    Bundle, BUNDLE_FORMAT_VERSION, MAX_CHANGE_ID_BYTES, MAX_DESCRIPTION_BYTES, MAX_NAME_BYTES,
};
use crate::change::{ChangeEvent, ChangeId, ChangeKind, ChangeSource};
use crate::claims::{
    check_postmortem, Check, Phase, Postmortem, Status, MAX_CLAIMS, MAX_TEXT_BYTES, MAX_TITLE_BYTES,
};
use crate::ids::ServiceId;
use crate::time::BUCKET_SECS;
use crate::wording::WordingStatus;

/// The output never grows past this many bytes (spec 11 R4). Every section has
/// a row cap and every untrusted string a byte cap; a test builds the worst
/// case and checks it stays below.
pub const MAX_MARKDOWN_BYTES: usize = 4 * 1024 * 1024;
/// Most rows in the impact table.
pub const MAX_IMPACT_ROWS: usize = 100;
/// Most rows in the timeline.
pub const MAX_TIMELINE_ROWS: usize = 200;
/// Most rows in the evidence table.
pub const MAX_EVIDENCE_ROWS: usize = 50;
/// Most names in a plain list ("not affected", "not judged", "excluded").
pub const MAX_LISTED_NAMES: usize = 100;
/// Most report notes printed in the limits section.
pub const MAX_NOTES: usize = 50;
/// Services named in one timeline row before "and N more".
const MAX_SERVICES_PER_ROW: usize = 3;
/// Cap for text the engine wrote that quotes untrusted names (claim details,
/// wording details, notes, a rendered check). Generous: real ones are < 300 bytes.
const MAX_ENGINE_TEXT_BYTES: usize = 1024;

/// The fixed honesty line of the claims section.
const CLAIMS_DISCLAIMER: &str = "The sentences below were written by an AI. They are not facts. The Autopsy engine checked each structured assertion against this bundle: the verdict comes from that check only, never from the sentence. Wording says whether the sentence agrees with its own assertion.";

/// The fixed limits of every Autopsy analysis.
const LIMITS: [&str; 4] = [
    "The ranking is a hypothesis with evidence, not proof of causation. A change ranks high because it touched a service shortly before that service broke; a coincidence looks the same.",
    "Excluding a change re-ranks the remaining suspects. It is not a counterfactual: it does not simulate what would have happened without that change.",
    "Traces only: the bundle holds statistics derived from OpenTelemetry traces and the change events. Metrics and logs are not in it, so faults that show mainly there (a memory leak, queue lag) are seen weakly or not at all.",
    "AI-written sentences are not evidence. Only their structured checks are verified, and only against this bundle.",
];

/// Render one incident as Markdown.
///
/// `report` must be `analyze(bundle, excluded)` for the same `bundle`. When a
/// `postmortem` is given it is checked here with `check_postmortem`, so the
/// verdicts in the text always belong to the report in the text (a caller
/// cannot pass verdicts from another analysis).
///
/// Same inputs, same bytes: everything iterated here is already sorted (the
/// report's lists, the bundle's changes) or sorted explicitly (the timeline).
pub fn to_markdown(report: &Report, bundle: &Bundle, postmortem: Option<&Postmortem>) -> String {
    let mut out = String::new();
    write_title(&mut out, report);
    write_summary(&mut out, report);
    write_impact(&mut out, report);
    write_timeline(&mut out, report, bundle);
    write_claims(&mut out, report, postmortem);
    write_evidence(&mut out, report);
    write_limits(&mut out, report);
    out
}

// ----- sections -----

fn write_title(out: &mut String, report: &Report) {
    line(out, "# Autopsy incident report");
    line(out, "");
    let window = report.window;
    line(
        out,
        &format!(
            "- Recording window: {} to {} ({} buckets of {} s).",
            utc(window.start.secs()),
            utc(window.end.secs()),
            window.bucket_count(),
            BUCKET_SECS
        ),
    );
    line(
        out,
        &format!(
            "- Generated by the Autopsy engine from a bundle in format v{BUNDLE_FORMAT_VERSION}. The same bundle and postmortem always give the same text."
        ),
    );
    line(out, "");
}

fn write_summary(out: &mut String, report: &Report) {
    line(out, "## Summary");
    line(out, "");
    let Some(onset) = report.incident_onset else {
        line(out, "- No incident was detected in this bundle.");
        write_judgement(out, report);
        write_excluded(out, report);
        line(out, "");
        return;
    };
    line(
        out,
        &format!(
            "- Incident onset: {} (the start of the first 10 s bucket in which a service broke on its own).",
            utc(onset.secs())
        ),
    );
    write_judgement(out, report);
    match report.ranking.first() {
        Some(top) => line(
            out,
            &format!(
                "- Top-ranked change overall (a hypothesis, see Limits): {} on {}, score {}/1000.",
                change_id(&top.change),
                name(&top.service),
                top.score
            ),
        ),
        None => line(
            out,
            "- No change qualifies as a suspect: none touched a broken service before it broke.",
        ),
    }
    write_excluded(out, report);
    line(
        out,
        &format!(
            "- Fault sites (services that broke on their own, not because a service they call did): {}.",
            report.sites.len()
        ),
    );
    line(out, "");
    if !report.sites.is_empty() {
        line(
            out,
            "| Fault site | Onset (UTC) | Signal | Top suspect | Score | Lead time | Revert evidence |",
        );
        line(out, "|---|---|---|---|---|---|---|");
        for site in &report.sites {
            write_site_row(out, site);
        }
        line(out, "");
        line(
            out,
            "Score = 1000 × 60 / (60 + seconds from the change to the end of the onset bucket). It measures timing only: a change shortly before a break scores high, whatever it changed.",
        );
        line(out, "");
    }
}

fn write_site_row(out: &mut String, site: &FaultSite) {
    let onset = utc(site.onset.secs());
    let signal = signal_text(site.signal);
    match site.suspects.first() {
        Some(top) => line(
            out,
            &format!(
                "| {} | {} | {} | {}: {} | {}/1000 | {} | {} |",
                name(&site.service),
                onset,
                signal,
                change_id(&top.change),
                description(&top.description),
                top.score,
                lead_time(top.seconds_before_onset),
                revert_text(&top.evidence)
            ),
        ),
        None => line(
            out,
            &format!(
                "| {} | {} | {} | none: no change touched it before it broke | - | - | - |",
                name(&site.service),
                onset,
                signal
            ),
        ),
    }
}

fn write_judgement(out: &mut String, report: &Report) {
    let j = &report.judgement;
    let mut text = format!(
        "- Normal traffic was measured over {} s from {} ({} confidence).",
        i64::from(j.baseline_buckets).saturating_mul(BUCKET_SECS),
        utc(j.baseline_start.secs()),
        confidence_text(j.confidence)
    );
    if j.warmup_skipped > 0 {
        let _ = write!(
            text,
            " A sparse start of {} s was skipped.",
            i64::from(j.warmup_skipped).saturating_mul(BUCKET_SECS)
        );
    }
    line(out, &text);
}

fn write_excluded(out: &mut String, report: &Report) {
    let excluded: Vec<&ChangeId> = report
        .unranked
        .iter()
        .filter(|u| u.reason == UnrankedReason::Excluded)
        .map(|u| &u.change)
        .collect();
    if excluded.is_empty() {
        return;
    }
    let names: Vec<String> = excluded.iter().map(|c| change_id(c)).collect();
    line(
        out,
        &format!(
            "- Excluded by the reader: {}. The ranking was recomputed without them. Excluding re-ranks the remaining suspects; it does not simulate what would have happened without the change.",
            join_capped(&names, MAX_LISTED_NAMES)
        ),
    );
}

fn write_impact(out: &mut String, report: &Report) {
    line(out, "## Impact");
    line(out, "");
    line(
        out,
        "Numbers are pooled over the period before the incident onset and from the onset on.",
    );
    line(out, "");
    let affected: Vec<_> = report
        .services
        .iter()
        .filter(|s| s.status == ServiceStatus::Anomalous)
        .collect();
    if affected.is_empty() {
        line(out, "No service was judged anomalous.");
        line(out, "");
    } else {
        line(
            out,
            "| Service | Role | Errors before → after | p50 before → after | p95 before → after |",
        );
        line(out, "|---|---|---|---|---|");
        for s in affected.iter().take(MAX_IMPACT_ROWS) {
            let role = if s.is_root_candidate {
                "fault site"
            } else {
                "affected (a service it calls failed)"
            };
            line(
                out,
                &format!(
                    "| {} | {} | {} | {} | {} |",
                    name(&s.service),
                    role,
                    before_after(&s.before, &s.after, |x| percent(x.error_per_mille)),
                    before_after(&s.before, &s.after, |x| millis(x.p50_us)),
                    before_after(&s.before, &s.after, |x| millis(x.p95_us)),
                ),
            );
        }
        line(out, "");
        more_not_shown(out, affected.len(), MAX_IMPACT_ROWS, "affected services");
    }
    let mut healthy = Vec::new();
    let mut unjudged = Vec::new();
    for s in &report.services {
        match s.status {
            ServiceStatus::Healthy => healthy.push(name(&s.service)),
            ServiceStatus::NoBaseline => unjudged.push(name(&s.service)),
            ServiceStatus::Anomalous => {}
        }
    }
    if !healthy.is_empty() {
        line(
            out,
            &format!(
                "- Not affected: {}.",
                join_capped(&healthy, MAX_LISTED_NAMES)
            ),
        );
    }
    if !unjudged.is_empty() {
        line(
            out,
            &format!(
                "- Not judged (too little normal traffic): {}.",
                join_capped(&unjudged, MAX_LISTED_NAMES)
            ),
        );
    }
    if !healthy.is_empty() || !unjudged.is_empty() {
        line(out, "");
    }
}

/// Timeline row kinds, in the order used to break ties at the same time and id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum EventKind {
    Change,
    Revert,
    Onset,
    Step,
}

/// One timeline row. `what` is already escaped Markdown.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Event {
    at: i64,
    /// The change id, or the service name for onsets and steps (unescaped: it
    /// is a sort key; the escaped form is in `id_text`).
    id: String,
    kind: EventKind,
    id_text: String,
    what: String,
}

fn write_timeline(out: &mut String, report: &Report, bundle: &Bundle) {
    line(out, "## Timeline");
    line(out, "");
    let mut events = Vec::new();
    for change in bundle.changes() {
        events.push(change_event(report, change));
    }
    for s in &report.services {
        let Some(onset) = s.onset else { continue };
        let role = if s.is_root_candidate {
            "broke on its own (fault site)"
        } else {
            "affected: a service it calls failed"
        };
        let signal = s.signal.map_or("unknown signal", signal_text);
        events.push(Event {
            at: onset.secs(),
            id: s.service.as_str().to_owned(),
            kind: EventKind::Onset,
            id_text: name(&s.service),
            what: format!(
                "{} {role}; signal: {signal} (10 s bucket).",
                name(&s.service)
            ),
        });
    }
    for site in &report.sites {
        for step in &site.steps {
            let who: Vec<String> = step.explained_by.iter().map(change_id).collect();
            let explained = if who.is_empty() {
                "not explained by any change".to_owned()
            } else {
                format!("timed with {}", join_capped(&who, MAX_LISTED_NAMES))
            };
            events.push(Event {
                at: step.at.secs(),
                id: site.service.as_str().to_owned(),
                kind: EventKind::Step,
                id_text: name(&site.service),
                what: format!(
                    "{} error rate {} → {} ({} points), {explained} (10 s bucket).",
                    name(&site.service),
                    percent(Some(step.from_per_mille)),
                    percent(Some(step.to_per_mille)),
                    points(step.rise_per_mille)
                ),
            });
        }
    }
    if events.is_empty() {
        line(
            out,
            "Nothing happened that Autopsy could see: no change, no onset.",
        );
        line(out, "");
        return;
    }
    // Time first, then id, then kind: total and stable, so equal inputs give
    // equal text. `Event` derives `Ord` in exactly this field order.
    events.sort();
    line(out, "| Time (UTC) | Event | Id | What |");
    line(out, "|---|---|---|---|");
    for event in events.iter().take(MAX_TIMELINE_ROWS) {
        let kind = match event.kind {
            EventKind::Change => "change",
            EventKind::Revert => "revert",
            EventKind::Onset => "onset",
            EventKind::Step => "step",
        };
        line(
            out,
            &format!(
                "| {} | {kind} | {} | {} |",
                utc(event.at),
                event.id_text,
                event.what
            ),
        );
    }
    line(out, "");
    more_not_shown(out, events.len(), MAX_TIMELINE_ROWS, "timeline events");
}

fn change_event(report: &Report, change: &ChangeEvent) -> Event {
    let services: Vec<String> = change.services.iter().map(name).collect();
    let mut what = format!(
        "{} \"{}\" on {}",
        kind_text(change.kind),
        description(&change.description),
        join_capped(&services, MAX_SERVICES_PER_ROW)
    );
    if let Some(source) = change.source {
        let _ = write!(what, ", seen by {}", source_text(source));
    }
    what.push_str(". ");
    what.push_str(&ranking_role(report, &change.id));
    let kind = match &change.reverts {
        Some(target) => {
            let _ = write!(what, " Undoes {}", change_id(target));
            match revert_of(report, target) {
                Some(evidence) => {
                    let _ = write!(what, "; afterwards {}.", recovery_text(evidence));
                }
                None => what.push('.'),
            }
            EventKind::Revert
        }
        None => EventKind::Change,
    };
    Event {
        at: change.at_unix_secs,
        id: change.id.as_str().to_owned(),
        kind,
        id_text: change_id(&change.id),
        what,
    }
}

/// What the ranking did with a change, in one sentence.
fn ranking_role(report: &Report, id: &ChangeId) -> String {
    for (i, r) in report.ranking.iter().enumerate() {
        if &r.change == id {
            return format!(
                "Suspect #{} overall, score {}/1000, {}.",
                i + 1,
                r.score,
                lead_time(r.seconds_before_onset)
            );
        }
    }
    for u in &report.unranked {
        if &u.change == id {
            return match u.reason {
                UnrankedReason::Excluded => {
                    "Excluded by the reader, so left out of the ranking.".to_owned()
                }
                UnrankedReason::NoMatchingService => {
                    "Not a suspect: it touches no service that broke on its own.".to_owned()
                }
                UnrankedReason::AfterOnset => {
                    "Not a suspect: it came after its service broke.".to_owned()
                }
            };
        }
    }
    "Not ranked.".to_owned()
}

/// The revert evidence the report measured for `target` (the undone change).
fn revert_of<'a>(report: &'a Report, target: &ChangeId) -> Option<&'a RevertEvidence> {
    for r in &report.ranking {
        if &r.change == target && r.evidence.status != RevertStatus::NoRevert {
            return Some(&r.evidence);
        }
    }
    for site in &report.sites {
        for s in &site.suspects {
            if &s.change == target && s.evidence.status != RevertStatus::NoRevert {
                return Some(&s.evidence);
            }
        }
    }
    None
}

fn write_claims(out: &mut String, report: &Report, postmortem: Option<&Postmortem>) {
    line(out, "## Claims");
    line(out, "");
    let Some(postmortem) = postmortem else {
        line(
            out,
            "No postmortem was attached to the bundle or given, so there are no claims to check.",
        );
        line(out, "");
        return;
    };
    line(out, CLAIMS_DISCLAIMER);
    line(out, "");
    line(
        out,
        &format!(
            "- Postmortem title (AI-written, not checked): {}",
            escape(&postmortem.title, MAX_TITLE_BYTES)
        ),
    );
    let results = check_postmortem(report, postmortem);
    let mut counts = [0_usize; 3];
    let mut mismatches = 0_usize;
    for r in &results {
        let slot = match r.status {
            Status::Supported => 0,
            Status::Contradicted => 1,
            Status::Unverifiable => 2,
        };
        if let Some(c) = counts.get_mut(slot) {
            *c += 1;
        }
        if r.wording.status == WordingStatus::Mismatch {
            mismatches += 1;
        }
    }
    line(
        out,
        &format!(
            "- Tally: {} supported, {} contradicted, {} unverifiable, {} wording mismatches.",
            counts[0], counts[1], counts[2], mismatches
        ),
    );
    line(out, "");
    if results.is_empty() {
        line(out, "The postmortem has no claims.");
        line(out, "");
        return;
    }
    line(
        out,
        "| # | Sentence (AI-written) | Structured check | Verdict | Engine detail | Wording |",
    );
    line(out, "|---|---|---|---|---|---|");
    // `check_postmortem` keeps the claims' order, so the same index finds the check.
    for (i, (claim, result)) in postmortem
        .claims
        .iter()
        .zip(results.iter())
        .take(MAX_CLAIMS)
        .enumerate()
    {
        let verdict = match result.status {
            Status::Supported => "SUPPORTED",
            Status::Contradicted => "CONTRADICTED",
            Status::Unverifiable => "UNVERIFIABLE",
        };
        let wording = match result.wording.status {
            WordingStatus::Matches => "matches".to_owned(),
            WordingStatus::NotChecked => "not checked".to_owned(),
            WordingStatus::Mismatch => format!(
                "MISMATCH: {}",
                escape(&result.wording.detail, MAX_ENGINE_TEXT_BYTES)
            ),
        };
        line(
            out,
            &format!(
                "| {} | {} | {} | {verdict} | {} | {wording} |",
                i + 1,
                escape(&claim.text, MAX_TEXT_BYTES),
                escape(&check_text(&claim.check), MAX_ENGINE_TEXT_BYTES),
                escape(&result.detail, MAX_ENGINE_TEXT_BYTES)
            ),
        );
    }
    line(out, "");
    more_not_shown(out, results.len(), MAX_CLAIMS, "claims");
}

/// A structured check in plain words (unescaped; the caller escapes it).
fn check_text(check: &Check) -> String {
    match check {
        Check::RootCause { service } => format!("root_cause: service = {}", service.as_str()),
        Check::TopChange { change_id } => format!("top_change: change_id = {}", change_id.as_str()),
        Check::ErrorRate {
            service,
            phase,
            per_mille,
            tolerance_per_mille,
        } => format!(
            "error_rate: service = {}, phase = {}, per_mille = {per_mille} ± {tolerance_per_mille}",
            service.as_str(),
            phase_text(*phase)
        ),
        Check::Onset {
            service,
            at_unix_secs,
            tolerance_secs,
        } => format!(
            "onset: service = {}, at = {} (unix {at_unix_secs}) ± {tolerance_secs} s",
            service.as_str(),
            utc(*at_unix_secs)
        ),
        Check::FaultSite { service } => format!("fault_site: service = {}", service.as_str()),
        Check::SiteCause { service, change_id } => format!(
            "site_cause: service = {}, change_id = {}",
            service.as_str(),
            change_id.as_str()
        ),
        Check::StepRise {
            service,
            change_id,
            per_mille,
            tolerance_per_mille,
        } => format!(
            "step_rise: service = {}, change_id = {}, per_mille = {per_mille} ± {tolerance_per_mille}",
            service.as_str(),
            change_id.as_str()
        ),
        Check::RecoveredAfterRevert { change_id } => {
            format!("recovered_after_revert: change_id = {}", change_id.as_str())
        }
    }
}

fn write_evidence(out: &mut String, report: &Report) {
    line(out, "## Evidence");
    line(out, "");
    let with_traces: Vec<_> = report
        .services
        .iter()
        .filter(|s| !s.example_traces.is_empty())
        .collect();
    if with_traces.is_empty() {
        line(
            out,
            "No example failed traces were recorded for the incident period.",
        );
        line(out, "");
        return;
    }
    line(
        out,
        "Example failed traces from the incident period. Look them up in your tracing tool.",
    );
    line(out, "");
    line(out, "| Service | Example failed trace ids |");
    line(out, "|---|---|");
    for s in with_traces.iter().take(MAX_EVIDENCE_ROWS) {
        // Trace ids are `TraceId` values: exactly 32 lowercase hex digits, checked
        // when the bundle was read, so they need no escaping.
        let ids: Vec<&str> = s.example_traces.iter().map(|t| t.as_str()).collect();
        line(
            out,
            &format!("| {} | {} |", name(&s.service), ids.join(", ")),
        );
    }
    line(out, "");
    more_not_shown(
        out,
        with_traces.len(),
        MAX_EVIDENCE_ROWS,
        "services with traces",
    );
}

fn write_limits(out: &mut String, report: &Report) {
    line(out, "## Limits");
    line(out, "");
    for limit in LIMITS {
        line(out, &format!("- {limit}"));
    }
    if !report.notes.is_empty() {
        line(out, "");
        line(out, "Notes from the engine on this analysis:");
        line(out, "");
        for note in report.notes.iter().take(MAX_NOTES) {
            line(out, &format!("- {}", escape(note, MAX_ENGINE_TEXT_BYTES)));
        }
        if report.notes.len() > MAX_NOTES {
            line(out, "");
            more_not_shown(out, report.notes.len(), MAX_NOTES, "notes");
        }
    }
}

// ----- small text helpers -----

/// Append `text` and a newline. Writing to a `String` cannot fail, but
/// `writeln!` still returns a `fmt::Result`; this is the one place it is dropped.
fn line(out: &mut String, text: &str) {
    let _ = writeln!(out, "{text}");
}

/// "N more X not shown." when a section hit its row cap.
fn more_not_shown(out: &mut String, total: usize, cap: usize, what: &str) {
    if total > cap {
        line(
            out,
            &format!("{} more {what} not shown (see the bundle).", total - cap),
        );
        line(out, "");
    }
}

/// Join already-escaped names with ", ", keeping at most `cap` of them.
fn join_capped(names: &[String], cap: usize) -> String {
    let shown: Vec<&str> = names.iter().take(cap).map(String::as_str).collect();
    let mut text = shown.join(", ");
    if names.len() > cap {
        let _ = write!(text, " and {} more", names.len() - cap);
    }
    if text.is_empty() {
        text.push('-');
    }
    text
}

fn name(service: &ServiceId) -> String {
    escape(service.as_str(), MAX_NAME_BYTES)
}

fn change_id(id: &ChangeId) -> String {
    escape(id.as_str(), MAX_CHANGE_ID_BYTES)
}

fn description(text: &str) -> String {
    escape(text, MAX_DESCRIPTION_BYTES)
}

fn before_after(before: &Summary, after: &Summary, f: impl Fn(&Summary) -> String) -> String {
    format!("{} → {}", f(before), f(after))
}

/// Per mille as a percentage with one decimal: 378 -> "37.8%".
fn percent(per_mille: Option<u64>) -> String {
    match per_mille {
        Some(pm) => format!("{}.{}%", pm / 10, pm % 10),
        None => "-".to_owned(),
    }
}

/// A signed per-mille change as percentage points: 233 -> "+23.3", -395 -> "-39.5".
fn points(per_mille: i64) -> String {
    let sign = if per_mille < 0 { '-' } else { '+' };
    let abs = per_mille.unsigned_abs();
    format!("{sign}{}.{}", abs / 10, abs % 10)
}

/// Microseconds as milliseconds, rounded to a tenth: 12_345 -> "12.3 ms".
fn millis(us: Option<u64>) -> String {
    match us {
        Some(us) => {
            // Round half up to tenths of a millisecond (100 µs), in integers.
            let tenths = us.saturating_add(50) / 100;
            format!("{}.{} ms", tenths / 10, tenths % 10)
        }
        None => "-".to_owned(),
    }
}

fn lead_time(seconds_before_onset: i64) -> String {
    if seconds_before_onset >= 0 {
        format!("{seconds_before_onset} s before onset")
    } else {
        format!("{} s after onset", seconds_before_onset.unsigned_abs())
    }
}

/// "undone by chg-2; the service recovered (...)", or "not undone in this recording".
fn revert_text(evidence: &RevertEvidence) -> String {
    if evidence.status == RevertStatus::NoRevert {
        return "not undone in this recording".to_owned();
    }
    let by = evidence
        .reverted_by
        .as_ref()
        .map_or_else(|| "a later change".to_owned(), change_id);
    format!("undone by {by}; {}", recovery_text(evidence))
}

/// What happened to the service after the revert, with the measured numbers.
fn recovery_text(evidence: &RevertEvidence) -> String {
    let numbers = match (
        evidence.recovery_per_mille,
        evidence.before_per_mille,
        evidence.after_per_mille,
    ) {
        (Some(r), Some(b), Some(a)) => format!(
            " ({} of the fault went away; errors {} → {})",
            percent(Some(r)),
            percent(Some(b)),
            percent(Some(a))
        ),
        (Some(r), _, _) => format!(" ({} of the fault went away)", percent(Some(r))),
        _ => String::new(),
    };
    match evidence.status {
        RevertStatus::NoRevert => "nothing was measured (not undone)".to_owned(),
        RevertStatus::Confirmed => format!("the service recovered{numbers}"),
        RevertStatus::Partial => format!("the service partly recovered{numbers}"),
        RevertStatus::NotRecovered => format!(
            "the service did not recover{numbers}, so the undone change is probably not the cause"
        ),
        RevertStatus::NoData => "too little data after the revert to tell".to_owned(),
    }
}

fn signal_text(signal: Signal) -> &'static str {
    match signal {
        Signal::Errors => "errors",
        Signal::Latency => "latency",
        Signal::Both => "errors and latency",
        Signal::TrafficDrop => "traffic drop",
    }
}

fn confidence_text(confidence: Confidence) -> &'static str {
    match confidence {
        Confidence::High => "high",
        Confidence::Medium => "medium",
        Confidence::Low => "low",
        Confidence::None => "no",
    }
}

fn kind_text(kind: ChangeKind) -> &'static str {
    match kind {
        ChangeKind::FeatureFlag => "feature flag",
        ChangeKind::Deploy => "deploy",
        ChangeKind::Config => "config",
        ChangeKind::Other => "other change",
    }
}

fn source_text(source: ChangeSource) -> &'static str {
    match source {
        ChangeSource::Manual => "a manual report",
        ChangeSource::FlagWatcher => "the flag watcher",
        ChangeSource::TraceVersion => "a new service version on the traces",
    }
}

fn phase_text(phase: Phase) -> &'static str {
    match phase {
        Phase::Before => "before",
        Phase::After => "after",
    }
}

// ----- escaping -----

/// Clip `text` to `max_bytes` (at a character boundary, marking a clip with
/// `…`), then make it safe to place anywhere inside a Markdown line except
/// its very start.
///
/// After this, the text cannot end the line, split a table cell, open code,
/// emphasis, a link, an image, strikethrough or math, inject HTML, or become a
/// bare autolink. See the table in spec 11 `design.md`.
pub fn escape(text: &str, max_bytes: usize) -> String {
    let (clipped, was_clipped) = clip(text, max_bytes);
    let chars: Vec<char> = clipped.chars().collect();
    // Worst case `&amp;` is 5 bytes for 1; most text grows little.
    let mut out = String::with_capacity(clipped.len() + clipped.len() / 4 + 4);
    for (i, &c) in chars.iter().enumerate() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\\' | '`' | '*' | '_' | '[' | ']' | '#' | '|' | '~' | '$' | '(' | ')' | '!' | '@' => {
                out.push('\\');
                out.push(c);
            }
            // `://` is what GFM needs for a bare-URL autolink.
            ':' if chars.get(i + 1) == Some(&'/') && chars.get(i + 2) == Some(&'/') => {
                out.push_str("\\:");
            }
            // `www.` starts a GFM autolink without a scheme.
            '.' if i >= 3 && chars.get(i - 3..i).is_some_and(is_www) => out.push_str("\\."),
            // Bidirectional controls can show text in a different order than
            // it is stored, which hides what a sentence really says.
            '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => out.push('\u{FFFD}'),
            // Line and paragraph separators and every control character
            // (newline, carriage return, tab, NEL...) become one space.
            '\u{2028}' | '\u{2029}' => out.push(' '),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    if was_clipped {
        out.push('…');
    }
    out
}

fn is_www(three: &[char]) -> bool {
    three.len() == 3 && three.iter().all(|c| c.eq_ignore_ascii_case(&'w'))
}

/// The longest prefix of `text` of at most `max_bytes` bytes that ends on a
/// character boundary, and whether anything was cut.
fn clip(text: &str, max_bytes: usize) -> (&str, bool) {
    if text.len() <= max_bytes {
        return (text, false);
    }
    let mut end = max_bytes;
    // A UTF-8 character is at most 4 bytes, so this loop runs at most 3 times.
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text.get(..end).unwrap_or(""), true)
}

// ----- dates -----

/// Unix seconds as `YYYY-MM-DD HH:MM:SS UTC`, with integer maths only.
///
/// No clock, time zone or locale is involved, so the browser and the terminal
/// print the same text. `div_euclid` rounds toward minus infinity, so a second
/// before 1970 lands on 1969-12-31 23:59:59 and not on 1970-01-01.
pub fn utc(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86_400);
    let second_of_day = unix_secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        second_of_day / 3600,
        second_of_day % 3600 / 60,
        second_of_day % 60
    )
}

/// Days since 1970-01-01 to (year, month, day) in the proleptic Gregorian
/// calendar ("days from civil", inverted; H. Hinnant's public algorithm).
///
/// The trick: count years from March 1st, so the leap day is the LAST day of
/// the counted year, and group years in 400-year eras of exactly 146 097 days.
/// `days` from an `i64` of seconds is at most about 1.1e14, so nothing here
/// can overflow an `i64`.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468; // shift the epoch to 0000-03-01
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097); // 0..=146_096
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153; // 0 = March .. 11 = February
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;
    use crate::claims::Claim;
    use crate::test_support::{arb_bundle, sample_bundle};
    use proptest::prelude::*;

    #[test]
    fn utc_known_dates() {
        assert_eq!(utc(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(utc(1_700_000_000), "2023-11-14 22:13:20 UTC");
        assert_eq!(utc(-1), "1969-12-31 23:59:59 UTC");
        // 2024-02-29 is a leap day; 2100 is not a leap year, 2000 is.
        assert_eq!(utc(1_709_164_800), "2024-02-29 00:00:00 UTC");
        assert_eq!(utc(951_782_400), "2000-02-29 00:00:00 UTC");
        assert_eq!(utc(4_107_542_400), "2100-03-01 00:00:00 UTC");
        // The extremes do not panic or overflow.
        assert!(utc(i64::MAX).ends_with(" UTC"));
        assert!(utc(i64::MIN).ends_with(" UTC"));
    }

    #[test]
    fn escape_neutralises_each_special_character() {
        assert_eq!(escape("a|b", 100), "a\\|b");
        assert_eq!(escape("<img src=x>", 100), "&lt;img src=x&gt;");
        assert_eq!(escape("&lt;", 100), "&amp;lt;");
        assert_eq!(escape("[x](y)", 100), "\\[x\\]\\(y\\)");
        assert_eq!(
            escape("*a* _b_ `c` ~d~ $e$", 100),
            "\\*a\\* \\_b\\_ \\`c\\` \\~d\\~ \\$e\\$"
        );
        assert_eq!(escape("line\n# Resolved\r", 100), "line \\# Resolved ");
        assert_eq!(escape("back\\slash", 100), "back\\\\slash");
        assert_eq!(escape("see https://x.io", 100), "see https\\://x.io");
        assert_eq!(escape("WWW.x.io and a.b", 100), "WWW\\.x.io and a.b");
        assert_eq!(escape("ops@example.org", 100), "ops\\@example.org");
        assert_eq!(escape("a\u{202E}b\u{2028}c", 100), "a\u{FFFD}b c");
        assert_eq!(escape("12:30", 100), "12:30");
        assert_eq!(escape("chg-1", 100), "chg-1");
    }

    #[test]
    fn escape_clips_at_a_character_boundary() {
        assert_eq!(escape("abcdef", 3), "abc…");
        // "é" is 2 bytes: a cut at byte 2 would split it, so it falls back to 1.
        assert_eq!(escape("aé", 2), "a…");
        assert_eq!(escape("", 0), "");
    }

    fn honest_postmortem(bundle: &Bundle) -> Postmortem {
        let report = analyze(bundle, &[]);
        let service = report
            .services
            .first()
            .map_or_else(|| ServiceId::new("payment"), |s| s.service.clone());
        Postmortem {
            title: "t".to_owned(),
            claims: vec![Claim {
                text: format!("{} broke.", service.as_str()),
                check: Check::RootCause { service },
            }],
        }
    }

    #[test]
    fn without_a_postmortem_the_claims_section_says_so() {
        let bundle = sample_bundle();
        let report = analyze(&bundle, &[]);
        let md = to_markdown(&report, &bundle, None);
        assert!(md.starts_with("# Autopsy incident report\n"));
        assert!(md.contains("\n## Claims\n\nNo postmortem was attached"));
        for heading in [
            "## Summary",
            "## Impact",
            "## Timeline",
            "## Evidence",
            "## Limits",
        ] {
            assert!(md.contains(heading), "missing {heading}");
        }
    }

    #[test]
    fn with_a_postmortem_the_disclaimer_and_a_row_appear() {
        let bundle = sample_bundle();
        let report = analyze(&bundle, &[]);
        let pm = honest_postmortem(&bundle);
        let md = to_markdown(&report, &bundle, Some(&pm));
        assert!(md.contains(CLAIMS_DISCLAIMER));
        assert!(md.contains("| 1 | payment broke. | root\\_cause: service = payment |"));
    }

    #[test]
    fn excluded_changes_are_named_with_the_not_a_counterfactual_line() {
        let bundle = sample_bundle();
        let report = analyze(&bundle, &[ChangeId::new("chg-0")]);
        let md = to_markdown(&report, &bundle, None);
        assert!(md.contains("- Excluded by the reader: chg-0."));
        assert!(md.contains("it does not simulate"));
    }

    #[test]
    fn number_helpers() {
        assert_eq!(percent(Some(378)), "37.8%");
        assert_eq!(percent(None), "-");
        assert_eq!(points(233), "+23.3");
        assert_eq!(points(-395), "-39.5");
        assert_eq!(millis(Some(12_345)), "12.3 ms");
        assert_eq!(millis(Some(12_350)), "12.4 ms");
        // Saturates instead of overflowing.
        assert_eq!(millis(Some(u64::MAX)), "18446744073709551.6 ms");
        assert_eq!(lead_time(-5), "5 s after onset");
    }

    proptest! {
        /// M1: same inputs, same bytes.
        #[test]
        fn m1_deterministic(bundle in arb_bundle()) {
            let report = analyze(&bundle, &[]);
            let pm = honest_postmortem(&bundle);
            let first = to_markdown(&report, &bundle, Some(&pm));
            let second = to_markdown(&analyze(&bundle, &[]), &bundle, Some(&pm));
            prop_assert_eq!(first.len(), second.len());
            prop_assert!(first == second);
            prop_assert!(first.len() <= MAX_MARKDOWN_BYTES);
        }

        /// M4: escaped text has no line break, no raw angle bracket, and every
        /// special character is escaped by exactly one backslash.
        #[test]
        fn m4_escaped_text_is_inert(text in any::<String>()) {
            let escaped = escape(&text, 600);
            prop_assert!(!escaped.contains('\n') && !escaped.contains('\r'));
            prop_assert!(!escaped.contains('<') && !escaped.contains('>'));
            let chars: Vec<char> = escaped.chars().collect();
            let mut backslashes = 0_usize;
            for &c in &chars {
                if "`*_[]#|~$()!@".contains(c) {
                    prop_assert!(backslashes % 2 == 1, "unescaped {:?} in {:?}", c, escaped);
                }
                backslashes = if c == '\\' { backslashes + 1 } else { 0 };
            }
            // Never longer than 5 bytes per input byte, plus the clip mark.
            prop_assert!(escaped.len() <= 5 * text.len().min(600) + '…'.len_utf8());
        }
    }
}
