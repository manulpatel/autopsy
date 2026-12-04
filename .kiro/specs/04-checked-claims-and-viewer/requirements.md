# Requirements: 04 — Checked claims, browser engine, viewer

## Introduction
An AI (Kiro, later through an MCP server) writes a postmortem. Each claim has a
sentence and a structured assertion. The engine checks every assertion against
the bundle and returns supported / contradicted / unverifiable. The same engine
runs in the browser as WebAssembly, in a static site that needs no server and no
API key.

## Requirements

### R1 — Postmortem format
1. A postmortem SHALL be `{ title, claims: [{ text, check }] }` where `check` is one of: `root_cause{service}`, `top_change{change_id}`, `error_rate{service, phase, per_mille, tolerance_per_mille}`, `onset{service, at_unix_secs, tolerance_secs}`.
2. Parsing SHALL reject: input over 1 MiB, more than 100 claims, text over 600 bytes, per_mille over 1000, an error-rate tolerance over 100 per mille, a time tolerance outside 0..=60 s. (A claim with unlimited tolerance would pass anything.)

### R2 — Verdicts
1. `root_cause`: supported if the service is the top-ranked change's service (or the first root candidate when nothing is ranked); contradicted otherwise, with the reason; unverifiable if the service is unknown or no incident was found.
2. `top_change`: supported if it is ranked first; contradicted otherwise, saying what is first and why the claimed one is not; unverifiable if the id is unknown or nothing is ranked.
3. `error_rate`: supported if the bundle's pooled rate for that phase is within tolerance; contradicted otherwise; unverifiable without an incident, without traffic, or for an unknown service.
4. `onset`: supported if the claimed time falls inside the service's onset bucket plus tolerance; contradicted if it does not, or if the service never left its normal range.
5. Every verdict SHALL carry a plain-language detail with the real numbers.

### R3 — Browser engine
1. A wasm crate SHALL expose `inspect_bundle`, `analyze_bundle`, `check_claims`, `engine_version`, each taking bytes/text and returning JSON text.
2. Bad input SHALL produce a JavaScript exception with a message, never a crash.
3. The browser build SHALL NOT include the synthetic generator.
4. Native and WebAssembly SHALL give identical reports for the same file.

### R4 — Viewer
1. THE page SHALL be fully static (no server calls except fetching its own sample files).
2. THE page SHALL open a `.autopsy` file and an optional postmortem JSON by drag-and-drop or file picker, and offer bundled samples.
3. THE page SHALL show: the verdict headline, a service call graph colored by error rate at a chosen time, a time slider with change markers and an error chart, ranked suspects with "rule out", per-service evidence with example trace ids, and the claim verdicts.
4. Editing the postmortem JSON SHALL re-check all claims immediately.
5. A corrupt file SHALL show an error message and leave the page usable.

### R5 — Deployment
1. A workflow SHALL build the engine and the site and publish to GitHub Pages. (Later replaced by a direct upload to Cloudflare Pages: README, "Hosting the viewer".)

### Known limits
- The engine verifies the structured assertion, not the prose. The UI shows both; a sentence that disagrees with its assertion is only visible to a human reader.
- Four claim kinds only.
- Sample postmortems are templated, not AI-written. The AI-written path (MCP) is not built yet.
