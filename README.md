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
- **Fake-incident generator** with a known cause and decoys, used to test the engine.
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
# Incidents with several culprits (answer key printed): two-sites, stepwise, shared-change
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

## License
MIT
