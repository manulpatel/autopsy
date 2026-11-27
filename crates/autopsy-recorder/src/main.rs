//! autopsy-recorder: the local data plane and command-line tool.
//!
//! Today it can analyze a `.autopsy` file and check an AI-written postmortem
//! against it:
//!
//!   autopsy-recorder analyze incident.autopsy
//!   autopsy-recorder analyze incident.autopsy --postmortem pm.json
//!   autopsy-recorder analyze incident.autopsy --exclude chg-1,chg-2 --json
//!
//! (The OTLP receiver, aggregator and exporter arrive in later specs.)

use std::error::Error;

use autopsy_core::analysis::{Report, ServiceStatus};
use autopsy_core::claims::{ClaimResult, Status};
use autopsy_core::WordingStatus;
use autopsy_core::{analyze, check_postmortem, decode, parse_postmortem, ChangeId};

const USAGE: &str = "usage:\n  autopsy-recorder analyze FILE.autopsy [--postmortem FILE.json] [--exclude ID[,ID...]] [--json]";

struct Options {
    bundle_path: String,
    postmortem_path: Option<String>,
    excluded: Vec<ChangeId>,
    json: bool,
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    match args.next().as_deref() {
        Some("analyze") => {}
        Some("--help" | "-h") | None => return Err(USAGE.to_owned()),
        Some(other) => return Err(format!("unknown command: {other}\n{USAGE}")),
    }
    let mut bundle_path = None;
    let mut postmortem_path = None;
    let mut excluded = Vec::new();
    let mut json = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--postmortem" => {
                postmortem_path = Some(args.next().ok_or("--postmortem needs a file")?);
            }
            "--exclude" => {
                let list = args
                    .next()
                    .ok_or("--exclude needs a comma-separated list")?;
                excluded.extend(list.split(',').filter(|s| !s.is_empty()).map(ChangeId::new));
            }
            "--json" => json = true,
            flag if flag.starts_with("--") => return Err(format!("unknown flag: {flag}\n{USAGE}")),
            path => {
                if bundle_path.replace(path.to_owned()).is_some() {
                    return Err(format!("only one bundle file is allowed\n{USAGE}"));
                }
            }
        }
    }
    Ok(Options {
        bundle_path: bundle_path.ok_or_else(|| format!("missing FILE.autopsy\n{USAGE}"))?,
        postmortem_path,
        excluded,
        json,
    })
}

fn main() -> Result<(), Box<dyn Error>> {
    let options = parse_args(std::env::args().skip(1))?;

    let bundle = decode(&std::fs::read(&options.bundle_path)?)?;
    let report = analyze(&bundle, &options.excluded);
    let results = match &options.postmortem_path {
        Some(path) => {
            let postmortem = parse_postmortem(&std::fs::read(path)?)?;
            Some(check_postmortem(&report, &postmortem))
        }
        None => None,
    };

    if options.json {
        let out = serde_json::json!({ "report": report, "claims": results });
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        print_report(&report);
        if let Some(results) = &results {
            print_claims(results);
        }
    }
    Ok(())
}

fn percent(per_mille: Option<u64>) -> String {
    match per_mille {
        Some(pm) => format!("{}.{}%", pm / 10, pm % 10),
        None => "-".to_owned(),
    }
}

fn print_report(report: &Report) {
    match report.incident_onset {
        Some(onset) => println!("Incident onset: unix {}", onset.secs()),
        None => println!("No incident detected."),
    }
    let names: Vec<&str> = report.root_candidates.iter().map(|s| s.as_str()).collect();
    println!(
        "Root candidates: {}",
        if names.is_empty() {
            "-".to_owned()
        } else {
            names.join(", ")
        }
    );

    println!("\nSuspect changes (best first):");
    if report.ranking.is_empty() {
        println!("  (none)");
    }
    for (i, r) in report.ranking.iter().enumerate() {
        println!(
            "  {}. {:<7} score {:>4}/1000  on {:<12} {:>4}s before onset  {}",
            i + 1,
            r.change.as_str(),
            r.score,
            r.service.as_str(),
            r.seconds_before_onset,
            r.description
        );
    }
    if !report.sites.is_empty() {
        println!("\nFault sites (each service that broke on its own):");
        for site in &report.sites {
            println!(
                "  {:<14} onset unix {}  signal {:?}",
                site.service.as_str(),
                site.onset.secs(),
                site.signal
            );
            for step in &site.steps {
                let who: Vec<&str> = step.explained_by.iter().map(|c| c.as_str()).collect();
                println!(
                    "      step at unix {}: {} -> {} per mille ({:+}), explained by {}",
                    step.at.secs(),
                    step.from_per_mille,
                    step.to_per_mille,
                    step.rise_per_mille,
                    if who.is_empty() {
                        "nothing".to_owned()
                    } else {
                        who.join(", ")
                    }
                );
            }
            for s in &site.suspects {
                let revert = match (&s.evidence.reverted_by, s.evidence.recovery_per_mille) {
                    (Some(by), Some(r)) => format!(
                        "  [undone by {}: {:?}, recovery {}.{}%]",
                        by.as_str(),
                        s.evidence.status,
                        r / 10,
                        r % 10
                    ),
                    (Some(by), None) => {
                        format!("  [undone by {}: {:?}]", by.as_str(), s.evidence.status)
                    }
                    _ => String::new(),
                };
                println!(
                    "      {:<7} score {:>4}/1000  {:>4}s before its onset  {}{}",
                    s.change.as_str(),
                    s.score,
                    s.seconds_before_onset,
                    s.description,
                    revert
                );
            }
        }
    }
    if !report.unranked.is_empty() {
        println!("\nNot suspects:");
        for u in &report.unranked {
            println!("  {:<7} {:?}", u.change.as_str(), u.reason);
        }
    }

    println!("\nServices:");
    println!(
        "  {:<16} {:<10} {:>9} -> {:<9}",
        "service", "status", "before", "after"
    );
    for s in &report.services {
        let status = match s.status {
            ServiceStatus::Anomalous if s.is_root_candidate => "ROOT",
            ServiceStatus::Anomalous => "victim",
            ServiceStatus::Healthy => "healthy",
            ServiceStatus::NoBaseline => "no data",
        };
        println!(
            "  {:<16} {:<10} {:>9} -> {:<9}",
            s.service.as_str(),
            status,
            percent(s.before.error_per_mille),
            percent(s.after.error_per_mille)
        );
    }
    for note in &report.notes {
        println!("\nnote: {note}");
    }
}

fn print_claims(results: &[ClaimResult]) {
    println!("\nPostmortem claims:");
    for r in results {
        let tag = match r.status {
            Status::Supported => "SUPPORTED   ",
            Status::Contradicted => "CONTRADICTED",
            Status::Unverifiable => "UNVERIFIABLE",
        };
        println!("  [{tag}] {}\n               {}", r.text, r.detail);
        // Only mismatches are worth a line; "matches" and "not checked" stay quiet.
        if r.wording.status == WordingStatus::Mismatch {
            println!("               WORDING MISMATCH: {}", r.wording.detail);
        }
    }
    let mismatches = results
        .iter()
        .filter(|r| r.wording.status == WordingStatus::Mismatch)
        .count();
    let count = |wanted: Status| results.iter().filter(|r| r.status == wanted).count();
    println!(
        "\n  {} supported, {} contradicted, {} unverifiable, {} wording mismatches",
        count(Status::Supported),
        count(Status::Contradicted),
        count(Status::Unverifiable),
        mismatches
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> impl Iterator<Item = String> {
        list.iter()
            .map(|s| (*s).to_owned())
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn parses_a_full_command_line() {
        let o = parse_args(args(&[
            "analyze",
            "a.autopsy",
            "--postmortem",
            "p.json",
            "--exclude",
            "chg-1,chg-2",
            "--json",
        ]))
        .expect("valid");
        assert_eq!(o.bundle_path, "a.autopsy");
        assert_eq!(o.postmortem_path.as_deref(), Some("p.json"));
        assert_eq!(o.excluded.len(), 2);
        assert!(o.json);
    }

    #[test]
    fn rejects_bad_command_lines() {
        assert!(parse_args(args(&[])).is_err());
        assert!(parse_args(args(&["explode"])).is_err());
        assert!(parse_args(args(&["analyze"])).is_err()); // no file
        assert!(parse_args(args(&["analyze", "a", "b"])).is_err()); // two files
        assert!(parse_args(args(&["analyze", "a", "--bogus"])).is_err());
        assert!(parse_args(args(&["analyze", "a", "--postmortem"])).is_err());
    }
}
