//! Write a fake incident to a `.autopsy` file, or print its JSON.
//!
//! cargo run -p autopsy-core --features synth --example synth -- --seed 7 --out synthetic.autopsy
//! cargo run -p autopsy-core --features synth --example synth -- --seed 7 --json | head -40
//!
//! This is a separate program, not part of the library, so the library itself
//! never touches the filesystem (and still compiles for WebAssembly).

use std::error::Error;

use autopsy_core::claims::{Check, Claim, Phase, Postmortem};
use autopsy_core::synth::{generate, Scenario, SynthConfig, SynthIncident};
use autopsy_core::{analyze, ChangeId, ServiceId};

const USAGE: &str = "usage: synth [--seed N] [--services 3..12] [--buckets 30..360]\n\
                     \x20            [--fault-bucket N] [--requests 20..2000]\n\
                     \x20            [--scenario single|two-sites|stepwise|shared-change|reverted-full|reverted-partial|complex] [--noise 0..1000]\n\
                     \x20            [--out FILE] [--json]\n\
                     \x20            [--postmortem FILE [--tampered | --wording-lie]]\n\
                     --postmortem writes a TEMPLATED sample postmortem (not AI-written):\n\
                     all claims true; or with --tampered, some checks deliberately false;\n\
                     or with --wording-lie, every check right but every sentence wrong.\n\
                     The postmortem describes the first site only, except for the complex scenario,\n\
                     which gets a two-site postmortem.";

/// Which sample postmortem to write.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Every check and every sentence is true.
    Honest,
    /// Some checks are false: the engine marks them contradicted.
    Tampered,
    /// Every check is true but the sentences say something else: the engine
    /// marks them supported, with a wording mismatch.
    WordingLie,
}

/// 310 -> "31.0%".
fn pct(per_mille: u64) -> String {
    format!("{}.{}%", per_mille / 10, per_mille % 10)
}

/// Unix seconds -> "HH:MM:SS" (UTC), the way the viewer shows times.
fn clock(unix_secs: i64) -> String {
    let s = unix_secs.rem_euclid(86_400);
    format!("{:02}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
}

/// A sample postmortem built from the answer key and the engine's own numbers.
fn sample_postmortem(incident: &SynthIncident, mode: Mode) -> Result<Postmortem, String> {
    let report = analyze(&incident.bundle, &[]);
    let root = incident.truth.root_service.clone();
    let entry = report.service(&root).ok_or("root service missing")?;
    let before = entry.before.error_per_mille.ok_or("no traffic before")?;
    let after = entry.after.error_per_mille.ok_or("no traffic after")?;
    let onset = incident.truth.onset.secs();
    let name = root.as_str().to_owned();

    // The decoy: a change on another service that landed just before the onset.
    let decoy: ChangeId = incident
        .bundle
        .changes()
        .iter()
        .filter(|c| c.id != incident.truth.change_id)
        .max_by_key(|c| c.at_unix_secs.min(onset))
        .map(|c| c.id.clone())
        .ok_or("no decoy change")?;

    let claim = |text: String, check: Check| Claim { text, check };
    let root_check = Check::RootCause {
        service: root.clone(),
    };
    let top_check = Check::TopChange {
        change_id: incident.truth.change_id.clone(),
    };
    let after_check = Check::ErrorRate {
        service: root.clone(),
        phase: Phase::After,
        per_mille: after,
        tolerance_per_mille: 20,
    };
    let before_check = Check::ErrorRate {
        service: root.clone(),
        phase: Phase::Before,
        per_mille: before,
        tolerance_per_mille: 20,
    };
    let onset_check = Check::Onset {
        service: root.clone(),
        at_unix_secs: onset,
        tolerance_secs: 10,
    };

    let claims = match mode {
        Mode::Honest => vec![
            claim(
                format!("The incident started in {name}, not in its callers."),
                root_check,
            ),
            claim(
                format!(
                    "The most likely cause is {}.",
                    incident.truth.change_id.as_str()
                ),
                top_check,
            ),
            claim(
                format!(
                    "{name} error rate rose from {} to {}.",
                    pct(before),
                    pct(after)
                ),
                after_check,
            ),
            claim(
                format!("{name} was healthy before: about {} errors.", pct(before)),
                before_check,
            ),
            claim(
                format!("{name} started failing around {} UTC.", clock(onset)),
                onset_check,
            ),
        ],
        Mode::Tampered => vec![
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
                format!("{name} failed on 80.0% of requests after the incident began."),
                Check::ErrorRate {
                    service: root.clone(),
                    phase: Phase::After,
                    per_mille: 800,
                    tolerance_per_mille: 20,
                },
            ),
            // One true claim stays, so the page shows a mix.
            claim(
                format!("{name} started failing around {} UTC.", clock(onset)),
                onset_check,
            ),
        ],
        Mode::WordingLie => {
            // Same right checks as Honest. Each sentence is moved far from
            // its check: another service, another change, another number,
            // another time.
            let far_after = if after >= 500 {
                after - 400
            } else {
                after + 400
            };
            let far_before = before + 250;
            vec![
                claim("The gateway is where it all began.".to_owned(), root_check),
                claim(
                    format!("{} is the most likely cause.", decoy.as_str()),
                    top_check,
                ),
                claim(
                    format!("{name} failed on {} of requests.", pct(far_after)),
                    after_check,
                ),
                claim(
                    format!("{name} already had {} errors before.", pct(far_before)),
                    before_check,
                ),
                claim(
                    format!("{name} started failing around {} UTC.", clock(onset + 1000)),
                    onset_check,
                ),
            ]
        }
    };
    let title = match mode {
        Mode::Honest => "SAMPLE (templated, not AI): a postmortem with true claims",
        Mode::Tampered => "SAMPLE (templated, not AI): a postmortem with false claims",
        Mode::WordingLie => "SAMPLE (templated, not AI): right checks, wrong sentences",
    };
    Ok(Postmortem {
        title: title.to_owned(),
        claims,
    })
}

/// The sample postmortem for the `complex` scenario: it speaks about BOTH
/// sites, using the multi-site claim kinds. `sites[0]` is the two-stage site,
/// `sites[1]` the one whose cause was reverted.
fn complex_postmortem(incident: &SynthIncident, mode: Mode) -> Result<Postmortem, String> {
    let [staged, reverted] = incident.truth.sites.as_slice() else {
        return Err("the complex scenario has exactly two sites".to_owned());
    };
    let staged_name = staged.service.as_str().to_owned();
    let reverted_name = reverted.service.as_str().to_owned();
    let staged_second = staged.steps.get(1).ok_or("no second stage")?;
    let staged_first = staged.steps.first().ok_or("no first stage")?;
    let cause = reverted
        .steps
        .first()
        .ok_or("no cause of the second site")?;
    let revert = reverted.steps.get(1).ok_or("no revert")?;
    let tolerance = 100;

    // A change that is no true cause, for the false and misleading versions.
    let true_ids: Vec<&ChangeId> = incident
        .truth
        .sites
        .iter()
        .flat_map(|site| site.steps.iter().map(|step| &step.change))
        .collect();
    let decoy: ChangeId = incident
        .bundle
        .changes()
        .iter()
        .find(|c| !true_ids.contains(&&c.id))
        .map(|c| c.id.clone())
        .ok_or("no decoy change")?;

    let claim = |text: String, check: Check| Claim { text, check };
    let pm = |v: i64| pct(u64::try_from(v).unwrap_or(0));
    let site_a = Check::FaultSite {
        service: staged.service.clone(),
    };
    let site_b = Check::FaultSite {
        service: reverted.service.clone(),
    };
    let cause_a = Check::SiteCause {
        service: staged.service.clone(),
        change_id: staged_first.change.clone(),
    };
    let cause_b = Check::SiteCause {
        service: reverted.service.clone(),
        change_id: cause.change.clone(),
    };
    let rise_a = Check::StepRise {
        service: staged.service.clone(),
        change_id: staged_second.change.clone(),
        per_mille: u64::try_from(staged_second.rise_pm).unwrap_or(0),
        tolerance_per_mille: tolerance,
    };
    let recovered = Check::RecoveredAfterRevert {
        change_id: cause.change.clone(),
    };
    let (cause_a_id, cause_b_id) = (staged_first.change.as_str(), cause.change.as_str());

    let claims = match mode {
        Mode::Honest => vec![
            claim(format!("{staged_name} failed on its own."), site_a),
            claim(format!("{reverted_name} also failed on its own."), site_b),
            claim(
                format!("{cause_a_id} is the most likely cause of the {staged_name} failure."),
                cause_a,
            ),
            claim(
                format!("{cause_b_id} is the most likely cause of the {reverted_name} failure."),
                cause_b,
            ),
            claim(
                format!(
                    "{staged_name} got worse in a second stage: its error rate rose by about {} after {}.",
                    pm(staged_second.rise_pm),
                    staged_second.change.as_str()
                ),
                rise_a,
            ),
            claim(
                format!(
                    "{reverted_name} recovered after {cause_b_id} was rolled back by {}.",
                    revert.change.as_str()
                ),
                recovered,
            ),
        ],
        Mode::Tampered => vec![
            claim(
                "The gateway failed on its own.".to_owned(),
                Check::FaultSite {
                    service: ServiceId::new("gateway"),
                },
            ),
            claim(format!("{reverted_name} also failed on its own."), site_b),
            claim(
                format!(
                    "{} is the most likely cause of the {reverted_name} failure.",
                    decoy.as_str()
                ),
                Check::SiteCause {
                    service: reverted.service.clone(),
                    change_id: decoy,
                },
            ),
            claim(
                format!(
                    "{staged_name} got worse in a second stage: its error rate rose by about 70.0% after {}.",
                    staged_second.change.as_str()
                ),
                Check::StepRise {
                    service: staged.service.clone(),
                    change_id: staged_second.change.clone(),
                    per_mille: 700,
                    tolerance_per_mille: tolerance,
                },
            ),
            claim(
                format!("{staged_name} recovered after {cause_a_id} was rolled back."),
                Check::RecoveredAfterRevert {
                    change_id: staged_first.change.clone(),
                },
            ),
        ],
        Mode::WordingLie => vec![
            claim("The gateway failed on its own.".to_owned(), site_a),
            claim(format!("{staged_name} also failed on its own."), site_b),
            claim(
                format!("{} is the most likely cause of the {staged_name} failure.", decoy.as_str()),
                cause_a,
            ),
            claim(
                format!("{cause_a_id} is the most likely cause of the {reverted_name} failure."),
                cause_b,
            ),
            claim(
                format!(
                    "{staged_name} got worse in a second stage: its error rate rose by about 70.0% after {}.",
                    staged_second.change.as_str()
                ),
                rise_a,
            ),
            claim(
                format!("{reverted_name} recovered after {cause_a_id} was rolled back."),
                recovered,
            ),
        ],
    };
    let title = match mode {
        Mode::Honest => "SAMPLE (templated, not AI): a postmortem with true claims",
        Mode::Tampered => "SAMPLE (templated, not AI): a postmortem with false claims",
        Mode::WordingLie => "SAMPLE (templated, not AI): right checks, wrong sentences",
    };
    Ok(Postmortem {
        title: title.to_owned(),
        claims,
    })
}

fn parse_scenario(name: &str) -> Result<Scenario, String> {
    match name {
        "single" => Ok(Scenario::Single),
        "two-sites" => Ok(Scenario::TwoSites),
        "stepwise" => Ok(Scenario::Stepwise),
        "shared-change" => Ok(Scenario::SharedChange),
        "reverted-full" => Ok(Scenario::RevertedFull),
        "reverted-partial" => Ok(Scenario::RevertedPartial),
        "complex" => Ok(Scenario::Complex),
        other => Err(format!("unknown scenario: {other}\n{USAGE}")),
    }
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
    let mut mode = Mode::Honest;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--seed" => cfg.seed = value(&mut args, "--seed")?.parse()?,
            "--services" => cfg.services = value(&mut args, "--services")?.parse()?,
            "--buckets" => cfg.buckets = value(&mut args, "--buckets")?.parse()?,
            "--fault-bucket" => cfg.fault_bucket = value(&mut args, "--fault-bucket")?.parse()?,
            "--requests" => cfg.requests_per_bucket = value(&mut args, "--requests")?.parse()?,
            "--scenario" => cfg.scenario = parse_scenario(&value(&mut args, "--scenario")?)?,
            "--noise" => cfg.noise_pm = value(&mut args, "--noise")?.parse()?,
            "--out" => out = value(&mut args, "--out")?,
            "--json" => print_json = true,
            "--postmortem" => postmortem_path = Some(value(&mut args, "--postmortem")?),
            "--tampered" | "--wording-lie" => {
                if mode != Mode::Honest {
                    return Err(
                        format!("use only one of --tampered and --wording-lie\n{USAGE}").into(),
                    );
                }
                mode = if arg == "--tampered" {
                    Mode::Tampered
                } else {
                    Mode::WordingLie
                };
            }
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
        let postmortem = if cfg.scenario == Scenario::Complex {
            complex_postmortem(&incident, mode)?
        } else {
            sample_postmortem(&incident, mode)?
        };
        std::fs::write(path, serde_json::to_string_pretty(&postmortem)?)?;
        println!("wrote sample postmortem {path}");
    }

    let truth = &incident.truth;
    println!("seed:            {}", cfg.seed);
    println!("root service:    {}", truth.root_service.as_str());
    println!("true change:     {}", truth.change_id.as_str());
    println!("onset (unix s):  {}", truth.onset.secs());
    for site in &truth.sites {
        let steps: Vec<String> = site
            .steps
            .iter()
            .map(|s| format!("+{} at {} by {}", s.rise_pm, s.at.secs(), s.change.as_str()))
            .collect();
        println!("site {:<14} {}", site.service.as_str(), steps.join(", "));
    }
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
