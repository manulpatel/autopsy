//! Feature-flag changes: from a flag file to change events (spec 08, FLAG).
//!
//! Pure, like `otlp.rs` and `aggregate.rs`: no files, no sockets, no clock. The async
//! task in `server.rs` reads the file and talks to the aggregator; everything that
//! decides WHAT changed lives here, so it can be tested without either.
//!
//! The file is flagd's format (also used by the OpenFeature Operator and by Kubernetes
//! ConfigMaps that mount it):
//! `{"flags": {"<key>": {"state", "variants", "defaultVariant", "targeting"?, "metadata"?}}}`.
//! We read the FILE, not flagd's evaluation API, on purpose: an evaluation answers
//! "what does this flag return for THIS request context", so a flag switched on by
//! editing a targeting rule (the demo's `productCatalogFailure`) still evaluates to
//! "off" for an empty context. The file shows the edit itself.
use std::collections::{BTreeMap, BTreeSet};

use autopsy_core::bundle::{MAX_DESCRIPTION_BYTES, MAX_NAME_BYTES, MAX_SERVICES_PER_CHANGE};
use autopsy_core::{ChangeId, ChangeKind, ChangeSource, ServiceId};
use serde_json::Value;
use thiserror::Error;

use crate::aggregate::ChangeDraft;

/// Largest flag file we read (rule 4 of `tech.md`: every input has a cap).
pub const MAX_FLAG_FILE_BYTES: usize = 1024 * 1024;
/// Most flags in one file.
pub const MAX_FLAGS: usize = 1_000;
/// Longest flag key.
pub const MAX_FLAG_KEY_BYTES: usize = 100;

/// Why a flag file could not be used. The watcher counts it and tries again next tick:
/// an editor may be halfway through writing the file.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum FlagFileError {
    #[error("the flag file is larger than {MAX_FLAG_FILE_BYTES} bytes")]
    TooLarge,
    #[error("the flag file is not valid JSON: {0}")]
    NotJson(String),
    #[error("the flag file has no \"flags\" object")]
    NoFlags,
    #[error("the flag file has more than {MAX_FLAGS} flags")]
    TooManyFlags,
    #[error("a flag key is longer than {MAX_FLAG_KEY_BYTES} bytes")]
    KeyTooLong,
}

/// One flag, reduced to what decides whether it CHANGED.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlagSetting {
    /// `state`, `variants`, `defaultVariant` and `targeting` as one JSON text. Equal
    /// text means equal setting. `serde_json::Value` keeps object keys in sorted order
    /// (the `preserve_order` feature is off; a test pins this), so the text does not
    /// depend on the order the keys were written in.
    canonical: String,
    default_variant: Option<String>,
    state: Option<String>,
    /// From `metadata.services` (a comma-separated string), if the file names them.
    services: Vec<String>,
}

/// Every flag of one reading of the file, by key (sorted: diffs come out in a fixed order).
pub type FlagSet = BTreeMap<String, FlagSetting>;

/// Read the bytes of a flag file.
pub fn parse_flag_file(bytes: &[u8]) -> Result<FlagSet, FlagFileError> {
    if bytes.len() > MAX_FLAG_FILE_BYTES {
        return Err(FlagFileError::TooLarge);
    }
    let doc: Value =
        serde_json::from_slice(bytes).map_err(|e| FlagFileError::NotJson(e.to_string()))?;
    let flags = doc
        .get("flags")
        .and_then(Value::as_object)
        .ok_or(FlagFileError::NoFlags)?;
    if flags.len() > MAX_FLAGS {
        return Err(FlagFileError::TooManyFlags);
    }
    let mut set = FlagSet::new();
    for (key, flag) in flags {
        if key.len() > MAX_FLAG_KEY_BYTES {
            return Err(FlagFileError::KeyTooLong);
        }
        set.insert(key.clone(), setting_of(flag));
    }
    Ok(set)
}

fn setting_of(flag: &Value) -> FlagSetting {
    let pick = |name: &str| flag.get(name).cloned().unwrap_or(Value::Null);
    let canonical = serde_json::json!({
        "state": pick("state"),
        "variants": pick("variants"),
        "defaultVariant": pick("defaultVariant"),
        "targeting": pick("targeting"),
    })
    .to_string();
    let text = |name: &str| flag.get(name).and_then(Value::as_str).map(str::to_owned);
    let services = flag
        .get("metadata")
        .and_then(|m| m.get("services"))
        .and_then(Value::as_str)
        .map(|list| {
            list.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    FlagSetting {
        canonical,
        default_variant: text("defaultVariant"),
        state: text("state"),
        services,
    }
}

/// Read a map of flag key to service names (`otel-demo-config/flag-services.json`).
/// Keys that start with `_` are notes. Anything that is not a list of strings is skipped.
pub fn parse_service_map(bytes: &[u8]) -> Result<BTreeMap<String, Vec<String>>, FlagFileError> {
    if bytes.len() > MAX_FLAG_FILE_BYTES {
        return Err(FlagFileError::TooLarge);
    }
    let doc: Value =
        serde_json::from_slice(bytes).map_err(|e| FlagFileError::NotJson(e.to_string()))?;
    let object = doc.as_object().ok_or(FlagFileError::NoFlags)?;
    let mut map = BTreeMap::new();
    for (key, value) in object {
        if key.starts_with('_') {
            continue;
        }
        if let Some(list) = value.as_array() {
            let names: Vec<String> = list
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            if !names.is_empty() {
                map.insert(key.clone(), names);
            }
        }
    }
    Ok(map)
}

/// One flag that is different between two readings. `None` means "not in that reading".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub key: String,
    pub from: Option<FlagSetting>,
    pub to: Option<FlagSetting>,
}

/// Every flag whose setting differs, sorted by key.
pub fn diff(old: &FlagSet, new: &FlagSet) -> Vec<Edit> {
    let keys: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    keys.into_iter()
        .filter_map(|key| {
            let (from, to) = (old.get(key), new.get(key));
            let same = matches!((from, to), (Some(a), Some(b)) if a.canonical == b.canonical);
            (!same).then(|| Edit {
                key: key.clone(),
                from: from.cloned(),
                to: to.cloned(),
            })
        })
        .collect()
}

/// The sentence for the change, at most `MAX_DESCRIPTION_BYTES` long (cut on a
/// character boundary): `"paymentFailure: off -> 50%"`.
pub fn describe(edit: &Edit) -> String {
    let text = match (&edit.from, &edit.to) {
        (None, Some(_)) => format!("{}: added", edit.key),
        (Some(_), None) => format!("{}: removed", edit.key),
        (Some(a), Some(b)) => {
            if a.default_variant != b.default_variant {
                format!(
                    "{}: {} -> {}",
                    edit.key,
                    a.default_variant.as_deref().unwrap_or("?"),
                    b.default_variant.as_deref().unwrap_or("?")
                )
            } else if a.state != b.state {
                format!(
                    "{}: state {} -> {}",
                    edit.key,
                    a.state.as_deref().unwrap_or("?"),
                    b.state.as_deref().unwrap_or("?")
                )
            } else if variants_of(a) != variants_of(b) {
                format!("{}: variants changed", edit.key)
            } else {
                format!("{}: targeting changed", edit.key)
            }
        }
        (None, None) => edit.key.clone(),
    };
    cut_to(&text, MAX_DESCRIPTION_BYTES)
}

fn variants_of(setting: &FlagSetting) -> Option<Value> {
    serde_json::from_str::<Value>(&setting.canonical)
        .ok()
        .and_then(|v| v.get("variants").cloned())
}

/// `text` cut to at most `max` bytes, never in the middle of a character.
fn cut_to(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// One change the watcher got accepted, remembered so a later edit can undo it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Recorded {
    id: ChangeId,
    at: i64,
    /// Canonical setting before and after the change.
    from: Option<String>,
    to: Option<String>,
    /// This change undid an earlier one. A change like that is never itself undone by
    /// the watcher: "off, on, off, on" is four changes, and each "on" is a new fault,
    /// not an undoing of the "off" before it.
    is_revert: bool,
    undone: bool,
}

/// Which earlier changes of each flag are still "open" (not undone).
#[derive(Debug, Default)]
pub struct FlagHistory {
    per_flag: BTreeMap<String, Vec<Recorded>>,
}

impl FlagHistory {
    /// The change this edit undoes, with its time: the latest change of this flag that
    /// is not itself an undoing, not undone yet, and that started from the setting the
    /// flag is moving back to.
    pub fn revert_target(&self, edit: &Edit) -> Option<(ChangeId, i64)> {
        let to = edit.to.as_ref()?.canonical.as_str();
        self.per_flag
            .get(&edit.key)?
            .iter()
            .rev()
            .find(|c| !c.is_revert && !c.undone && c.from.as_deref() == Some(to))
            .map(|c| (c.id.clone(), c.at))
    }

    /// Remember an accepted change.
    pub fn record(&mut self, edit: &Edit, id: ChangeId, at: i64, reverted: Option<&ChangeId>) {
        let list = self.per_flag.entry(edit.key.clone()).or_default();
        if let Some(target) = reverted {
            if let Some(found) = list.iter_mut().find(|c| &c.id == target) {
                found.undone = true;
            }
        }
        list.push(Recorded {
            id,
            at,
            from: edit.from.as_ref().map(|s| s.canonical.clone()),
            to: edit.to.as_ref().map(|s| s.canonical.clone()),
            is_revert: reverted.is_some(),
            undone: false,
        });
        // Bounded like everything else (rule 4): at most one entry per accepted change,
        // and the aggregator accepts at most `MAX_CHANGES`; keep the newest 64 per flag,
        // since an older one can no longer be the "latest not undone" of a flapping flag.
        const KEEP_PER_FLAG: usize = 64;
        if list.len() > KEEP_PER_FLAG {
            list.remove(0);
        }
    }
}

/// What the watcher wants to do about one edit.
#[derive(Debug, PartialEq, Eq)]
pub enum Planned {
    /// Send this change to the aggregator.
    Send { edit: Edit, draft: ChangeDraft },
    /// No service is known for this flag, so the change cannot be placed. Counted, and
    /// warned about once per flag.
    NoServices { edit: Edit, first_time: bool },
}

/// The flag watcher's state: what the file said last time, what we recorded, and which
/// services each flag touches.
#[derive(Debug)]
pub struct FlagWatcher {
    current: FlagSet,
    history: FlagHistory,
    service_map: BTreeMap<String, Vec<String>>,
    warned: BTreeSet<String>,
}

impl FlagWatcher {
    /// `initial` is the first successful reading: the starting point, which makes no change.
    pub fn new(initial: FlagSet, service_map: BTreeMap<String, Vec<String>>) -> Self {
        Self {
            current: initial,
            history: FlagHistory::default(),
            service_map,
            warned: BTreeSet::new(),
        }
    }

    /// Decide what to do about `next`, a new reading, at time `now_secs`.
    pub fn plan(&mut self, next: &FlagSet, now_secs: i64) -> Vec<Planned> {
        let mut planned = Vec::new();
        for edit in diff(&self.current, next) {
            let from_file = edit
                .to
                .as_ref()
                .or(edit.from.as_ref())
                .map(|s| s.services.clone())
                .unwrap_or_default();
            let names = if from_file.is_empty() {
                self.service_map.get(&edit.key).cloned().unwrap_or_default()
            } else {
                from_file
            };
            let mut services: Vec<ServiceId> = names
                .into_iter()
                .filter(|n| !n.is_empty() && n.len() <= MAX_NAME_BYTES)
                .map(ServiceId::new)
                .collect();
            services.sort();
            services.dedup();
            services.truncate(MAX_SERVICES_PER_CHANGE);
            if services.is_empty() {
                let first_time = self.warned.insert(edit.key.clone());
                planned.push(Planned::NoServices { edit, first_time });
                continue;
            }
            let target = self.history.revert_target(&edit);
            // A revert must be strictly later than what it undoes (a bundle rule), so a
            // flip-back in the same second is placed one second after.
            let at = target
                .as_ref()
                .map_or(now_secs, |(_, target_at)| now_secs.max(target_at + 1));
            let draft = ChangeDraft {
                id: None,
                at_unix_secs: Some(at),
                services,
                kind: ChangeKind::FeatureFlag,
                description: describe(&edit),
                reverts: target.map(|(id, _)| id),
                source: Some(ChangeSource::FlagWatcher),
            };
            planned.push(Planned::Send { edit, draft });
        }
        planned
    }

    /// An edit is finished with: the aggregator accepted it (`recorded` is its id and
    /// time), or refused it for good (`None`). Either way the file's new setting is now
    /// the starting point, so the same edit is not sent again. Not calling this for an
    /// edit (no room in the queue) makes the next tick plan the same edit again.
    pub fn settled(&mut self, planned: &Edit, recorded: Option<(ChangeId, i64, Option<ChangeId>)>) {
        match &planned.to {
            Some(setting) => {
                self.current.insert(planned.key.clone(), setting.clone());
            }
            None => {
                self.current.remove(&planned.key);
            }
        }
        if let Some((id, at, reverted)) = recorded {
            self.history.record(planned, id, at, reverted.as_ref());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flag(default: &str, extra: &str) -> String {
        format!(
            r#"{{"state":"ENABLED","variants":{{"off":false,"on":true,"50%":0.5}},"defaultVariant":"{default}"{extra}}}"#
        )
    }

    fn file(flags: &[(&str, String)]) -> Vec<u8> {
        let body: Vec<String> = flags.iter().map(|(k, v)| format!(r#""{k}":{v}"#)).collect();
        format!(r#"{{"flags":{{{}}}}}"#, body.join(",")).into_bytes()
    }

    fn read(flags: &[(&str, String)]) -> FlagSet {
        parse_flag_file(&file(flags)).expect("valid")
    }

    fn watcher(flags: &[(&str, String)]) -> FlagWatcher {
        let mut map = BTreeMap::new();
        map.insert("pay".to_owned(), vec!["payment".to_owned()]);
        map.insert("ad".to_owned(), vec!["ad".to_owned()]);
        FlagWatcher::new(read(flags), map)
    }

    /// Plan, "send", and settle with ids chg-1, chg-2, ... Returns the drafts.
    fn step(
        w: &mut FlagWatcher,
        next: &[(&str, String)],
        now: i64,
        next_id: &mut u32,
    ) -> Vec<ChangeDraft> {
        let next = read(next);
        let mut drafts = Vec::new();
        for planned in w.plan(&next, now) {
            if let Planned::Send { edit, draft } = planned {
                let id = ChangeId::new(format!("chg-{next_id}"));
                *next_id += 1;
                let at = draft.at_unix_secs.expect("watcher always sets the time");
                w.settled(&edit, Some((id, at, draft.reverts.clone())));
                drafts.push(draft);
            }
        }
        drafts
    }

    // ----- parsing -----

    #[test]
    fn the_demos_flag_file_format_is_read() {
        let text = r#"{"$schema":"x","flags":{
            "paymentFailure":{"state":"ENABLED","defaultVariant":"off","variants":{"off":0,"50%":0.5}},
            "productCatalogFailure":{"state":"ENABLED","defaultVariant":"off","variants":{"off":false,"on":true},
              "targeting":{"if":[{"==":[{"var":"product_id"},"OLJCESPC7Z"]},"off","off"]}}}}"#;
        let set = parse_flag_file(text.as_bytes()).expect("valid");
        assert_eq!(
            set.keys().cloned().collect::<Vec<_>>(),
            ["paymentFailure", "productCatalogFailure"]
        );
    }

    #[test]
    fn bad_files_are_refused_with_a_reason_not_a_panic() {
        assert!(matches!(
            parse_flag_file(b"{not json"),
            Err(FlagFileError::NotJson(_))
        ));
        assert_eq!(parse_flag_file(b"{}"), Err(FlagFileError::NoFlags));
        assert_eq!(
            parse_flag_file(br#"{"flags":[]}"#),
            Err(FlagFileError::NoFlags)
        );
        assert_eq!(
            parse_flag_file(&vec![b' '; MAX_FLAG_FILE_BYTES + 1]),
            Err(FlagFileError::TooLarge)
        );
        let long_key = "k".repeat(MAX_FLAG_KEY_BYTES + 1);
        let text = format!(r#"{{"flags":{{"{long_key}":{{}}}}}}"#);
        assert_eq!(
            parse_flag_file(text.as_bytes()),
            Err(FlagFileError::KeyTooLong)
        );
        let many: Vec<String> = (0..=MAX_FLAGS).map(|i| format!(r#""f{i}":{{}}"#)).collect();
        let text = format!(r#"{{"flags":{{{}}}}}"#, many.join(","));
        assert_eq!(
            parse_flag_file(text.as_bytes()),
            Err(FlagFileError::TooManyFlags)
        );
        // A half-written file (an editor mid-save) is just "not JSON": skipped for a tick.
        assert!(parse_flag_file(br#"{"flags":{"a":{"state":"ENA"#).is_err());
    }

    #[test]
    fn key_order_inside_a_flag_does_not_make_a_change() {
        let a = br#"{"flags":{"f":{"state":"ENABLED","defaultVariant":"on","variants":{"on":1,"off":0}}}}"#;
        let b = br#"{"flags":{"f":{"variants":{"off":0,"on":1},"defaultVariant":"on","state":"ENABLED"}}}"#;
        let (a, b) = (
            parse_flag_file(a).expect("a"),
            parse_flag_file(b).expect("b"),
        );
        assert_eq!(a["f"].canonical, b["f"].canonical);
        assert!(diff(&a, &b).is_empty());
    }

    #[test]
    fn json_objects_keep_sorted_keys_so_the_canonical_text_is_stable() {
        // If someone turns on serde_json's `preserve_order` feature, this fails loudly.
        let v: Value = serde_json::from_str(r#"{"b":1,"a":2}"#).expect("json");
        assert_eq!(v.to_string(), r#"{"a":2,"b":1}"#);
    }

    #[test]
    fn metadata_services_are_a_comma_separated_string() {
        let set = read(&[("f", flag("off", r#","metadata":{"services":"a, b,,c"}"#))]);
        assert_eq!(set["f"].services, ["a", "b", "c"]);
    }

    #[test]
    fn the_service_map_skips_notes_and_non_lists() {
        let map =
            parse_service_map(br#"{"_note":"x","a":["s1","s2"],"b":"nope","c":[]}"#).expect("map");
        assert_eq!(map.len(), 1);
        assert_eq!(map["a"], ["s1", "s2"]);
    }

    // ----- diff and describe -----

    #[test]
    fn the_same_reading_twice_is_no_change_and_edits_come_out_sorted() {
        let a = read(&[("z", flag("off", "")), ("a", flag("off", ""))]);
        assert!(diff(&a, &a).is_empty());
        let b = read(&[
            ("z", flag("on", "")),
            ("a", flag("on", "")),
            ("m", flag("off", "")),
        ]);
        let keys: Vec<String> = diff(&a, &b).into_iter().map(|e| e.key).collect();
        assert_eq!(keys, ["a", "m", "z"]);
    }

    #[test]
    fn descriptions_say_what_changed() {
        let off = read(&[("f", flag("off", ""))]);
        let on = read(&[("f", flag("50%", ""))]);
        let e = &diff(&off, &on)[0];
        assert_eq!(describe(e), "f: off -> 50%");
        let disabled = read(&[("f", flag("off", "").replace("ENABLED", "DISABLED"))]);
        assert_eq!(
            describe(&diff(&off, &disabled)[0]),
            "f: state ENABLED -> DISABLED"
        );
        let retargeted = read(&[("f", flag("off", r#","targeting":{"if":[true,"on","off"]}"#))]);
        assert_eq!(
            describe(&diff(&off, &retargeted)[0]),
            "f: targeting changed"
        );
        let new_variant = read(&[(
            "f",
            flag("off", "").replace(r#""off":false"#, r#""off":false,"x":9"#),
        )]);
        assert_eq!(
            describe(&diff(&off, &new_variant)[0]),
            "f: variants changed"
        );
        assert_eq!(describe(&diff(&FlagSet::new(), &off)[0]), "f: added");
        assert_eq!(describe(&diff(&off, &FlagSet::new())[0]), "f: removed");
    }

    #[test]
    fn a_long_description_is_cut_on_a_character_boundary() {
        let key = "é".repeat(50); // 100 bytes
        let edit = Edit {
            key,
            from: Some(setting_of(
                &serde_json::json!({"defaultVariant": "é".repeat(80)}),
            )),
            to: Some(setting_of(
                &serde_json::json!({"defaultVariant": "ü".repeat(80)}),
            )),
        };
        let d = describe(&edit);
        assert!(d.len() <= MAX_DESCRIPTION_BYTES);
        assert!(d.chars().all(|c| c != '\u{fffd}'));
    }

    // ----- the watcher: changes and reverts -----

    #[test]
    fn the_first_reading_is_the_starting_point_and_makes_no_change() {
        let mut w = watcher(&[("pay", flag("off", ""))]);
        let mut id = 1;
        assert!(step(&mut w, &[("pay", flag("off", ""))], 100, &mut id).is_empty());
    }

    #[test]
    fn a_flip_and_a_flip_back_are_two_changes_and_the_second_undoes_the_first() {
        let mut w = watcher(&[("pay", flag("off", ""))]);
        let mut id = 1;
        let on = step(&mut w, &[("pay", flag("50%", ""))], 100, &mut id);
        assert_eq!(on.len(), 1);
        assert_eq!(on[0].description, "pay: off -> 50%");
        assert_eq!(on[0].reverts, None);
        assert_eq!(on[0].source, Some(ChangeSource::FlagWatcher));
        assert_eq!(on[0].services, vec![ServiceId::new("payment")]);
        let off = step(&mut w, &[("pay", flag("off", ""))], 180, &mut id);
        assert_eq!(off[0].reverts, Some(ChangeId::new("chg-1")));
    }

    #[test]
    fn a_fault_in_stages_is_undone_by_the_change_that_started_it_not_the_last_stage() {
        // off -> 25 -> 75 -> off: the last step goes back to "off", which is where the FIRST
        // change started from.
        let mut w = watcher(&[("pay", flag("off", ""))]);
        let mut id = 1;
        step(&mut w, &[("pay", flag("25%", ""))], 100, &mut id);
        step(&mut w, &[("pay", flag("75%", ""))], 160, &mut id);
        let back = step(&mut w, &[("pay", flag("off", ""))], 220, &mut id);
        assert_eq!(back[0].reverts, Some(ChangeId::new("chg-1")));
    }

    #[test]
    fn a_flapping_flag_links_each_undo_to_its_own_change_and_never_undoes_an_undo() {
        // off -> on (chg-1), on -> off (chg-2, undoes 1), off -> on (chg-3), on -> off (chg-4, undoes 3)
        let mut w = watcher(&[("pay", flag("off", ""))]);
        let mut id = 1;
        let steps = [("50%", 100), ("off", 140), ("50%", 180), ("off", 220)];
        let reverts: Vec<Option<ChangeId>> = steps
            .iter()
            .map(|(v, t)| {
                step(&mut w, &[("pay", flag(v, ""))], *t, &mut id)
                    .remove(0)
                    .reverts
            })
            .collect();
        assert_eq!(
            reverts,
            [
                None,
                Some(ChangeId::new("chg-1")),
                None,
                Some(ChangeId::new("chg-3"))
            ]
        );
    }

    #[test]
    fn an_undo_in_the_same_second_is_placed_one_second_after_what_it_undoes() {
        let mut w = watcher(&[("pay", flag("off", ""))]);
        let mut id = 1;
        step(&mut w, &[("pay", flag("50%", ""))], 100, &mut id);
        let back = step(&mut w, &[("pay", flag("off", ""))], 100, &mut id);
        assert_eq!(back[0].at_unix_secs, Some(101));
    }

    #[test]
    fn two_flags_changing_together_are_two_changes_in_key_order() {
        let mut w = watcher(&[("pay", flag("off", "")), ("ad", flag("off", ""))]);
        let mut id = 1;
        let both = step(
            &mut w,
            &[("pay", flag("50%", "")), ("ad", flag("on", ""))],
            100,
            &mut id,
        );
        let names: Vec<&str> = both.iter().map(|d| d.description.as_str()).collect();
        assert_eq!(names, ["ad: off -> on", "pay: off -> 50%"]);
    }

    #[test]
    fn a_flag_with_no_known_service_is_skipped_and_warned_about_once() {
        let mut w = watcher(&[("mystery", flag("off", ""))]);
        let next = read(&[("mystery", flag("on", ""))]);
        let mut first = w.plan(&next, 100);
        let Some(Planned::NoServices { edit, first_time }) = first.pop() else {
            panic!("expected a NoServices plan");
        };
        assert!(first_time);
        assert_eq!(edit.key, "mystery");
        // Settle it as "skipped for good" and change it again: the warning is not repeated.
        w.settled(&edit, None);
        let mut again = w.plan(&read(&[("mystery", flag("off", ""))]), 160);
        let Some(Planned::NoServices { first_time, .. }) = again.pop() else {
            panic!("expected a NoServices plan");
        };
        assert!(!first_time);
    }

    #[test]
    fn services_named_in_the_file_win_over_the_map() {
        let mut w = watcher(&[(
            "pay",
            flag("off", r#","metadata":{"services":"checkout, payment"}"#),
        )]);
        let mut id = 1;
        let d = step(
            &mut w,
            &[(
                "pay",
                flag("50%", r#","metadata":{"services":"checkout, payment"}"#),
            )],
            100,
            &mut id,
        );
        assert_eq!(
            d[0].services,
            vec![ServiceId::new("checkout"), ServiceId::new("payment")]
        );
    }

    #[test]
    fn an_edit_that_could_not_be_queued_is_planned_again_next_tick() {
        let mut w = watcher(&[("pay", flag("off", ""))]);
        let next = read(&[("pay", flag("50%", ""))]);
        assert_eq!(w.plan(&next, 100).len(), 1);
        // No `settled` call (the queue had no room): the same edit comes back.
        assert_eq!(w.plan(&next, 101).len(), 1);
        let Planned::Send { edit, .. } = w.plan(&next, 102).remove(0) else {
            unreachable!()
        };
        w.settled(&edit, Some((ChangeId::new("chg-1"), 102, None)));
        assert!(w.plan(&next, 103).is_empty());
    }

    // ----- property: the changes the watcher makes are always accepted by the recorder -----

    mod properties {
        use proptest::prelude::*;

        use super::*;
        use crate::aggregate::Aggregator;
        use crate::config::Limits;

        proptest! {
            /// Why "the latest open change" and "the oldest open change" give the same answer:
            /// at any moment, the open (not undone, not an undoing) changes of one flag all
            /// started from DIFFERENT settings. A second change cannot start from the same
            /// setting while the first is still open, because the flag would have had to go
            /// back to that setting, and going back is exactly what closes the first.
            #[test]
            fn open_changes_of_a_flag_never_share_a_starting_setting(
                moves in proptest::collection::vec((0_usize..4, 0_i64..3), 1..60),
            ) {
                let variants = ["off", "a", "b", "c"];
                let mut map = BTreeMap::new();
                map.insert("pay".to_owned(), vec!["payment".to_owned()]);
                let mut w = FlagWatcher::new(read(&[("pay", flag("off", ""))]), map);
                let mut now = 1_700_000_000_i64;
                let mut id = 1_u32;
                for (to, gap) in moves {
                    now += gap;
                    for planned in w.plan(&read(&[("pay", flag(variants[to], ""))]), now) {
                        if let Planned::Send { edit, draft } = planned {
                            let reverts = draft.reverts.clone();
                            w.settled(&edit, Some((ChangeId::new(format!("chg-{id}")), now, reverts)));
                            id += 1;
                        }
                    }
                    let open: Vec<&Option<String>> = w
                        .history
                        .per_flag
                        .get("pay")
                        .map(|list| list.iter().filter(|c| !c.is_revert && !c.undone).map(|c| &c.from).collect())
                        .unwrap_or_default();
                    let distinct: BTreeSet<&Option<String>> = open.iter().copied().collect();
                    prop_assert_eq!(open.len(), distinct.len());
                }
            }

            /// Whatever sequence of edits a person makes to a few flags, every change the
            /// watcher produces passes the SAME rules the recorder applies to any change
            /// (existing and strictly earlier revert targets, never undone twice, valid
            /// services). So an export can never fail because of the watcher.
            #[test]
            fn every_change_the_watcher_makes_is_accepted_by_the_aggregator(
                moves in proptest::collection::vec((0_usize..3, 0_usize..4, 0_i64..4), 1..40),
            ) {
                let variants = ["off", "a", "b", "c"];
                let keys = ["pay", "ad", "cart"];
                let mut state = [0_usize; 3];
                let initial: Vec<(&str, String)> = keys.iter().map(|k| (*k, flag("off", ""))).collect();
                let mut map = BTreeMap::new();
                for k in keys { map.insert(k.to_owned(), vec![format!("svc-{k}")]); }
                let mut w = FlagWatcher::new(read(&initial), map);
                let mut agg = Aggregator::new(Limits::default());
                let mut now = 1_700_000_000_i64;
                for (which, to, gap) in moves {
                    state[which] = to;
                    now += gap;
                    let reading: Vec<(&str, String)> =
                        keys.iter().enumerate().map(|(i, k)| (*k, flag(variants[state[i]], ""))).collect();
                    for planned in w.plan(&read(&reading), now) {
                        if let Planned::Send { edit, draft } = planned {
                            let reverts = draft.reverts.clone();
                            let result = agg.add_change(now, draft);
                            prop_assert!(result.is_ok(), "refused: {:?}", result.err());
                            let event = result.expect("checked");
                            w.settled(&edit, Some((event.id, event.at_unix_secs, reverts)));
                        }
                    }
                }
            }
        }
    }
}
