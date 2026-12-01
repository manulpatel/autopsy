//! Markdown export (spec 11): the golden file, the table-shape property for
//! hostile names (M2), and the worst-case size bound (M3).
//!
//! The golden file `golden/complex-outage.md` was written by the engine on
//! 2026-12-02 and reviewed by hand. Like the JSON golden files it is never
//! regenerated to make a test pass: a difference is either a bug or a
//! deliberate change that updates the file in its own commit.
#![allow(clippy::expect_used)]

use autopsy_core::analysis::{
    Confidence, FaultSite, Judgement, RankedChange, RevertEvidence, RevertStatus, ServiceReport,
    ServiceStatus, Signal, SiteSuspect, Step, Summary, UnrankedChange, UnrankedReason,
};
use autopsy_core::claims::{Check, Claim, Phase};
use autopsy_core::markdown::escape;
use autopsy_core::{
    analyze, decode, parse_postmortem, to_markdown, BucketTs, Bundle, ChangeEvent, ChangeId,
    ChangeKind, EdgeEntry, EdgeKey, ExemplarEntry, Postmortem, Report, SeriesEntry, ServiceId,
    TraceId, Window, MAX_MARKDOWN_BYTES,
};
use proptest::prelude::*;

const COMPLEX_BUNDLE: &[u8] = include_bytes!("../../../web/public/samples/complex-outage.autopsy");
const COMPLEX_HONEST: &[u8] =
    include_bytes!("../../../web/public/samples/complex-outage.honest.json");
const COMPLEX_GOLDEN: &str = include_str!("golden/complex-outage.md");

/// The headings `to_markdown` writes. No other line may start with `#`.
const HEADINGS: [&str; 8] = [
    "# Autopsy incident report",
    "## Summary",
    "## Impact",
    "## Timeline",
    "## Claims",
    "## Evidence",
    "## Limits",
    // Not written today; listed so a future section is a one-line change.
    "## Notes",
];

/// Unescaped `|` per row of each table `to_markdown` writes: columns + 1.
const TABLE_PIPES: [usize; 5] = [8, 6, 5, 7, 3];

#[test]
fn the_complex_outage_markdown_is_unchanged() {
    let bundle = decode(COMPLEX_BUNDLE).expect("the shipped sample decodes");
    let postmortem = parse_postmortem(COMPLEX_HONEST).expect("the shipped postmortem parses");
    let report = analyze(&bundle, &[]);
    let got = to_markdown(&report, &bundle, Some(&postmortem));
    if got != COMPLEX_GOLDEN {
        // Show the first differing line: a byte diff of 10 kB is unreadable.
        for (i, (g, want)) in got.lines().zip(COMPLEX_GOLDEN.lines()).enumerate() {
            assert_eq!(g, want, "line {} differs", i + 1);
        }
        assert_eq!(
            got.len(),
            COMPLEX_GOLDEN.len(),
            "same lines, different length"
        );
    }
}

/// Facts from the sample's design, so a mistaken golden file is noticed too.
#[test]
fn the_golden_markdown_says_what_the_sample_was_built_to_show() {
    assert!(COMPLEX_GOLDEN
        .contains("| currency | 2023-11-14 22:20:00 UTC | errors and latency | chg-5: "));
    assert!(COMPLEX_GOLDEN
        .contains("| shipping | 2023-11-14 22:21:40 UTC | errors and latency | chg-1: "));
    assert!(COMPLEX_GOLDEN
        .contains("- Tally: 6 supported, 0 contradicted, 0 unverifiable, 0 wording mismatches."));
    assert!(
        COMPLEX_GOLDEN.contains("The sentences below were written by an AI. They are not facts.")
    );
    assert!(COMPLEX_GOLDEN.contains("not proof of causation"));
    assert!(COMPLEX_GOLDEN.contains("It is not a counterfactual"));
    assert!(COMPLEX_GOLDEN.contains("Traces only"));
}

/// Count `c` characters that are not escaped (preceded by an even number of backslashes).
fn unescaped(text: &str, wanted: char) -> usize {
    let mut count = 0;
    let mut backslashes = 0_usize;
    for c in text.chars() {
        if c == wanted && backslashes.is_multiple_of(2) {
            count += 1;
        }
        backslashes = if c == '\\' { backslashes + 1 } else { 0 };
    }
    count
}

/// Every structural rule from spec 11 R3.5. Returns a description of the first breach.
fn structure_problem(md: &str) -> Option<String> {
    if md.contains('<') || md.contains('>') {
        return Some("raw < or >".to_owned());
    }
    for c in ['`', '[', ']', '*', '_'] {
        if unescaped(md, c) > 0 {
            return Some(format!("unescaped {c:?}"));
        }
    }
    let mut header_pipes: Option<usize> = None;
    for (i, row) in md.lines().enumerate() {
        if row.starts_with('#') && !HEADINGS.contains(&row) {
            return Some(format!(
                "line {} starts with # but is no heading: {row:?}",
                i + 1
            ));
        }
        if !row.starts_with('|') {
            header_pipes = None;
            continue;
        }
        let pipes = unescaped(row, '|');
        match header_pipes {
            None => {
                if !TABLE_PIPES.contains(&pipes) {
                    return Some(format!("table header with {pipes} pipes: {row:?}"));
                }
                header_pipes = Some(pipes);
            }
            Some(want) if want != pipes => {
                return Some(format!(
                    "row {} has {pipes} pipes, header {want}: {row:?}",
                    i + 1
                ));
            }
            Some(_) => {}
        }
    }
    None
}

/// The complex sample with `currency` renamed to `service`, and change
/// `chg-5` renamed to `id` with `description`. Returns `None` when the names
/// break a bundle rule (a duplicate, too long).
fn renamed_sample(service: &str, id: &str, description: &str) -> Option<Bundle> {
    let original = decode(COMPLEX_BUNDLE).expect("the shipped sample decodes");
    let rename = |s: &ServiceId| {
        if s.as_str() == "currency" {
            ServiceId::new(service)
        } else {
            s.clone()
        }
    };
    let series: Vec<SeriesEntry> = original
        .series()
        .iter()
        .map(|e| SeriesEntry {
            service: rename(&e.service),
            ..e.clone()
        })
        .collect();
    let edges: Vec<EdgeEntry> = original
        .edges()
        .iter()
        .map(|e| EdgeEntry {
            edge: EdgeKey {
                caller: rename(&e.edge.caller),
                callee: rename(&e.edge.callee),
            },
            ..e.clone()
        })
        .collect();
    let exemplars: Vec<ExemplarEntry> = original
        .exemplars()
        .iter()
        .map(|e| ExemplarEntry {
            service: rename(&e.service),
            ..e.clone()
        })
        .collect();
    let changes: Vec<ChangeEvent> = original
        .changes()
        .iter()
        .map(|c| {
            let mut c = c.clone();
            c.services = c.services.iter().map(rename).collect();
            if c.id.as_str() == "chg-5" {
                c.id = ChangeId::new(id);
                c.description = description.to_owned();
            }
            c
        })
        .collect();
    Bundle::new(original.window(), series, edges, changes, exemplars).ok()
}

/// Strings that are mostly Markdown syntax, plus fully arbitrary ones.
fn hostile(max_len: usize) -> impl Strategy<Value = String> {
    prop_oneof![
        proptest::string::string_regex("[a-z |`<>*_#&:/@.w~$!()\\[\\]\\\\\n\r\t-]{0,40}")
            .expect("valid regex"),
        any::<String>(),
    ]
    .prop_filter("fits the bundle cap", move |s| s.len() <= max_len)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// M2: hostile names and descriptions cannot change the document's structure.
    #[test]
    fn m2_hostile_text_keeps_every_table_row_intact(
        service in hostile(128),
        id in hostile(64),
        description in hostile(200),
    ) {
        let bundle = renamed_sample(&service, &id, &description);
        prop_assume!(bundle.is_some());
        let bundle = bundle.expect("checked above");
        let report = analyze(&bundle, &[]);
        let postmortem = Postmortem {
            title: format!("{service}\n# {description}"),
            claims: vec![
                Claim {
                    text: format!("{service} broke because of {id}: {description}"),
                    check: Check::SiteCause {
                        service: ServiceId::new(service.as_str()),
                        change_id: ChangeId::new(id.as_str()),
                    },
                },
                Claim {
                    text: description.clone(),
                    check: Check::ErrorRate {
                        service: ServiceId::new(service.as_str()),
                        phase: Phase::After,
                        per_mille: 378,
                        tolerance_per_mille: 20,
                    },
                },
            ],
        };
        let md = to_markdown(&report, &bundle, Some(&postmortem));
        let problem = structure_problem(&md);
        prop_assert!(problem.is_none(), "{:?}", problem);
        // The hostile name really reached the tables (the property is not vacuous).
        let escaped = escape(&service, 128);
        let row_start = format!("| {escaped} | fault site |");
        prop_assert!(md.contains(&row_start), "no impact row for {:?}", escaped);
        prop_assert!(md.len() <= MAX_MARKDOWN_BYTES);
    }
}

/// The checker itself notices a broken row (guards against a vacuous M2).
#[test]
fn the_structure_check_catches_a_raw_pipe_and_a_heading() {
    let bundle = decode(COMPLEX_BUNDLE).expect("decodes");
    let md = to_markdown(&analyze(&bundle, &[]), &bundle, None);
    assert_eq!(structure_problem(&md), None);
    let broken = md.replacen("| currency |", "| curr|ency |", 1);
    assert!(structure_problem(&broken).is_some());
    let heading = format!("{md}# Resolved\n");
    assert!(structure_problem(&heading).is_some());
    let html = format!("{md}<img src=x>\n");
    assert!(structure_problem(&html).is_some());
}

// ----- M3: the worst case -----

/// `n` bytes of `&`, the character that grows most (to `&amp;`), ending in a
/// unique number so names stay distinct.
fn worst(n: usize, unique: usize) -> String {
    let tail = format!("{unique}");
    let mut s = "&".repeat(n.saturating_sub(tail.len()));
    s.push_str(&tail);
    s
}

fn worst_summary() -> Summary {
    Summary {
        requests: u64::MAX,
        errors: u64::MAX,
        error_per_mille: Some(u64::MAX),
        p50_us: Some(u64::MAX),
        p95_us: Some(u64::MAX),
    }
}

fn worst_evidence() -> RevertEvidence {
    RevertEvidence {
        status: RevertStatus::NotRecovered,
        reverted_by: Some(ChangeId::new(worst(64, 0))),
        recovery_per_mille: Some(u64::MAX),
        before_per_mille: Some(u64::MAX),
        after_per_mille: Some(u64::MAX),
    }
}

/// Every cap of the bundle reached, every string at its byte cap in the
/// character that expands most, and far more report rows than any section shows.
#[test]
fn m3_the_worst_case_stays_below_the_bound() {
    let window = Window {
        start: BucketTs::from_unix_secs(0),
        end: BucketTs::from_unix_secs(28_800),
    };
    let changes: Vec<ChangeEvent> = (0..1_000)
        .map(|i| ChangeEvent {
            id: ChangeId::new(worst(64, i)),
            at_unix_secs: i64::try_from(i).expect("small"),
            services: (0..16)
                .map(|j| ServiceId::new(worst(128, i * 16 + j)))
                .collect(),
            kind: ChangeKind::Other,
            description: worst(200, i),
            reverts: None,
            source: None,
        })
        .collect();
    let bundle = Bundle::new(window, vec![], vec![], changes, vec![]).expect("valid worst case");
    let trace = TraceId::parse(&"f".repeat(32)).expect("valid id");
    let services: Vec<ServiceReport> = (0..2_000)
        .map(|i| ServiceReport {
            service: ServiceId::new(worst(128, i)),
            status: match i % 3 {
                0 => ServiceStatus::Anomalous,
                1 => ServiceStatus::Healthy,
                _ => ServiceStatus::NoBaseline,
            },
            signal: Some(Signal::Both),
            onset: Some(BucketTs::from_unix_secs(0)),
            is_root_candidate: i % 2 == 0,
            before: worst_summary(),
            after: worst_summary(),
            example_traces: vec![trace.clone(); 3],
        })
        .collect();
    let steps: Vec<Step> = (0..2_880)
        .map(|i| Step {
            at: BucketTs::from_unix_secs(i * 10),
            from_per_mille: u64::MAX,
            to_per_mille: u64::MAX,
            rise_per_mille: i64::MIN,
            explained_by: (0..16).map(|j| ChangeId::new(worst(64, j))).collect(),
        })
        .collect();
    let sites: Vec<FaultSite> = (0..16)
        .map(|i| FaultSite {
            service: ServiceId::new(worst(128, i)),
            onset: BucketTs::from_unix_secs(0),
            signal: Signal::Both,
            steps: steps.clone(),
            suspects: (0..20)
                .map(|j| SiteSuspect {
                    change: ChangeId::new(worst(64, j)),
                    description: worst(200, j),
                    at_unix_secs: i64::MIN,
                    seconds_before_onset: i64::MIN,
                    score: u32::MAX,
                    evidence: worst_evidence(),
                })
                .collect(),
        })
        .collect();
    let ranking: Vec<RankedChange> = (0..1_000)
        .map(|i| RankedChange {
            change: ChangeId::new(worst(64, i)),
            service: ServiceId::new(worst(128, i)),
            kind: ChangeKind::Other,
            description: worst(200, i),
            at_unix_secs: i64::MAX,
            seconds_before_onset: i64::MAX,
            score: u32::MAX,
            touches: vec![],
            explains: vec![],
            evidence: worst_evidence(),
        })
        .collect();
    let unranked: Vec<UnrankedChange> = (0..1_000)
        .map(|i| UnrankedChange {
            change: ChangeId::new(worst(64, i)),
            reason: UnrankedReason::Excluded,
        })
        .collect();
    let report = Report {
        window,
        incident_onset: Some(BucketTs::from_unix_secs(i64::MIN)),
        services,
        root_candidates: vec![],
        ranking,
        unranked,
        sites,
        judgement: Judgement {
            baseline_start: BucketTs::from_unix_secs(0),
            baseline_buckets: u32::MAX,
            warmup_skipped: u32::MAX,
            confidence: Confidence::Low,
        },
        notes: (0..500).map(|i| worst(5_000, i)).collect(),
    };
    // A hand-built postmortem may ignore the parser's caps; the export must not care.
    let postmortem = Postmortem {
        title: worst(5_000, 0),
        claims: (0..1_000)
            .map(|i| Claim {
                text: worst(5_000, i),
                check: Check::StepRise {
                    service: ServiceId::new(worst(5_000, i)),
                    change_id: ChangeId::new(worst(5_000, i)),
                    per_mille: u64::MAX,
                    tolerance_per_mille: u64::MAX,
                },
            })
            .collect(),
    };
    let md = to_markdown(&report, &bundle, Some(&postmortem));
    // Measured 2026-12-02: about 2.2 MB. Far above a real report (about 10 kB),
    // so this really is the case the caps exist for.
    assert!(
        md.len() > MAX_MARKDOWN_BYTES / 4,
        "the worst case is not worst"
    );
    assert!(
        md.len() <= MAX_MARKDOWN_BYTES,
        "worst case is {} bytes, bound {MAX_MARKDOWN_BYTES}",
        md.len()
    );
    assert_eq!(structure_problem(&md), None);
    // Every capped section said what it left out.
    for what in [
        "affected services",
        "timeline events",
        "claims",
        "services with traces",
        "notes",
    ] {
        assert!(
            md.contains(&format!("more {what} not shown")),
            "no cap line for {what}"
        );
    }
}
