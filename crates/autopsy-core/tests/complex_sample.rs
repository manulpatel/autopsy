//! The shipped `complex-outage` sample: two services break, one in two stages,
//! and the cause of the second is rolled back. The three sample postmortems
//! must get the verdicts the viewer promises.
#[cfg(test)]
mod complex_sample {
    use autopsy_core::claims::{ClaimResult, Status};
    use autopsy_core::{analyze, check_postmortem, decode, parse_postmortem};

    const BUNDLE: &[u8] = include_bytes!("../../../web/public/samples/complex-outage.autopsy");
    const HONEST: &[u8] = include_bytes!("../../../web/public/samples/complex-outage.honest.json");
    const TAMPERED: &[u8] =
        include_bytes!("../../../web/public/samples/complex-outage.tampered.json");
    const WORDING_LIE: &[u8] =
        include_bytes!("../../../web/public/samples/complex-outage.wording-lie.json");

    fn results(postmortem: &[u8]) -> Vec<ClaimResult> {
        let bundle = decode(BUNDLE).expect("sample decodes");
        let report = analyze(&bundle, &[]);
        let postmortem = parse_postmortem(postmortem).expect("sample postmortem parses");
        check_postmortem(&report, &postmortem)
    }

    fn count(results: &[ClaimResult], status: Status) -> usize {
        results.iter().filter(|r| r.status == status).count()
    }

    #[test]
    fn the_engine_finds_two_sites_and_the_revert() {
        let bundle = decode(BUNDLE).expect("sample decodes");
        let report = analyze(&bundle, &[]);
        assert_eq!(report.sites.len(), 2);
        let steps: Vec<usize> = report.sites.iter().map(|s| s.steps.len()).collect();
        assert_eq!(steps, vec![2, 2]);
    }

    #[test]
    fn the_honest_postmortem_is_all_supported_with_matching_words() {
        let r = results(HONEST);
        assert_eq!(r.len(), 6);
        assert_eq!(count(&r, Status::Supported), 6);
        assert!(r.iter().all(|c| c.wording.detail.is_empty()
            || c.wording.status == autopsy_core::WordingStatus::Matches));
    }

    #[test]
    fn the_tampered_postmortem_is_mostly_contradicted() {
        let r = results(TAMPERED);
        assert_eq!(count(&r, Status::Supported), 1);
        assert_eq!(count(&r, Status::Contradicted), 3);
        assert_eq!(count(&r, Status::Unverifiable), 1);
    }

    #[test]
    fn the_wording_lie_is_supported_but_every_sentence_mismatches() {
        let r = results(WORDING_LIE);
        assert_eq!(count(&r, Status::Supported), 6);
        let bad = r
            .iter()
            .filter(|c| c.wording.status == autopsy_core::WordingStatus::Mismatch)
            .count();
        assert_eq!(bad, 6);
    }
}
