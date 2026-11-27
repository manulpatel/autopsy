//! Wording check: does a claim's sentence say what its own check says?
//!
//! The claim checker (`claims.rs`) verifies the structured assertion against
//! the bundle. It never reads the sentence. This module reads the sentence
//! and compares it with the claim's own assertion, so "errors reached 12%"
//! next to a check of 31% is flagged. The answer is a separate field and
//! never changes the verdict.
//!
//! How it works: `scan` walks the sentence once, byte by byte, and collects
//! the figures it understands (percentages, clock times, unix times). Then
//! `check_wording` applies one small rule per kind of check.
//!
//! Everything is integer maths on bytes: no regex crate, no floats, no
//! slicing of `str`, so it cannot panic on a multi-byte character and gives
//! the same answer natively and as WebAssembly.
//!
//! Honest limits: it does not understand direction ("errors fell"), negation
//! ("did not fail") or vague sentences, and one right figure beside a wrong
//! one still passes. Only UTC clock times are understood.

use serde::Serialize;

use crate::change::ChangeId;
use crate::claims::{percent, Check};

/// The result of comparing a sentence with its check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WordingStatus {
    /// The sentence agrees with the check.
    Matches,
    /// The sentence says something different from the check.
    Mismatch,
    /// The sentence has nothing the scanner can compare.
    NotChecked,
}

/// Status plus a plain-language reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Wording {
    pub status: WordingStatus,
    pub detail: String,
}

/// A percentage found in a sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Percent {
    /// Errors per 1000: `12%` is 120, `12.5%` is 125.
    pub per_mille: u64,
    /// How exact the figure is, in per mille: 10 for `12%`, 1 for `12.5%`.
    pub precision: u64,
}

/// A UTC clock time found in a sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clock {
    pub second_of_day: u32,
    /// 60 for `14:03` (the whole minute), 1 for `14:03:20`.
    pub precision_secs: u32,
}

/// Everything `scan` found, in the order it appears in the sentence.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Figures {
    pub percents: Vec<Percent>,
    pub clocks: Vec<Clock>,
    /// Ten-digit integers, read as unix seconds.
    pub unix_times: Vec<i64>,
}

enum Found {
    Percent(Percent),
    Clock(Clock),
    Unix(i64),
}

// ----- scanning -----

/// Find the percentages, clock times and unix times in a sentence.
pub fn scan(text: &str) -> Figures {
    // Bytes, not chars: every byte of a multi-byte character is >= 0x80, so
    // ASCII tests below can never land in the middle of one.
    let bytes = text.as_bytes();
    let mut figures = Figures::default();
    let mut i = 0;
    while let Some(&byte) = bytes.get(i) {
        if !byte.is_ascii_digit() {
            i += 1;
            continue;
        }
        // A digit glued to a letter, `_` or `.` belongs to a longer token
        // (`v2`, `p95`, `3.5.1`). Skip the whole run of digits.
        let glued = i
            .checked_sub(1)
            .and_then(|p| bytes.get(p))
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'.');
        if glued {
            i = skip_digits(bytes, i);
            continue;
        }
        let (found, end) = read_token(bytes, i);
        match found {
            Some(Found::Percent(p)) => figures.percents.push(p),
            Some(Found::Clock(c)) => figures.clocks.push(c),
            Some(Found::Unix(u)) => figures.unix_times.push(u),
            None => {}
        }
        // `end` is always past `i` (the first digit is part of the token),
        // so the loop always moves forward.
        i = end;
    }
    figures
}

/// Decide what the number starting at `start` is. Returns what it is (if
/// anything we understand) and the index just after it.
fn read_token(bytes: &[u8], start: usize) -> (Option<Found>, usize) {
    let int_end = skip_digits(bytes, start);
    let int_len = int_end.saturating_sub(start);
    let has_fraction =
        bytes.get(int_end) == Some(&b'.') && bytes.get(int_end + 1).is_some_and(u8::is_ascii_digit);
    let end = if has_fraction {
        skip_digits(bytes, int_end + 1)
    } else {
        int_end
    };

    // Clock: 1-2 digits, then ':'.
    if !has_fraction && int_len <= 2 && bytes.get(int_end) == Some(&b':') {
        return match read_clock(bytes, start, int_end) {
            Some((clock, clock_end)) => (Some(Found::Clock(clock)), clock_end),
            None => (None, int_end),
        };
    }

    // Percent: the number, one optional space, then '%' or the word "percent".
    let mut after = end;
    if bytes.get(after) == Some(&b' ') {
        after += 1;
    }
    if bytes.get(after) == Some(&b'%') || word_at(bytes, after, b"percent") {
        let found = read_percent(bytes, start, int_end, has_fraction).map(Found::Percent);
        return (found, end);
    }

    // Unix time: exactly ten digits, not glued to a letter after.
    if !has_fraction && int_len == 10 && !bytes.get(end).is_some_and(u8::is_ascii_alphanumeric) {
        let value = bytes
            .get(start..int_end)
            .and_then(parse_digits)
            .and_then(|v| i64::try_from(v).ok());
        return (value.map(Found::Unix), end);
    }

    (None, end)
}

/// `12` -> 120, `12.5` -> 125. Digits after the first fraction digit are
/// ignored. `None` if the number is too big for a `u64`.
fn read_percent(bytes: &[u8], start: usize, int_end: usize, has_fraction: bool) -> Option<Percent> {
    let whole = parse_digits(bytes.get(start..int_end)?)?;
    let tenth = if has_fraction {
        digit_value(bytes.get(int_end + 1)).unwrap_or(0)
    } else {
        0
    };
    // checked_*: a 40-digit number gives None instead of wrapping around.
    let per_mille = whole.checked_mul(10)?.checked_add(tenth)?;
    let precision = if has_fraction { 1 } else { 10 };
    Some(Percent {
        per_mille,
        precision,
    })
}

/// `H:MM` or `HH:MM`, optionally `:SS`. `colon` is the index of the first ':'.
fn read_clock(bytes: &[u8], start: usize, colon: usize) -> Option<(Clock, usize)> {
    let hour = parse_digits(bytes.get(start..colon)?)?;
    let (minute, after_minute) = two_digits(bytes, colon + 1)?;
    if hour > 23 || minute > 59 {
        return None;
    }
    let (seconds, end, precision_secs) = match seconds_part(bytes, after_minute) {
        Some((s, e)) => (s, e, 1),
        None => (0, after_minute, 60),
    };
    // "14:033" is not a time.
    if bytes.get(end).is_some_and(u8::is_ascii_digit) {
        return None;
    }
    let total = hour * 3600 + minute * 60 + seconds;
    Some((
        Clock {
            second_of_day: u32::try_from(total).ok()?,
            precision_secs,
        },
        end,
    ))
}

/// `:SS` at `at`, if present and valid.
fn seconds_part(bytes: &[u8], at: usize) -> Option<(u64, usize)> {
    if bytes.get(at) != Some(&b':') {
        return None;
    }
    let (seconds, end) = two_digits(bytes, at + 1)?;
    if seconds > 59 {
        return None;
    }
    Some((seconds, end))
}

/// Exactly two digits at `at`.
fn two_digits(bytes: &[u8], at: usize) -> Option<(u64, usize)> {
    let tens = digit_value(bytes.get(at))?;
    let ones = digit_value(bytes.get(at + 1))?;
    Some((tens * 10 + ones, at + 2))
}

fn digit_value(byte: Option<&u8>) -> Option<u64> {
    let b = byte.filter(|b| b.is_ascii_digit())?;
    Some(u64::from(*b - b'0'))
}

/// Digits only; `None` on overflow.
fn parse_digits(digits: &[u8]) -> Option<u64> {
    digits.iter().try_fold(0_u64, |acc, b| {
        acc.checked_mul(10)?.checked_add(digit_value(Some(b))?)
    })
}

fn skip_digits(bytes: &[u8], from: usize) -> usize {
    let mut i = from;
    while bytes.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    i
}

/// `word` at `at` (ignoring ASCII case) and not followed by a letter or digit.
fn word_at(bytes: &[u8], at: usize, word: &[u8]) -> bool {
    let matches_word = bytes
        .get(at..at + word.len())
        .is_some_and(|w| w.eq_ignore_ascii_case(word));
    matches_word
        && !bytes
            .get(at + word.len())
            .is_some_and(u8::is_ascii_alphanumeric)
}

// ----- names -----

/// Bytes that can be part of a service or change name. Bytes >= 0x80 count
/// too, so `caf` does not match inside `café`.
fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b >= 0x80
}

/// True if `name` appears in `text` as a whole word, ignoring ASCII case.
///
/// "Whole word" matters: `frontend` must not match inside `frontend-proxy`.
pub fn mentions(text: &str, name: &str) -> bool {
    let hay = text.as_bytes();
    let needle = name.as_bytes();
    if needle.is_empty() || needle.len() > hay.len() {
        return false;
    }
    let mut start = 0;
    while start + needle.len() <= hay.len() {
        let end = start + needle.len();
        let same = hay
            .get(start..end)
            .is_some_and(|w| w.eq_ignore_ascii_case(needle));
        if same {
            let before_ok = start
                .checked_sub(1)
                .and_then(|p| hay.get(p))
                .is_none_or(|b| !is_name_byte(*b));
            let after_ok = hay.get(end).is_none_or(|b| !is_name_byte(*b));
            if before_ok && after_ok {
                return true;
            }
        }
        start += 1;
    }
    false
}

// ----- the rules -----

/// Compare a claim's sentence with its own check.
///
/// `known_changes` are the change ids present in the report, so a sentence
/// that names a different change than its check can be flagged.
pub fn check_wording(text: &str, check: &Check, known_changes: &[&ChangeId]) -> Wording {
    match check {
        Check::RootCause { service } | Check::FaultSite { service } => {
            if mentions(text, service.as_str()) {
                matches(format!("The sentence names {}.", service.as_str()))
            } else {
                mismatch(missing_service(service.as_str()))
            }
        }
        Check::SiteCause { service, change_id } => {
            if !mentions(text, service.as_str()) {
                return mismatch(missing_service(service.as_str()));
            }
            check_top_change(text, change_id, known_changes)
        }
        Check::StepRise {
            service,
            per_mille,
            tolerance_per_mille,
            ..
        } => compare_percents(text, service.as_str(), *per_mille, *tolerance_per_mille),
        Check::TopChange { change_id } | Check::RecoveredAfterRevert { change_id } => {
            check_top_change(text, change_id, known_changes)
        }
        Check::ErrorRate {
            service,
            per_mille,
            tolerance_per_mille,
            ..
        } => compare_percents(text, service.as_str(), *per_mille, *tolerance_per_mille),
        Check::Onset {
            service,
            at_unix_secs,
            tolerance_secs,
        } => {
            if !mentions(text, service.as_str()) {
                return mismatch(missing_service(service.as_str()));
            }
            let figures = scan(text);
            if figures.clocks.is_empty() && figures.unix_times.is_empty() {
                return not_checked("The sentence gives no time to compare.");
            }
            let agrees = figures
                .clocks
                .iter()
                .any(|c| clock_matches(*c, *at_unix_secs, *tolerance_secs))
                || figures
                    .unix_times
                    .iter()
                    .any(|u| unix_matches(*u, *at_unix_secs, *tolerance_secs));
            if agrees {
                matches(format!(
                    "The sentence names {} and its time agrees with the check.",
                    service.as_str()
                ))
            } else {
                mismatch(format!(
                    "The sentence says {} but this claim checks {} UTC (tolerance {} s).",
                    describe_times(&figures),
                    format_clock(at_unix_secs.rem_euclid(86_400), 1),
                    tolerance_secs
                ))
            }
        }
    }
}

/// The sentence must name the service, and at least one of its percentages
/// must agree with the claimed one. Used for error rates and for step rises.
fn compare_percents(
    text: &str,
    service: &str,
    per_mille: u64,
    tolerance_per_mille: u64,
) -> Wording {
    if !mentions(text, service) {
        return mismatch(missing_service(service));
    }
    let found = scan(text).percents;
    if found.is_empty() {
        return not_checked("The sentence gives no percentage to compare.");
    }
    let agrees = found
        .iter()
        .any(|p| percent_matches(*p, per_mille, tolerance_per_mille));
    if agrees {
        matches(format!(
            "The sentence names {service} and its percentage agrees with the check."
        ))
    } else {
        mismatch(format!(
            "The sentence says {} but this claim checks {} (tolerance {}).",
            describe_percents(&found),
            percent(per_mille),
            percent(tolerance_per_mille)
        ))
    }
}

fn check_top_change(text: &str, change_id: &ChangeId, known_changes: &[&ChangeId]) -> Wording {
    if mentions(text, change_id.as_str()) {
        return matches(format!("The sentence names {}.", change_id.as_str()));
    }
    // `min` makes the choice independent of the order of `known_changes`.
    let other = known_changes
        .iter()
        .filter(|c| **c != change_id && mentions(text, c.as_str()))
        .min();
    match other {
        Some(other) => mismatch(format!(
            "The sentence names {} but this claim checks {}.",
            other.as_str(),
            change_id.as_str()
        )),
        None => not_checked("The sentence does not name a change."),
    }
}

/// A figure `p` agrees with the claimed value when it is within the claim's
/// tolerance plus half of the figure's own precision (`12%` stands for
/// anything that rounds to 12, so 5 per mille either side).
fn percent_matches(p: Percent, claimed_per_mille: u64, tolerance_per_mille: u64) -> bool {
    let allowed = tolerance_per_mille.saturating_add(p.precision / 2);
    claimed_per_mille.abs_diff(p.per_mille) <= allowed
}

/// `14:03` covers 14:03:00 to 14:03:59, so the claimed time may be up to
/// `precision - 1` seconds AFTER the figure, and `tolerance` either side.
/// The distance is measured around the clock face, so 23:59 and 00:01 are
/// two minutes apart, not 24 hours.
fn clock_matches(clock: Clock, claimed_unix: i64, tolerance_secs: i64) -> bool {
    let claimed = claimed_unix.rem_euclid(86_400);
    let shifted = claimed - i64::from(clock.second_of_day) + 43_200;
    let signed_distance = shifted.rem_euclid(86_400) - 43_200; // in -43200..43200
    signed_distance.saturating_add(tolerance_secs) >= 0
        && signed_distance <= (i64::from(clock.precision_secs) - 1).saturating_add(tolerance_secs)
}

fn unix_matches(figure: i64, claimed_unix: i64, tolerance_secs: i64) -> bool {
    figure.abs_diff(claimed_unix) <= u64::try_from(tolerance_secs).unwrap_or(0)
}

// ----- small helpers -----

fn matches(detail: String) -> Wording {
    Wording {
        status: WordingStatus::Matches,
        detail,
    }
}

fn mismatch(detail: String) -> Wording {
    Wording {
        status: WordingStatus::Mismatch,
        detail,
    }
}

fn not_checked(detail: &str) -> Wording {
    Wording {
        status: WordingStatus::NotChecked,
        detail: detail.to_owned(),
    }
}

fn missing_service(name: &str) -> String {
    format!("The sentence does not name {name}, but this claim is about {name}.")
}

/// Echo what the sentence said: `12%` stays `12%`, `12.5%` stays `12.5%`.
fn describe_percents(found: &[Percent]) -> String {
    let parts: Vec<String> = found
        .iter()
        .map(|p| {
            if p.precision >= 10 {
                format!("{}%", p.per_mille / 10)
            } else {
                percent(p.per_mille)
            }
        })
        .collect();
    parts.join(", ")
}

fn describe_times(figures: &Figures) -> String {
    let mut parts: Vec<String> = figures
        .clocks
        .iter()
        .map(|c| format_clock(i64::from(c.second_of_day), c.precision_secs))
        .collect();
    parts.extend(figures.unix_times.iter().map(|u| format!("unix {u}")));
    parts.join(", ")
}

/// Seconds since midnight -> `HH:MM` (precision 60) or `HH:MM:SS`.
fn format_clock(second_of_day: i64, precision_secs: u32) -> String {
    let h = second_of_day / 3600;
    let m = second_of_day % 3600 / 60;
    let s = second_of_day % 60;
    if precision_secs >= 60 {
        format!("{h:02}:{m:02}")
    } else {
        format!("{h:02}:{m:02}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claims::Phase;
    use crate::ids::ServiceId;
    use proptest::prelude::*;

    fn pc(per_mille: u64, precision: u64) -> Percent {
        Percent {
            per_mille,
            precision,
        }
    }

    // ----- scan: examples -----

    #[test]
    fn finds_percentages_in_their_common_forms() {
        assert_eq!(scan("12%").percents, [pc(120, 10)]);
        assert_eq!(scan("12.5%").percents, [pc(125, 1)]);
        assert_eq!(scan("31.0 %").percents, [pc(310, 1)]);
        assert_eq!(scan("about 8 percent of requests").percents, [pc(80, 10)]);
        assert_eq!(scan("from 0.2% to 40.0%").percents, [pc(2, 1), pc(400, 1)]);
        // Extra fraction digits are ignored, not rounded.
        assert_eq!(scan("12.57%").percents, [pc(125, 1)]);
        // Works after a multi-byte character.
        assert_eq!(scan("≈12%").percents, [pc(120, 10)]);
    }

    #[test]
    fn finds_clock_times_and_unix_times() {
        let f = scan("It broke at 14:03 UTC, or 14:03:20 to be exact, unix 1700000600.");
        assert_eq!(
            f.clocks,
            [
                Clock {
                    second_of_day: 14 * 3600 + 3 * 60,
                    precision_secs: 60
                },
                Clock {
                    second_of_day: 14 * 3600 + 3 * 60 + 20,
                    precision_secs: 1
                },
            ]
        );
        assert_eq!(f.unix_times, [1_700_000_600]);
    }

    #[test]
    fn ignores_things_that_look_like_numbers_but_are_not_figures() {
        let none = Figures::default();
        assert_eq!(scan("version v2 and p95 latency"), none);
        assert_eq!(scan("release 3.5.1"), none);
        assert_eq!(scan("25:00 and 14:60 and 14:033"), none);
        assert_eq!(scan("chg-12 caused 3 errors"), none);
        assert_eq!(scan("12345 requests"), none); // not ten digits
        assert_eq!(scan("1700000600abc"), none); // glued to letters
        assert_eq!(scan(""), none);
    }

    #[test]
    fn a_huge_number_is_dropped_not_wrapped() {
        let big = format!("{}%", "9".repeat(40));
        assert_eq!(scan(&big), Figures::default());
    }

    // ----- mentions -----

    #[test]
    fn mentions_needs_a_whole_word_and_ignores_case() {
        assert!(mentions("Payment broke.", "payment"));
        assert!(mentions("the payment, then checkout", "payment"));
        assert!(mentions("payment", "payment"));
        assert!(!mentions("frontend-proxy failed", "frontend"));
        assert!(!mentions("prepayment failed", "payment"));
        assert!(!mentions("café", "caf"));
        assert!(!mentions("anything", ""));
    }

    // ----- rules -----

    fn error_rate(service: &str, per_mille: u64, tolerance: u64) -> Check {
        Check::ErrorRate {
            service: ServiceId::new(service),
            phase: Phase::After,
            per_mille,
            tolerance_per_mille: tolerance,
        }
    }

    fn onset(service: &str, at: i64, tolerance: i64) -> Check {
        Check::Onset {
            service: ServiceId::new(service),
            at_unix_secs: at,
            tolerance_secs: tolerance,
        }
    }

    fn status_of(text: &str, check: &Check) -> WordingStatus {
        check_wording(text, check, &[]).status
    }

    #[test]
    fn error_rate_sentences_are_compared_with_the_check() {
        let check = error_rate("payment", 310, 20);
        assert_eq!(
            status_of("payment failed on 31% of requests.", &check),
            WordingStatus::Matches
        );
        assert_eq!(
            status_of("payment error rate rose from 0.2% to 31.0%.", &check),
            WordingStatus::Matches
        );
        // 12% against a check of 31%: the case this module exists for.
        let wrong = check_wording("payment errors reached 12%.", &check, &[]);
        assert_eq!(wrong.status, WordingStatus::Mismatch);
        assert!(wrong.detail.contains("12%") && wrong.detail.contains("31.0%"));
        assert_eq!(
            status_of("payment was slow.", &check),
            WordingStatus::NotChecked
        );
        assert_eq!(
            status_of("checkout failed on 31% of requests.", &check),
            WordingStatus::Mismatch
        );
    }

    #[test]
    fn a_whole_percent_gets_half_a_percent_of_slack() {
        // 31% stands for 310 per mille, give or take 5: 305 to 315 fit,
        // 304 and 316 do not.
        for claimed in [305, 310, 315] {
            assert_eq!(
                status_of("payment hit 31%.", &error_rate("payment", claimed, 0)),
                WordingStatus::Matches
            );
        }
        for claimed in [304, 316] {
            assert_eq!(
                status_of("payment hit 31%.", &error_rate("payment", claimed, 0)),
                WordingStatus::Mismatch
            );
        }
        // One decimal is exact.
        assert_eq!(
            status_of("payment hit 31.0%.", &error_rate("payment", 311, 0)),
            WordingStatus::Mismatch
        );
    }

    #[test]
    fn onset_sentences_are_compared_with_the_check() {
        // 1_700_000_600 is 22:23:20 UTC.
        let check = onset("payment", 1_700_000_600, 10);
        assert_eq!(
            status_of("payment started failing at 22:23 UTC.", &check),
            WordingStatus::Matches
        );
        assert_eq!(
            status_of("payment started failing at 22:23:20.", &check),
            WordingStatus::Matches
        );
        assert_eq!(
            status_of("payment started failing at unix 1700000600.", &check),
            WordingStatus::Matches
        );
        let wrong = check_wording("payment started failing at 14:03.", &check, &[]);
        assert_eq!(wrong.status, WordingStatus::Mismatch);
        assert!(wrong.detail.contains("14:03") && wrong.detail.contains("22:23:20"));
        assert_eq!(
            status_of("payment started failing early.", &check),
            WordingStatus::NotChecked
        );
    }

    #[test]
    fn clock_distance_wraps_around_midnight() {
        // Claimed 00:00:30 UTC; sentence says 23:59 (the minute before).
        let claimed = 86_400 * 10 + 30;
        let check = onset("payment", claimed, 60);
        assert_eq!(
            status_of("payment failed at 23:59.", &check),
            WordingStatus::Matches
        );
        let tight = onset("payment", claimed, 0);
        assert_eq!(
            status_of("payment failed at 23:59.", &tight),
            WordingStatus::Mismatch
        );
    }

    #[test]
    fn top_change_sentences_name_the_checked_change() {
        let right = ChangeId::new("chg-1");
        let other = ChangeId::new("chg-2");
        let known = [&right, &other];
        let check = Check::TopChange {
            change_id: right.clone(),
        };
        assert_eq!(
            check_wording("The cause is chg-1.", &check, &known).status,
            WordingStatus::Matches
        );
        let wrong = check_wording("The cause is chg-2.", &check, &known);
        assert_eq!(wrong.status, WordingStatus::Mismatch);
        assert!(wrong.detail.contains("chg-2") && wrong.detail.contains("chg-1"));
        assert_eq!(
            check_wording("A deploy did it.", &check, &known).status,
            WordingStatus::NotChecked
        );
        // chg-1 must not be found inside chg-10.
        assert_eq!(
            check_wording("The cause is chg-10.", &check, &known).status,
            WordingStatus::NotChecked
        );
    }

    #[test]
    fn root_cause_sentences_must_name_the_service() {
        let check = Check::RootCause {
            service: ServiceId::new("payment"),
        };
        assert_eq!(
            status_of("The incident started in payment.", &check),
            WordingStatus::Matches
        );
        assert_eq!(
            status_of("The gateway is the root cause.", &check),
            WordingStatus::Mismatch
        );
    }

    // ----- properties -----

    proptest! {
        // W1: the scanner never panics, whatever the text (digits, colons,
        // percent signs, long runs, any Unicode).
        #[test]
        fn scan_never_panics(text in ".{0,200}") {
            let _ = scan(&text);
        }

        #[test]
        fn scan_never_panics_on_number_soup(text in "[0-9:%. a-z≈é]{0,120}") {
            let _ = scan(&text);
            let _ = mentions(&text, "a");
        }

        // W2: same text, same figures.
        #[test]
        fn scan_is_deterministic(text in "[0-9:%. a-z]{0,80}") {
            prop_assert_eq!(scan(&text), scan(&text));
        }

        // W3: every per-mille value written as N.D% is read back exactly.
        #[test]
        fn formatted_percentages_round_trip(pm in 0_u64..=1000) {
            let text = format!("rate {}.{}%", pm / 10, pm % 10);
            prop_assert_eq!(scan(&text).percents, vec![pc(pm, 1)]);
        }

        // W5: a sentence built from the claim's own check never mismatches.
        #[test]
        fn a_sentence_from_its_own_check_never_mismatches(
            service in "[a-z]{3,10}",
            pm in 0_u64..=1000,
            tolerance in 0_u64..=100,
        ) {
            let text = format!("{service} error rate was {}.", percent(pm));
            let result = check_wording(&text, &error_rate(&service, pm, tolerance), &[]);
            prop_assert_eq!(result.status, WordingStatus::Matches);
        }

        // W6: moving the figure past tolerance always mismatches.
        #[test]
        fn a_figure_beyond_tolerance_always_mismatches(
            service in "[a-z]{3,10}",
            pm in 0_u64..=1000,
            tolerance in 0_u64..=100,
        ) {
            let off = pm + tolerance + 1;
            let text = format!("{service} error rate was {}.", percent(off));
            let result = check_wording(&text, &error_rate(&service, pm, tolerance), &[]);
            prop_assert_eq!(result.status, WordingStatus::Mismatch);
        }

        // W7: a name inside a longer name is not a mention.
        #[test]
        fn a_name_inside_a_longer_name_is_not_a_mention(name in "[a-z]{1,8}") {
            let glued = format!("{name}x");
            let hyphen = format!("{name}-x");
            let prefix = format!("x{name}");
            prop_assert!(!mentions(&glued, &name));
            prop_assert!(!mentions(&hyphen, &name));
            prop_assert!(!mentions(&prefix, &name));
        }

        // The clock rule agrees with a direct reading: a claimed time inside
        // the minute named in the sentence always matches with tolerance 0.
        #[test]
        fn a_time_inside_the_named_minute_matches(
            day in 0_i64..20_000,
            minute_of_day in 0_i64..1440,
            second in 0_i64..60,
        ) {
            let claimed = day * 86_400 + minute_of_day * 60 + second;
            let text = format!("payment failed at {:02}:{:02}.", minute_of_day / 60, minute_of_day % 60);
            let result = check_wording(&text, &onset("payment", claimed, 0), &[]);
            prop_assert_eq!(result.status, WordingStatus::Matches);
        }
    }
}
