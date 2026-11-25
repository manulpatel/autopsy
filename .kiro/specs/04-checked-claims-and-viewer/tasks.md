# Tasks: 04 — Checked claims, browser engine, viewer

- [x] 1. `claims.rs`: Postmortem/Claim/Check types, parsing with limits, `check_postmortem`
- [x] 2. Claim tests: parsing limits, each verdict kind, no-incident cases
- [x] 3. `autopsy-wasm` crate + `scripts/build-wasm.sh` (CLI/crate version guard)
- [x] 4. Verified in Node: wasm report deep-equals native report; garbage input gives a message
- [x] 5. `web/`: graph layout, time slider, suspects, evidence, claims panel (9 unit tests)
- [x] 6. Verified in headless Chrome: engine starts, claims check, editing flips a verdict, rule-out re-ranks, corrupt file shows an error, no console errors
- [x] 7. `recorder analyze` command-line tool (same engine, for terminals and Kiro CLI)
- [x] 8. `.github/workflows/pages.yml` written
- [ ] 9. Pages deploy actually run on GitHub (needs the repo; untested)
- [ ] 10. MCP server so Kiro writes the postmortem (next)
- [ ] 11. Show the checked assertion next to the sentence in the UI (prose/assertion gap)
