//! Write a fake incident to a `.autopsy` file, or print its JSON.
//!
//! cargo run -p autopsy-core --features synth --example synth -- --seed 7 --out synthetic.autopsy
//! cargo run -p autopsy-core --features synth --example synth -- --seed 7 --json | head -40
//!
//! This is a separate program, not part of the library, so the library itself
//! never touches the filesystem (and still compiles for WebAssembly).

use std::error::Error;

use autopsy_core::claims::{Check, Claim, Phase, Postmortem};
use autopsy_core::synth::{generate, SynthConfig, SynthIncident};
use autopsy_core::{analyze, ServiceId};

const USAGE: &str = "usage: synth [--seed N] [--services 3..12] [--buckets 30..360]\n\
                     \x20            [--fault-bucket N] [--requests 20..2000]\n\
                     \x20            [--out FILE] [--json]\n\
                     \x20            [--postmortem FILE [--tampered]]\n\
                     --postmortem writes a TEMPLATED sample postmortem (not AI-written):\n\
                     all claims true, or with --tampered, some deliberately false.";

/// A sample postmortem built from the answer key and the engine's own numbers.
/// With `tampered`, three claims are made false on purpose, to show that the
/// checker catches them.
fn sample_postmortem(incident: &SynthIncident, tampered: bool) -> Result<Postmortem, String> {
    let report = analyze(&incident.bundle, &[]);
    let root = incident.truth.root_service.clone();
    let entry = report.service(&root).ok_or("root service missing")?;
    let before = entry.before.error_per_mille.ok_or("no traffic before")?;
    let after = entry.after.error_per_mille.ok_or("no traffic after")?;
    let onset = incident.truth.onset.secs();
    let name = root.as_str().to_owned();

    // The decoy: a change on another service that landed just before the onset.
    let decoy = incident
        .bundle
        .changes()
        .iter()
        .filter(|c| c.id != incident.truth.change_id)
        .max_by_key(|c| c.at_unix_secs.min(onset))
        .map(|c| c.id.clone())
        .ok_or("no decoy change")?;

    let claim = |text: String, check: Check| Claim { text, check };
    let claims = if tampered {
        vec![
            claim(
                "The gateway is the root cause.".to_owned(),
                Check::RootCause {
                    service: ServiceId::new("gateway"),
                },
            ),
            claim(
                format!(
                    "{} made it fail: {} was deployed just before.",
                    decoy.as_str(),
                    decoy.as_str()
                ),
                Check::TopChange { change_id: decoy },
            ),
            claim(
                format!("{name} failed on 80% of requests after the incident began."),
                Check::ErrorRate {
                    service: root.clone(),
                    phase: Phase::After,
                    per_mille: 800,
                    tolerance_per_mille: 20,
                },
            ),
            // One true claim stays, so the page shows a mix.
            claim(
                format!("{name} started failing around unix time {onset}."),
                Check::Onset {
                    service: root,
                    at_unix_secs: onset,
                    tolerance_secs: 10,
                },
            ),
        ]
    } else {
        vec![
            claim(
                format!("The incident started in {name}, not in its callers."),
                Check::RootCause {
                    service: root.clone(),
                },
            ),
            claim(
                format!(
                    "The most likely cause is {}.",
                    incident.truth.change_id.as_str()
                ),
                Check::TopChange {
                    change_id: incident.truth.change_id.clone(),
                },
            ),
            claim(
                format!(
                    "{name} error rate rose from {} to {} per mille.",
                    before, after
                ),
                Check::ErrorRate {
                    service: root.clone(),
                    phase: Phase::After,
                    per_mille: after,
                    tolerance_per_mille: 20,
                },
            ),
            claim(
                format!("{name} was healthy before: about {before} per mille errors."),
                Check::ErrorRate {
                    service: root.clone(),
                    phase: Phase::Before,
                    per_mille: before,
                    tolerance_per_mille: 20,
                },
            ),
            claim(
                format!("{name} started failing around unix time {onset}."),
                Check::Onset {
                    service: root,
                    at_unix_secs: onset,
                    tolerance_secs: 10,
                },
            ),
        ]
    };
    let title = if tampered {
        "SAMPLE (templated, not AI): a postmortem with false claims"
    } else {
        "SAMPLE (templated, not AI): a postmortem with true claims"
    };
    Ok(Postmortem {
        title: title.to_owned(),
        claims,
    })
}

/// The value after a flag, or an error message naming the flag.
fn value(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    args.next().ok_or_else(|| format!("{flag} needs a value"))
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut cfg = SynthConfig::default();
    let mut out = String::from("synthetic.autopsy");
    let mut print_json = false;
    let mut postmortem_path: Option<String> = None;
    let mut tampered = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--seed" => cfg.seed = value(&mut args, "--seed")?.parse()?,
            "--services" => cfg.services = value(&mut args, "--services")?.parse()?,
            "--buckets" => cfg.buckets = value(&mut args, "--buckets")?.parse()?,
            "--fault-bucket" => cfg.fault_bucket = value(&mut args, "--fault-bucket")?.parse()?,
            "--requests" => cfg.requests_per_bucket = value(&mut args, "--requests")?.parse()?,
            "--out" => out = value(&mut args, "--out")?,
            "--json" => print_json = true,
            "--postmortem" => postmortem_path = Some(value(&mut args, "--postmortem")?),
            "--tampered" => tampered = true,
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            other => return Err(format!("unknown argument: {other}\n{USAGE}").into()),
        }
    }

    let incident = generate(&cfg)?;

    // With --json, print only the JSON so it can be piped.
    if print_json {
        println!("{}", incident.bundle.to_json_pretty()?);
        return Ok(());
    }

    let bytes = incident.bundle.encode()?;
    std::fs::write(&out, &bytes)?;
    if let Some(path) = &postmortem_path {
        let postmortem = sample_postmortem(&incident, tampered)?;
        std::fs::write(path, serde_json::to_string_pretty(&postmortem)?)?;
        println!("wrote sample postmortem {path} (tampered: {tampered})");
    }

    let truth = &incident.truth;
    println!("seed:            {}", cfg.seed);
    println!("root service:    {}", truth.root_service.as_str());
    println!("true change:     {}", truth.change_id.as_str());
    println!("onset (unix s):  {}", truth.onset.secs());
    println!(
        "entries:         {} series, {} edges, {} changes, {} exemplars",
        incident.bundle.series().len(),
        incident.bundle.edges().len(),
        incident.bundle.changes().len(),
        incident.bundle.exemplars().len()
    );
    println!("wrote {} ({} bytes compressed)", out, bytes.len());
    Ok(())
}
