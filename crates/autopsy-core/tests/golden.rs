//! Golden tests: what the engine says about the two shipped sample incidents
//! must not change by accident.
//!
//! The files in `tests/golden/` were written by the engine BEFORE spec 07
//! (several culprits) and are never regenerated to make a test pass. A test
//! here compares today's report and today's claim results with them. Fields
//! that spec 07 ADDS are removed from today's output first (`strip_new_fields`),
//! so an incident with one culprit must give exactly the old answer.
//!
//! The samples are included into the test binary at compile time
//! (`include_bytes!`), so the test needs no file access at run time.

#[cfg(test)]
mod golden {
    use autopsy_core::{analyze, check_postmortem, decode, parse_postmortem};
    use serde_json::Value;

    const SHOP_BUNDLE: &[u8] = include_bytes!("../../../web/public/samples/shop-outage.autopsy");
    const SHOP_GOLDEN: &str = include_str!("golden/shop-outage.json");
    const SHOP_POSTMORTEMS: [(&str, &[u8]); 3] = [
        (
            "honest",
            include_bytes!("../../../web/public/samples/shop-outage.honest.json"),
        ),
        (
            "tampered",
            include_bytes!("../../../web/public/samples/shop-outage.tampered.json"),
        ),
        (
            "wording-lie",
            include_bytes!("../../../web/public/samples/shop-outage.wording-lie.json"),
        ),
    ];

    const BIG_BUNDLE: &[u8] = include_bytes!("../../../web/public/samples/big-outage.autopsy");
    const BIG_GOLDEN: &str = include_str!("golden/big-outage.json");
    const BIG_POSTMORTEMS: [(&str, &[u8]); 3] = [
        (
            "honest",
            include_bytes!("../../../web/public/samples/big-outage.honest.json"),
        ),
        (
            "tampered",
            include_bytes!("../../../web/public/samples/big-outage.tampered.json"),
        ),
        (
            "wording-lie",
            include_bytes!("../../../web/public/samples/big-outage.wording-lie.json"),
        ),
    ];

    /// Remove what specs 07 and 09 add (`sites`, `judgement`, and `touches`,
    /// `explains` and `evidence` on each ranked change), so the rest can be
    /// compared with the old answer. The golden FILES are not touched.
    fn strip_new_fields(report: &mut Value) {
        if let Some(object) = report.as_object_mut() {
            object.remove("sites");
            object.remove("judgement");
            if let Some(Value::Array(ranking)) = object.get_mut("ranking") {
                for entry in ranking {
                    if let Some(entry) = entry.as_object_mut() {
                        entry.remove("touches");
                        entry.remove("explains");
                        entry.remove("evidence");
                    }
                }
            }
        }
    }

    fn todays_report(bundle_bytes: &[u8]) -> (autopsy_core::Report, Value) {
        let bundle = decode(bundle_bytes).expect("the shipped sample decodes");
        let report = analyze(&bundle, &[]);
        let mut json = serde_json::to_value(&report).expect("a report serializes");
        strip_new_fields(&mut json);
        (report, json)
    }

    fn check_sample(bundle_bytes: &[u8], golden_text: &str, postmortems: [(&str, &[u8]); 3]) {
        let golden: Value = serde_json::from_str(golden_text).expect("golden file is JSON");
        let (report, todays) = todays_report(bundle_bytes);
        assert_eq!(todays, golden["report"], "the report changed");

        for (name, bytes) in postmortems {
            let postmortem = parse_postmortem(bytes).expect("the shipped postmortem parses");
            let results = check_postmortem(&report, &postmortem);
            let got = serde_json::to_value(&results).expect("results serialize");
            assert_eq!(
                got, golden["claims"][name],
                "claim results changed for {name}"
            );
        }
    }

    #[test]
    fn the_shop_outage_answers_are_unchanged() {
        check_sample(SHOP_BUNDLE, SHOP_GOLDEN, SHOP_POSTMORTEMS);
    }

    #[test]
    fn the_big_outage_answers_are_unchanged() {
        check_sample(BIG_BUNDLE, BIG_GOLDEN, BIG_POSTMORTEMS);
    }

    /// Guards against the test comparing a thing with itself: a changed score
    /// must be noticed.
    #[test]
    fn a_changed_report_is_detected() {
        let golden: Value = serde_json::from_str(SHOP_GOLDEN).expect("golden file is JSON");
        let (_, mut todays) = todays_report(SHOP_BUNDLE);
        assert_eq!(todays, golden["report"]);
        let score = todays["ranking"][0]["score"]
            .as_u64()
            .expect("the top suspect has a score");
        todays["ranking"][0]["score"] = Value::from(score + 1);
        assert_ne!(todays, golden["report"]);
    }

    #[test]
    fn the_golden_files_describe_what_the_samples_were_built_to_show() {
        // Facts from the sample's design, so a mistaken golden is noticed too.
        let golden: Value = serde_json::from_str(SHOP_GOLDEN).expect("golden file is JSON");
        assert_eq!(golden["report"]["root_candidates"][0], "frontend");
        assert_eq!(golden["report"]["ranking"][0]["change"], "chg-2");
        assert_eq!(golden["report"]["ranking"][0]["score"], 535);
        assert_eq!(golden["claims"]["honest"].as_array().map(Vec::len), Some(5));
        assert_eq!(
            golden["claims"]["tampered"].as_array().map(Vec::len),
            Some(4)
        );
    }
}
