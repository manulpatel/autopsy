//! autopsy-recorder: the local data plane and command-line tool.
//!
//!   autopsy-recorder record [--listen ADDR] [--out FILE] [--queue N] [--retain-buckets N]
//!   autopsy-recorder analyze incident.autopsy
//!   autopsy-recorder analyze incident.autopsy --postmortem pm.json
//!   autopsy-recorder analyze incident.autopsy --exclude chg-1,chg-2 --json
//!   autopsy-recorder analyze incident.autopsy --markdown > incident.md
//!
//! `record` listens for OTLP/HTTP traces, takes change events on
//! `POST /changes`, and on Ctrl-C writes a `.autopsy` bundle. `analyze` reads
//! a bundle and checks an AI-written postmortem against it; `--markdown` prints
//! the same report as a Markdown document (spec 11).
use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use autopsy_core::analysis::{Report, ServiceStatus};
use autopsy_core::claims::{ClaimResult, Status};
use autopsy_core::WordingStatus;
use autopsy_core::{analyze, check_postmortem, decode, parse_postmortem, to_markdown, ChangeId};
use autopsy_recorder::config::{Config, Limits, DEFAULT_LISTEN};
use autopsy_recorder::export::write_bundle;
use autopsy_recorder::flags::{parse_service_map, FlagWatcher};
use autopsy_recorder::server::{
    read_flag_file, router, run_flag_watcher, spawn_recorder, system_clock, WatchConfig,
};

/// Most snapshot files one run may write (spec 08, SNAP-5). A webhook that fires in a
/// loop must not fill the disk: each file is small, but the count is bounded.
const MAX_SNAPSHOTS: usize = 50;

const USAGE: &str = "usage:\n  autopsy-recorder mcp --bundle FILE.autopsy      (an AI agent talks to it over stdin/stdout)\n  autopsy-recorder attach FILE.autopsy POSTMORTEM.json [--out FILE]   (store a postmortem inside the bundle)\n  autopsy-recorder record [--listen ADDR] [--out FILE] [--queue N] [--retain-buckets N] [--flags FILE [--flag-services FILE]]\n  autopsy-recorder analyze FILE.autopsy [--postmortem FILE.json] [--exclude ID[,ID...]] [--json | --markdown]\n      (--markdown: the incident as a Markdown postmortem, with the claims of --postmortem or of the one stored in the bundle)";

struct Options {
    bundle_path: String,
    postmortem_path: Option<String>,
    excluded: Vec<ChangeId>,
    json: bool,
    /// Print the report as Markdown (spec 11) instead of plain text.
    markdown: bool,
}

enum Command {
    Analyze(Options),
    Record(Config),
    /// Serve a bundle to an AI agent over stdio (MCP).
    Mcp {
        bundle_path: String,
    },
    /// Store a postmortem inside a bundle (spec 08, R7).
    Attach {
        bundle_path: String,
        postmortem_path: String,
        out: Option<String>,
    },
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Command, String> {
    match args.next().as_deref() {
        Some("analyze") => parse_analyze(args).map(Command::Analyze),
        Some("record") => parse_record(args).map(Command::Record),
        Some("mcp") => parse_mcp(args),
        Some("attach") => parse_attach(args),
        Some("--help" | "-h") | None => Err(USAGE.to_owned()),
        Some(other) => Err(format!("unknown command: {other}\n{USAGE}")),
    }
}

fn parse_record(mut args: impl Iterator<Item = String>) -> Result<Config, String> {
    let mut listen = DEFAULT_LISTEN.to_owned();
    let mut out = "incident.autopsy".to_owned();
    let mut limits = Limits::default();
    let mut flags = None;
    let mut flag_services = None;
    while let Some(arg) = args.next() {
        let mut value = |flag: &str| args.next().ok_or(format!("{flag} needs a value"));
        match arg.as_str() {
            "--listen" => listen = value("--listen")?,
            "--out" => out = value("--out")?,
            "--flags" => flags = Some(PathBuf::from(value("--flags")?)),
            "--flag-services" => flag_services = Some(PathBuf::from(value("--flag-services")?)),
            "--queue" => {
                limits.queue_capacity = value("--queue")?
                    .parse()
                    .map_err(|_| "--queue needs a whole number".to_owned())?;
            }
            "--retain-buckets" => {
                limits.retained_buckets = value("--retain-buckets")?
                    .parse()
                    .map_err(|_| "--retain-buckets needs a whole number".to_owned())?;
            }
            other => return Err(format!("unknown argument: {other}\n{USAGE}")),
        }
    }
    let listen: SocketAddr = listen
        .parse()
        .map_err(|_| format!("--listen needs an address like 127.0.0.1:4318, got {listen}"))?;
    limits.validate().map_err(|e| e.to_string())?;
    if flag_services.is_some() && flags.is_none() {
        return Err(format!(
            "--flag-services only makes sense with --flags\n{USAGE}"
        ));
    }
    Ok(Config {
        listen,
        out: PathBuf::from(out),
        limits,
        flags,
        flag_services,
    })
}

fn parse_mcp(mut args: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut bundle_path = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--bundle" => bundle_path = Some(args.next().ok_or("--bundle needs a file")?),
            other => return Err(format!("unknown argument: {other}\n{USAGE}")),
        }
    }
    Ok(Command::Mcp {
        bundle_path: bundle_path
            .ok_or_else(|| format!("mcp needs --bundle FILE.autopsy\n{USAGE}"))?,
    })
}

fn parse_attach(mut args: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut files = Vec::new();
    let mut out = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--out" => out = Some(args.next().ok_or("--out needs a file")?),
            flag if flag.starts_with("--") => return Err(format!("unknown flag: {flag}\n{USAGE}")),
            path => files.push(path.to_owned()),
        }
    }
    let [bundle_path, postmortem_path] = <[String; 2]>::try_from(files)
        .map_err(|_| format!("attach needs exactly two files\n{USAGE}"))?;
    Ok(Command::Attach {
        bundle_path,
        postmortem_path,
        out,
    })
}

fn parse_analyze(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut bundle_path = None;
    let mut postmortem_path = None;
    let mut excluded = Vec::new();
    let mut json = false;
    let mut markdown = false;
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
            "--markdown" => markdown = true,
            flag if flag.starts_with("--") => return Err(format!("unknown flag: {flag}\n{USAGE}")),
            path => {
                if bundle_path.replace(path.to_owned()).is_some() {
                    return Err(format!("only one bundle file is allowed\n{USAGE}"));
                }
            }
        }
    }
    if json && markdown {
        return Err(format!("choose one of --json and --markdown\n{USAGE}"));
    }
    Ok(Options {
        bundle_path: bundle_path.ok_or_else(|| format!("missing FILE.autopsy\n{USAGE}"))?,
        postmortem_path,
        excluded,
        json,
        markdown,
    })
}

#[tokio::main]
async fn main() -> Result<()> {
    match parse_args(std::env::args().skip(1)) {
        Ok(Command::Analyze(options)) => run_analyze(&options),
        Ok(Command::Record(config)) => run_record(config).await,
        Ok(Command::Mcp { bundle_path }) => run_mcp(&bundle_path).await,
        Ok(Command::Attach {
            bundle_path,
            postmortem_path,
            out,
        }) => run_attach(&bundle_path, &postmortem_path, out.as_deref()),
        Err(message) => bail!("{message}"),
    }
}

fn run_analyze(options: &Options) -> Result<()> {
    let bundle = decode(&std::fs::read(&options.bundle_path)?)?;
    let report = analyze(&bundle, &options.excluded);
    if options.markdown {
        // A postmortem file wins over the one stored in the bundle, as below.
        let given = match &options.postmortem_path {
            Some(path) => Some(parse_postmortem(&std::fs::read(path)?)?),
            None => None,
        };
        let postmortem = given.as_ref().or_else(|| bundle.postmortem());
        // `print!`, not `println!`: the text already ends with a newline.
        print!("{}", to_markdown(&report, &bundle, postmortem));
        return Ok(());
    }
    let results = match &options.postmortem_path {
        Some(path) => {
            let postmortem = parse_postmortem(&std::fs::read(path)?)?;
            Some(check_postmortem(&report, &postmortem))
        }
        // No file given: check the one stored inside the bundle, if there is one.
        None => bundle
            .postmortem()
            .map(|postmortem| check_postmortem(&report, postmortem)),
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

/// Put a postmortem inside a bundle. The postmortem is validated with the same rules as a
/// postmortem file. The file is written to a temporary name and renamed, so a failure
/// cannot leave a half-written bundle behind.
fn run_attach(bundle_path: &str, postmortem_path: &str, out: Option<&str>) -> Result<()> {
    let bundle = decode(
        &std::fs::read(bundle_path).with_context(|| format!("could not read {bundle_path}"))?,
    )?;
    let postmortem = parse_postmortem(
        &std::fs::read(postmortem_path)
            .with_context(|| format!("could not read {postmortem_path}"))?,
    )?;
    let claims = postmortem.claims.len();
    let bytes = bundle.with_postmortem(postmortem)?.encode()?;
    let target = out.unwrap_or(bundle_path);
    let temp = format!("{target}.tmp");
    std::fs::write(&temp, bytes).with_context(|| format!("could not write {temp}"))?;
    std::fs::rename(&temp, target).with_context(|| format!("could not replace {target}"))?;
    eprintln!("attached {claims} claims to {target}");
    Ok(())
}

/// Serve a bundle to an AI agent over stdio. Stdout carries ONLY protocol messages;
/// everything we want to say goes to stderr.
async fn run_mcp(bundle_path: &str) -> Result<()> {
    let bytes =
        std::fs::read(bundle_path).with_context(|| format!("could not read {bundle_path}"))?;
    let bundle =
        decode(&bytes).with_context(|| format!("{bundle_path} is not a valid .autopsy bundle"))?;
    let name = std::path::Path::new(bundle_path).file_name().map_or_else(
        || bundle_path.to_owned(),
        |n| n.to_string_lossy().into_owned(),
    );
    let server = autopsy_recorder::mcp::Server::new(bundle, &name);
    eprintln!("autopsy mcp: serving {name} on stdin/stdout (read-only; Ctrl-D or closing the pipe ends it)");
    // A blocking loop on stdin must not run on an async worker thread.
    tokio::task::spawn_blocking(move || {
        let stdin = std::io::stdin();
        let stdout = std::io::stdout();
        autopsy_recorder::mcp::serve(&server, stdin.lock(), stdout.lock())
    })
    .await
    .context("the MCP session task failed")?
    .context("the MCP session failed")?;
    Ok(())
}

/// Wait for a request to stop: Ctrl-C (SIGINT) or SIGTERM.
///
/// SIGTERM matters as much as Ctrl-C: it is what `docker stop`, systemd and
/// Kubernetes send. Without a handler the process dies at once and the whole
/// recording is lost, which is the one thing a flight recorder must not do.
/// On a second signal we exit without writing (a stuck drain must be killable).
async fn first_ctrl_c() {
    wait_for_stop_signal().await;
    eprintln!("\nstop requested: draining the queue and writing the file (send the signal again to quit without writing)");
    tokio::spawn(async {
        wait_for_stop_signal().await;
        eprintln!("second stop signal: exiting without writing");
        std::process::exit(130);
    });
}

/// Returns when SIGINT or SIGTERM arrives. If signals cannot be installed it
/// never returns, so a failed setup cannot trigger a shutdown by accident.
#[cfg(unix)]
async fn wait_for_stop_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    let (Ok(mut interrupt), Ok(mut terminate)) = (
        signal(SignalKind::interrupt()),
        signal(SignalKind::terminate()),
    ) else {
        std::future::pending::<()>().await;
        return;
    };
    tokio::select! {
        _ = interrupt.recv() => {}
        _ = terminate.recv() => {}
    }
}

#[cfg(not(unix))]
async fn wait_for_stop_signal() {
    if tokio::signal::ctrl_c().await.is_err() {
        std::future::pending::<()>().await;
    }
}

async fn run_record(config: Config) -> Result<()> {
    // Fail before listening if the output cannot possibly be written.
    if let Some(dir) = config.out.parent().filter(|d| !d.as_os_str().is_empty()) {
        if !dir.is_dir() {
            bail!("the folder for --out does not exist: {}", dir.display());
        }
    }
    let (state, aggregator_task) = spawn_recorder(config.limits.clone(), system_clock())?;
    let state = state.with_snapshots(&config.out, MAX_SNAPSHOTS);
    // The flag watcher starts from the file as it is NOW. If the file cannot be read
    // at start, refuse to start: a watcher that silently watches nothing is worse than none.
    let watcher_task = match &config.flags {
        None => None,
        Some(path) => {
            let initial = read_flag_file(path).map_err(|e| anyhow::anyhow!("--flags: {e}"))?;
            let map = match &config.flag_services {
                Some(map_path) => {
                    let bytes = std::fs::read(map_path).with_context(|| {
                        format!("--flag-services: could not read {}", map_path.display())
                    })?;
                    parse_service_map(&bytes).map_err(|e| {
                        anyhow::anyhow!("--flag-services: {}: {e}", map_path.display())
                    })?
                }
                None => std::collections::BTreeMap::new(),
            };
            eprintln!(
                "watching {} for flag changes ({} flags, {} with a service map entry)",
                path.display(),
                initial.len(),
                map.len()
            );
            Some(tokio::spawn(run_flag_watcher(
                state.clone(),
                FlagWatcher::new(initial, map),
                path.clone(),
                WatchConfig::default(),
            )))
        }
    };
    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .with_context(|| format!("could not listen on {}", config.listen))?;
    if !config.listen.ip().is_loopback() {
        eprintln!(
            "WARNING: listening on {} (not loopback). There is no authentication: anyone who can reach this port can send data.",
            config.listen
        );
    }
    eprintln!(
        "recording on http://{}  (traces: POST /v1/traces, changes: POST /changes, bundle without stopping: POST /snapshot, counters: GET /status)\nCtrl-C or SIGTERM stops and writes {}",
        config.listen,
        config.out.display()
    );
    // A loopback server must not answer a page that reached it through DNS rebinding.
    let guarded = if config.listen.ip().is_loopback() {
        state.clone().with_local_host_only()
    } else {
        state.clone()
    };
    axum::serve(listener, router(guarded))
        .with_graceful_shutdown(first_ctrl_c())
        .await
        .context("the HTTP server failed")?;
    // Stop the watcher first, so it cannot queue a change behind `Finish`.
    if let Some(task) = &watcher_task {
        task.abort();
    }
    // Handlers are done. `finish` goes through the same FIFO channel, so it
    // is processed after every batch that was already queued.
    let bundle = state.finish().await?;
    write_bundle(&config.out, &bundle)?;
    let window = bundle.window();
    eprintln!(
        "wrote {}: {} buckets, {} series entries, {} edge entries, {} changes",
        config.out.display(),
        window.bucket_count(),
        bundle.series().len(),
        bundle.edges().len(),
        bundle.changes().len()
    );
    let counters = state.counters();
    eprintln!(
        "requests {}, accepted {}, refused for overload {}",
        counters.requests, counters.accepted, counters.rejected_overload
    );
    let _ = aggregator_task.await;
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
        let Ok(Command::Analyze(o)) = parse_args(args(&[
            "analyze",
            "a.autopsy",
            "--postmortem",
            "p.json",
            "--exclude",
            "chg-1,chg-2",
            "--json",
        ])) else {
            panic!("expected an analyze command");
        };
        assert_eq!(o.bundle_path, "a.autopsy");
        assert_eq!(o.postmortem_path.as_deref(), Some("p.json"));
        assert_eq!(o.excluded.len(), 2);
        assert!(o.json);
        assert!(!o.markdown);
    }

    #[test]
    fn parses_markdown_and_refuses_it_with_json() {
        let Ok(Command::Analyze(o)) = parse_args(args(&[
            "analyze",
            "a.autopsy",
            "--markdown",
            "--postmortem",
            "p.json",
        ])) else {
            panic!("expected an analyze command");
        };
        assert!(o.markdown);
        assert!(!o.json);
        assert_eq!(o.postmortem_path.as_deref(), Some("p.json"));
        assert!(parse_args(args(&["analyze", "a", "--markdown", "--json"])).is_err());
        assert!(USAGE.contains("--markdown"));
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

    #[test]
    fn parses_an_attach_command_line() {
        let Ok(Command::Attach {
            bundle_path,
            postmortem_path,
            out,
        }) = parse_args(args(&[
            "attach",
            "a.autopsy",
            "pm.json",
            "--out",
            "b.autopsy",
        ]))
        else {
            panic!("expected an attach command");
        };
        assert_eq!(bundle_path, "a.autopsy");
        assert_eq!(postmortem_path, "pm.json");
        assert_eq!(out.as_deref(), Some("b.autopsy"));
        assert!(parse_args(args(&["attach", "a"])).is_err());
        assert!(parse_args(args(&["attach", "a", "b", "c"])).is_err());
        assert!(parse_args(args(&["attach", "a", "b", "--bogus"])).is_err());
    }

    #[test]
    fn parses_a_record_command_line() {
        let Ok(Command::Record(c)) = parse_args(args(&[
            "record",
            "--listen",
            "0.0.0.0:9999",
            "--out",
            "x.autopsy",
            "--queue",
            "8",
            "--retain-buckets",
            "100",
        ])) else {
            panic!("expected a record command");
        };
        assert_eq!(c.listen.port(), 9999);
        assert_eq!(c.out, PathBuf::from("x.autopsy"));
        assert_eq!(c.limits.queue_capacity, 8);
        assert_eq!(c.limits.retained_buckets, 100);
    }

    #[test]
    fn record_defaults_and_bad_values() {
        let Ok(Command::Record(c)) = parse_args(args(&["record"])) else {
            panic!("expected a record command");
        };
        assert_eq!(c.listen.to_string(), DEFAULT_LISTEN);
        assert_eq!(c.limits, Limits::default());
        assert!(parse_args(args(&["record", "--queue", "many"])).is_err());
        assert!(parse_args(args(&["record", "--queue", "0"])).is_err());
        assert!(parse_args(args(&["record", "--listen", "nonsense"])).is_err());
        assert!(parse_args(args(&["record", "--retain-buckets", "5000"])).is_err());
        assert!(parse_args(args(&["record", "--bogus"])).is_err());
        assert!(parse_args(args(&["record", "--out"])).is_err());
    }
}
