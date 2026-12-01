//! The browser-facing API. A thin wrapper: all real logic lives in
//! `autopsy-core`. Every function takes bytes or text and returns JSON text,
//! so the JavaScript side only needs `JSON.parse` (no custom glue types).
//!
//! The work is done by plain functions returning `Result<String, String>`
//! so they can be tested natively; the `#[wasm_bindgen]` functions only
//! convert the error message into a JavaScript exception.

use autopsy_core::{analyze, check_postmortem, decode, parse_postmortem, to_markdown, ChangeId};
use wasm_bindgen::prelude::*;

/// `["chg-1","chg-2"]` -> change ids. An empty string means "none".
fn parse_excluded(json: &str) -> Result<Vec<ChangeId>, String> {
    if json.trim().is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<String> = serde_json::from_str(json)
        .map_err(|e| format!("excluded must be a JSON array of strings: {e}"))?;
    Ok(ids.into_iter().map(ChangeId::new).collect())
}

fn to_json<T: serde::Serialize>(value: &T) -> Result<String, String> {
    serde_json::to_string(value).map_err(|e| format!("could not write JSON: {e}"))
}

/// The whole validated bundle as JSON (for drawing the graph and timeline).
pub fn inspect_inner(bytes: &[u8]) -> Result<String, String> {
    let bundle = decode(bytes).map_err(|e| e.to_string())?;
    to_json(&bundle)
}

/// The analysis report as JSON.
pub fn analyze_inner(bytes: &[u8], excluded_json: &str) -> Result<String, String> {
    let bundle = decode(bytes).map_err(|e| e.to_string())?;
    let excluded = parse_excluded(excluded_json)?;
    to_json(&analyze(&bundle, &excluded))
}

/// Check an AI-written postmortem against a bundle; returns one verdict per claim.
pub fn check_inner(
    bytes: &[u8],
    postmortem_json: &str,
    excluded_json: &str,
) -> Result<String, String> {
    let bundle = decode(bytes).map_err(|e| e.to_string())?;
    let excluded = parse_excluded(excluded_json)?;
    let postmortem = parse_postmortem(postmortem_json.as_bytes()).map_err(|e| e.to_string())?;
    let report = analyze(&bundle, &excluded);
    to_json(&check_postmortem(&report, &postmortem))
}

/// The incident as a Markdown document (spec 11), returned as a JSON string.
///
/// `postmortem_json` empty means "no postmortem": the viewer has already put a
/// postmortem stored in the bundle into its text box, so the box is the one
/// source of truth and clearing it really removes the claims.
pub fn markdown_inner(
    bytes: &[u8],
    postmortem_json: &str,
    excluded_json: &str,
) -> Result<String, String> {
    let bundle = decode(bytes).map_err(|e| e.to_string())?;
    let excluded = parse_excluded(excluded_json)?;
    let postmortem = if postmortem_json.trim().is_empty() {
        None
    } else {
        Some(parse_postmortem(postmortem_json.as_bytes()).map_err(|e| e.to_string())?)
    };
    let report = analyze(&bundle, &excluded);
    to_json(&to_markdown(&report, &bundle, postmortem.as_ref()))
}

/// Read a `.autopsy` file and return the bundle as JSON text.
#[wasm_bindgen]
pub fn inspect_bundle(bytes: &[u8]) -> Result<String, JsError> {
    inspect_inner(bytes).map_err(|m| JsError::new(&m))
}

/// Analyze a `.autopsy` file. `excluded_json` is a JSON array of change ids.
#[wasm_bindgen]
pub fn analyze_bundle(bytes: &[u8], excluded_json: &str) -> Result<String, JsError> {
    analyze_inner(bytes, excluded_json).map_err(|m| JsError::new(&m))
}

/// Check a postmortem (JSON text) against a `.autopsy` file.
#[wasm_bindgen]
pub fn check_claims(
    bytes: &[u8],
    postmortem_json: &str,
    excluded_json: &str,
) -> Result<String, JsError> {
    check_inner(bytes, postmortem_json, excluded_json).map_err(|m| JsError::new(&m))
}

/// The incident as Markdown, as a JSON string. An empty `postmortem_json` means no claims.
#[wasm_bindgen]
pub fn markdown_report(
    bytes: &[u8],
    postmortem_json: &str,
    excluded_json: &str,
) -> Result<String, JsError> {
    markdown_inner(bytes, postmortem_json, excluded_json).map_err(|m| JsError::new(&m))
}

/// Which engine build is running (shown in the page footer).
#[wasm_bindgen]
pub fn engine_version() -> String {
    format!(
        "autopsy-core (bundle format v{})",
        autopsy_core::BUNDLE_FORMAT_VERSION
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopsy_core::synth::{generate, SynthConfig};

    fn sample() -> Vec<u8> {
        // `synth` is enabled for tests only, through dev-dependencies.
        generate(&SynthConfig::default())
            .expect("valid config")
            .bundle
            .encode()
            .expect("encodes")
    }

    #[test]
    fn analyze_returns_report_json() {
        let json = analyze_inner(&sample(), "").expect("works");
        let v: serde_json::Value = serde_json::from_str(&json).expect("is JSON");
        assert!(v["ranking"][0]["change"].is_string());
        assert!(v["root_candidates"]
            .as_array()
            .is_some_and(|a| a.len() == 1));
    }

    #[test]
    fn excluding_a_change_is_passed_through() {
        let first: serde_json::Value =
            serde_json::from_str(&analyze_inner(&sample(), "").expect("works")).expect("json");
        let top = first["ranking"][0]["change"]
            .as_str()
            .expect("id")
            .to_owned();
        let excluded = format!("[\"{top}\"]");
        let second: serde_json::Value =
            serde_json::from_str(&analyze_inner(&sample(), &excluded).expect("works"))
                .expect("json");
        assert!(second["ranking"]
            .as_array()
            .expect("array")
            .iter()
            .all(|r| r["change"] != top.as_str()));
    }

    #[test]
    fn bad_input_gives_messages_not_panics() {
        assert!(analyze_inner(b"not a bundle", "").is_err());
        assert!(analyze_inner(&sample(), "{oops").is_err());
        assert!(check_inner(&sample(), "not json", "").is_err());
        assert!(inspect_inner(&[]).is_err());
    }

    #[test]
    fn markdown_crosses_the_boundary_as_a_json_string() {
        let json = markdown_inner(&sample(), "", "").expect("works");
        let md: String = serde_json::from_str(&json).expect("a JSON string");
        assert!(md.starts_with("# Autopsy incident report\n"));
        assert!(md.contains("No postmortem was attached"));
        let report: serde_json::Value =
            serde_json::from_str(&analyze_inner(&sample(), "").expect("works")).expect("json");
        let top = report["ranking"][0]["change"].as_str().expect("id");
        let pm = format!(
            r#"{{"title":"t","claims":[{{"text":"{top} did it.","check":{{"type":"top_change","change_id":"{top}"}}}}]}}"#
        );
        let with_claims: String =
            serde_json::from_str(&markdown_inner(&sample(), &pm, "").expect("works")).expect("str");
        assert!(with_claims.contains("| SUPPORTED |"));
        let excluded = format!("[\"{top}\"]");
        let without_top: String =
            serde_json::from_str(&markdown_inner(&sample(), "", &excluded).expect("works"))
                .expect("str");
        assert!(without_top.contains(&format!("- Excluded by the reader: {top}.")));
        assert!(markdown_inner(&sample(), "not json", "").is_err());
        assert!(markdown_inner(b"not a bundle", "", "").is_err());
    }

    #[test]
    fn inspect_returns_the_bundle() {
        let v: serde_json::Value =
            serde_json::from_str(&inspect_inner(&sample()).expect("works")).expect("json");
        assert_eq!(v["version"], 1);
        assert!(v["series"].as_array().is_some_and(|a| !a.is_empty()));
    }

    #[test]
    fn claims_are_checked() {
        let report: serde_json::Value =
            serde_json::from_str(&analyze_inner(&sample(), "").expect("works")).expect("json");
        let top = report["ranking"][0]["change"].as_str().expect("id");
        let pm = format!(
            r#"{{"title":"t","claims":[{{"text":"x","check":{{"type":"top_change","change_id":"{top}"}}}},
                 {{"text":"y","check":{{"type":"top_change","change_id":"chg-999"}}}}]}}"#
        );
        let out: serde_json::Value =
            serde_json::from_str(&check_inner(&sample(), &pm, "").expect("works")).expect("json");
        assert_eq!(out[0]["status"], "supported");
        assert_eq!(out[1]["status"], "unverifiable");
        // The wording field crosses the WebAssembly boundary as JSON too.
        // "x" names no change, so there is nothing to compare.
        assert_eq!(out[0]["wording"]["status"], "not_checked");
        assert!(out[0]["wording"]["detail"].is_string());
    }

    #[test]
    fn the_site_claims_and_the_sites_cross_the_boundary_as_json() {
        let report: serde_json::Value =
            serde_json::from_str(&analyze_inner(&sample(), "").expect("works")).expect("json");
        // The new report fields are in the JSON.
        assert_eq!(report["sites"].as_array().map(Vec::len), Some(1));
        assert!(report["sites"][0]["steps"].is_array());
        assert!(report["ranking"][0]["explains"].is_array());
        let root = report["sites"][0]["service"].as_str().expect("service");
        let top = report["ranking"][0]["change"].as_str().expect("id");
        let pm = format!(
            r#"{{"title":"t","claims":[
                {{"text":"{root} broke.","check":{{"type":"fault_site","service":"{root}"}}}},
                {{"text":"{top} did it to {root}.","check":{{"type":"site_cause","service":"{root}","change_id":"{top}"}}}}]}}"#
        );
        let out: serde_json::Value =
            serde_json::from_str(&check_inner(&sample(), &pm, "").expect("works")).expect("json");
        assert_eq!(out[0]["status"], "supported");
        assert_eq!(out[1]["status"], "supported");
        assert_eq!(out[1]["wording"]["status"], "matches");
    }

    #[test]
    fn a_wrong_sentence_shows_up_as_a_wording_mismatch() {
        let report: serde_json::Value =
            serde_json::from_str(&analyze_inner(&sample(), "").expect("works")).expect("json");
        let top = report["ranking"][0]["change"].as_str().expect("id");
        let other = report["unranked"][0]["change"].as_str().expect("decoy");
        let pm = format!(
            r#"{{"title":"t","claims":[{{"text":"{other} did it.","check":{{"type":"top_change","change_id":"{top}"}}}}]}}"#
        );
        let out: serde_json::Value =
            serde_json::from_str(&check_inner(&sample(), &pm, "").expect("works")).expect("json");
        assert_eq!(out[0]["status"], "supported"); // the check is right
        assert_eq!(out[0]["wording"]["status"], "mismatch"); // the sentence is not
    }
}
