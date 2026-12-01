//! `analyze --markdown` end to end (spec 11 R5): the real binary, the shipped
//! sample, and the same golden file the core test uses, so the command line
//! and the engine cannot drift apart.
#![allow(clippy::expect_used)]

use std::path::PathBuf;
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_autopsy-recorder");
const GOLDEN: &str = include_str!("../../autopsy-core/tests/golden/complex-outage.md");

fn sample(file: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../web/public/samples")
        .join(file)
}

fn run(args: &[&str]) -> (bool, String, String) {
    let out = Command::new(BIN)
        .args(args)
        .output()
        .expect("the binary runs");
    (
        out.status.success(),
        String::from_utf8(out.stdout).expect("stdout is UTF-8"),
        String::from_utf8(out.stderr).expect("stderr is UTF-8"),
    )
}

#[test]
fn markdown_with_a_postmortem_file_matches_the_golden_file() {
    let bundle = sample("complex-outage.autopsy");
    let postmortem = sample("complex-outage.honest.json");
    let (ok, stdout, stderr) = run(&[
        "analyze",
        bundle.to_str().expect("path"),
        "--postmortem",
        postmortem.to_str().expect("path"),
        "--markdown",
    ]);
    assert!(ok, "{stderr}");
    assert_eq!(stdout, GOLDEN);
}

#[test]
fn markdown_uses_the_postmortem_stored_in_the_bundle() {
    // CARGO_TARGET_TMPDIR is a scratch folder inside target/ that cargo gives integration tests.
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("cli-markdown");
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let with_pm = dir.join("complex-with-postmortem.autopsy");
    let (ok, _, stderr) = run(&[
        "attach",
        sample("complex-outage.autopsy").to_str().expect("path"),
        sample("complex-outage.honest.json").to_str().expect("path"),
        "--out",
        with_pm.to_str().expect("path"),
    ]);
    assert!(ok, "{stderr}");
    let (ok, stdout, stderr) = run(&["analyze", with_pm.to_str().expect("path"), "--markdown"]);
    assert!(ok, "{stderr}");
    assert_eq!(stdout, GOLDEN);
}

#[test]
fn markdown_without_a_postmortem_says_there_are_no_claims() {
    let bundle = sample("complex-outage.autopsy");
    let (ok, stdout, _) = run(&["analyze", bundle.to_str().expect("path"), "--markdown"]);
    assert!(ok);
    assert!(stdout.contains("No postmortem was attached to the bundle or given"));
    let (ok, stdout, _) = run(&[
        "analyze",
        bundle.to_str().expect("path"),
        "--markdown",
        "--exclude",
        "chg-1",
    ]);
    assert!(ok);
    assert!(stdout.contains("- Excluded by the reader: chg-1."));
}

#[test]
fn markdown_and_json_together_are_refused() {
    let bundle = sample("complex-outage.autopsy");
    let (ok, stdout, stderr) = run(&[
        "analyze",
        bundle.to_str().expect("path"),
        "--markdown",
        "--json",
    ]);
    assert!(!ok);
    assert!(stdout.is_empty());
    assert!(stderr.contains("choose one of --json and --markdown"));
}
