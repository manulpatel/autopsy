# Autopsy

**AI postmortems where every claim is checked against the evidence.**
A flight recorder for microservice incidents: record an incident into one small
file, let an AI (Kiro) investigate and write the postmortem, and have a Rust
engine, running in your browser as WebAssembly, check every claim.

> Kiroween 2026 · Frankenstein category · work in progress

## What works today
- `.autopsy` bundle: a compact, validated, versioned incident file (about 40 KB for the 8-service sample).
- **Analysis engine** (Rust, deterministic): finds the service that broke first and ranks the changes that could have caused it, with numbers as proof.
- **Claim checker**: each claim in an AI postmortem is `supported`, `contradicted` or `unverifiable`, with the real numbers.
- **Wording check**: a separate field says whether the claim's sentence agrees with its own check (`matches`, `mismatch`, `not_checked`). A claim can be supported and still carry a wording mismatch, for example "errors reached 12%" next to a check of 31%. The verdict never depends on the sentence.
- **Browser viewer**: the same engine as WebAssembly, no server. Service map, time slider, suspects, evidence, claims.
- **Several culprits**: the engine reports each service that broke on its own as a *fault site*, with its own suspects, its own steps (lasting jumps or drops in the error rate, each tied to the changes just before it) and, when a change was later undone, revert evidence (did the error rate go back down?).
- **More claim kinds**: `fault_site`, `site_cause`, `step_rise` and `recovered_after_revert`, checked the same way as the older ones.
- **Fake-incident generator** with a known cause and decoys, used to test the engine. Scenarios: `single`, `two-sites`, `stepwise`, `shared-change`, `reverted-full`, `reverted-partial`, `complex`.
- `autopsy-recorder analyze` command-line tool.

## Not built yet
- OTLP receiver that records real OpenTelemetry Demo traffic (spec 05: requirements and design written in `.kiro/specs/05-otlp-receiver/`, code not started).
- MCP server so Kiro writes the postmortem itself.
- Deploy to GitHub Pages has not been run yet.
- Sample incidents are synthetic; thresholds are not yet tuned on real recordings.

## Try it
```bash
rustup target add wasm32-unknown-unknown

# Rust: tests, lint, and the analyzer on a sample
cargo test --workspace --all-features
cargo run -p autopsy-recorder -- analyze web/public/samples/shop-outage.autopsy \
    --postmortem web/public/samples/shop-outage.tampered.json
# same incident, right checks but wrong sentences: 5 supported, 5 wording mismatches
cargo run -p autopsy-recorder -- analyze web/public/samples/shop-outage.autopsy \
    --postmortem web/public/samples/shop-outage.wording-lie.json

# Make a new fake incident (known cause) and a sample postmortem
cargo run -p autopsy-core --features synth --example synth -- --seed 7 \
    --out my.autopsy --postmortem my.pm.json [--tampered | --wording-lie]
# Incidents with several culprits (answer key printed): two-sites, stepwise, shared-change,
# reverted-full, reverted-partial, complex (the last one also writes a two-site postmortem)
cargo run -p autopsy-core --features synth --example synth -- --seed 4 --services 10 \
    --buckets 100 --fault-bucket 40 --scenario two-sites --out two.autopsy [--noise 130]

# The browser viewer (needs the wasm-bindgen CLI; the script prints which version)
./scripts/build-wasm.sh
cd web && npm install && npm start
```

## Layout
| Path | What |
|---|---|
| `crates/autopsy-core` | Pure Rust: model, histogram, bundle codec, `analysis.rs`, `claims.rs`, `synth.rs` (feature) |
| `crates/autopsy-wasm` | Thin browser wrapper (wasm-bindgen) |
| `crates/autopsy-recorder` | Command-line tool; OTLP receiver comes later |
| `web/` | Vite + React + TypeScript static viewer |
| `scripts/build-wasm.sh` | Rust -> `.wasm` -> JavaScript glue |
| `scripts/browser-check.mjs` | Drives headless Chrome against the built site and asserts what the page shows |
| `.kiro/` | Specs, steering, hooks, custom agent (kept in the repo on purpose) |

## Honest limits
Ranking is a hypothesis with evidence, not proof of cause. "Rule out" re-ranks
the other suspects; it does not simulate a world without that change. The engine
checks each claim's structured assertion. A separate wording check compares the sentence with that assertion, but only for numbers, times and names.
The wording check does not catch a wrong direction ("errors fell" next to a rising number),
negation ("did not fail") or vague sentences, and one right figure next to a wrong one still passes.
It reads UTC clock times only.

Limits of the several-culprit analysis:
- A culprit hidden behind a victim is not found: a service only counts as a fault site when none of the services it calls is broken too.
- Steps use the error rate only. A latency-only fault has a site but no steps.
- Ramps, and jumps smaller than 10 percentage points, are not found as steps.
- Two changes that land in the same window can be blamed for a joint step; the engine lists both and does not split it.
- Interaction effects (two changes that only break things together) are not modelled.
- The thresholds were tuned on synthetic incidents, not on real recordings.
- Revert evidence can be a coincidence: the service may have recovered for another reason at the same moment. It raises a suspect, it does not prove it.

## License
MIT
