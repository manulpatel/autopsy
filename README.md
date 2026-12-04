# Autopsy

![Autopsy: an AI wrote your postmortem. Is it true?](docs/img/banner.png)

**AI postmortems where every claim is checked against the evidence.**
A flight recorder for microservice incidents: record an incident into one small
file, let an AI (Kiro) investigate and write the postmortem, and have a Rust
engine, running in your browser as WebAssembly, check every claim.

> Kiroween 2026 · Frankenstein category · **Live: https://autopsy-postmortem.pages.dev**

![The landing page: an AI wrote your postmortem, is it true?](docs/img/landing.png)

![A case: what happened, then every claim checked against the recording](docs/img/case.png)

![A draft written from memory: three claims contradicted by the recording, one unverifiable](docs/img/wrong-claim.png)

Design rules: [`docs/DESIGN.md`](docs/DESIGN.md).

## What works today
- `.autopsy` bundle: a compact, validated, versioned incident file (about 40 KB for the 8-service sample).
- **Analysis engine** (Rust, deterministic): finds the service that broke first and ranks the changes that could have caused it, with numbers as proof.
- **Claim checker**: each claim in an AI postmortem is `supported`, `contradicted` or `unverifiable`, with the real numbers.
- **Wording check**: a separate field says whether the claim's sentence agrees with its own check (`matches`, `mismatch`, `not_checked`). A claim can be supported and still carry a wording mismatch, for example "errors reached 12%" next to a check of 31%. The verdict never depends on the sentence.
- **Browser viewer**: the same engine as WebAssembly, no server. The incident as a spectrogram of every service, the claim score beside the verdict, the checked claims, suspect changes, a service map with an error-rate chart and time slider, and the numbers for each service. Its Kiroween look and rules: spec 16 and [`docs/DESIGN.md`](docs/DESIGN.md).
- **Several culprits**: the engine reports each service that broke on its own as a *fault site*, with its own suspects, its own steps (lasting jumps or drops in the error rate, each tied to the changes just before it) and, when a change was later undone, revert evidence (did the error rate go back down?).
- **More claim kinds**: `fault_site`, `site_cause`, `step_rise` and `recovered_after_revert`, checked the same way as the older ones.
- **Fake-incident generator** with a known cause and decoys, used to test the engine. Scenarios: `single`, `two-sites`, `stepwise`, `shared-change`, `reverted-full`, `reverted-partial`, `complex`.
- `autopsy-recorder analyze` command-line tool.
- **Markdown export** (spec 11): one pure engine function writes the incident as a postmortem document (summary, impact, timeline, claims with verdicts, evidence, limits). `analyze --markdown` prints it, and the viewer's **Copy as Markdown** button and **Download .md** link give the same bytes. Names, descriptions and AI sentences are escaped, so a hostile bundle cannot split a table, start a heading, make a link or inject HTML. AI sentences only appear next to their verdict and the fixed line "they are not facts".
- **Recorder** (`autopsy-recorder record`): an OTLP/HTTP receiver with a bounded queue (a full queue answers 503 with `Retry-After`), an aggregator that builds 10-second RED statistics per service and call edge, `POST /changes` for flag flips and deploys, deploys detected on its own from a new `service.version` on a service's spans (set it in your OpenTelemetry SDK, for example `OTEL_RESOURCE_ATTRIBUTES=service.version=1.4.2`; each new version becomes a `deploy` change `dep-<n>` at the moment its first span ended), `GET /status`, and a Ctrl-C export to a `.autopsy` file. Tested with property tests and an end-to-end replay of synthetic incidents over a real socket. How it works, with flowcharts: `docs/RECEIVER.md`.

- **Flag watcher** (`record --flags FILE`): reads a flagd-format flag file every second and records each flip as a change, with the services it affects and a link to the change it undoes.
- **Snapshots** (`POST /snapshot`): writes a bundle without stopping the recorder, so an alert webhook can cut the evidence at the moment it fires.
- **MCP server** (`autopsy-recorder mcp --bundle FILE`): read-only tools and a `write_postmortem` prompt, so an AI agent investigates through the engine. Tested over a real stdio pipe.
- **Kiro writes and corrects postmortems through MCP**: `.kiro/settings/mcp.json` connects Kiro to the server; the postmortems it wrote are samples in the viewer (`real-payment-failure.kiro.json`, and the corrected draft).
- **Postmortem inside the bundle** (`autopsy-recorder attach`): one file carries the evidence and the checked AI claims.
- **Tested on a real system**: the OpenTelemetry Demo (about 20 services), recorded through one extra Collector exporter (`otel-demo-config/`), with 28 failure scenarios whose expected answers were written before any run (`scripts/scenarios.json`, runner `scripts/run-scenario.mjs`).

**How often it is right on a real system, misses included:** [`docs/EVALUATION.md`](docs/EVALUATION.md). **How it is built and where it breaks:** [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md).

## Not built
- Rollback detection from versions (a version going back to an earlier one).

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
# the same analysis as a Markdown postmortem to paste into a ticket (without --postmortem it
# uses the postmortem stored in the bundle by `attach`, if any; --exclude works too)
cargo run -p autopsy-recorder -- analyze web/public/samples/complex-outage.autopsy \
    --postmortem web/public/samples/complex-outage.honest.json --markdown > incident.md

# Make a new fake incident (known cause) and a sample postmortem
cargo run -p autopsy-core --features synth --example synth -- --seed 7 \
    --out my.autopsy --postmortem my.pm.json [--tampered | --wording-lie]
# Incidents with several culprits (answer key printed): two-sites, stepwise, shared-change,
# reverted-full, reverted-partial, complex (the last one also writes a two-site postmortem)
cargo run -p autopsy-core --features synth --example synth -- --seed 4 --services 10 \
    --buckets 100 --fault-bucket 40 --scenario two-sites --out two.autopsy [--noise 130]

# Record: start the receiver, send it a synthetic incident, stop it with Ctrl-C, analyze the file
cargo run -p autopsy-recorder -- record --out incident.autopsy
cargo run -p autopsy-recorder --example replay_synth -- --scenario complex   # other terminal
cargo run -p autopsy-recorder -- analyze incident.autopsy
# The browser viewer (needs the wasm-bindgen CLI; the script prints which version)
./scripts/build-wasm.sh
cd web && npm install && npm start
```

## Hosting the viewer

The viewer is a static site (`web/dist`, about 2 MB) with no server. It is published to Cloudflare
Pages (`https://autopsy-postmortem.pages.dev`) by one path only: `.github/workflows/deploy.yml`, on
every push to `main`.

- **build** job, no secrets: builds the engine and the site and runs the tests. A failing test stops
  the deploy.
- **deploy** job, in the `production` environment (only `main` may deploy to it): downloads the built
  site and uploads it with Cloudflare's pinned action. It checks out no code and installs nothing else.
- The Cloudflare project is a Direct Upload project, not linked to any Git account. GitHub Pages is
  off. Dependabot keeps the pinned actions current.

One-time setup, in the repository settings:

1. Cloudflare: **My Profile → API Tokens → Create Token → Custom token** with only
   *Account → Cloudflare Pages → Edit*, your account only, and an end date (TTL).
2. `gh secret set CLOUDFLARE_API_TOKEN --env production` and
   `gh secret set CLOUDFLARE_ACCOUNT_ID --env production` (each prompts for the value).
3. Optional project links on the page, as repository variables (public): `gh variable set VIDEO_URL`,
   `BLOG_URL`, `SOURCE_URL` (https only; an unset one is not shown). Locally, copy `web/.env.example`
   to `web/.env.local`.

`web/public/_headers` adds security and caching headers on Cloudflare.

## Layout
| Path | What |
|---|---|
| `crates/autopsy-core` | Pure Rust: model, histogram, bundle codec, `analysis.rs`, `claims.rs`, `synth.rs` (feature) |
| `crates/autopsy-wasm` | Thin browser wrapper (wasm-bindgen) |
| `crates/autopsy-recorder` | `record` (OTLP/HTTP receiver, aggregator, export) and `analyze` command-line tool |
| `web/` | Vite + React + TypeScript static viewer |
| `scripts/build-wasm.sh` | Rust -> `.wasm` -> JavaScript glue |
| `scripts/browser-check.mjs` | Drives headless Chrome against the built site and asserts what the page shows |
| `SECURITY.md` | What listens where, and what the viewer can and cannot do |
| `.kiro/` | Specs, steering, hooks, custom agent (kept in the repo on purpose) |
| `docs/RECEIVER.md` | The recorder explained: fundamentals, flowcharts, file map, decisions |

## Honest limits
Ranking is a hypothesis with evidence, not proof of cause. "Rule out" re-ranks
the other suspects; it does not simulate a world without that change. The engine
checks each claim's structured assertion. A separate wording check compares the sentence with that assertion, but only for numbers, times and names.
The wording check does not catch a wrong direction ("errors fell" next to a rising number),
negation ("did not fail") or vague sentences, and one right figure next to a wrong one still passes.
It reads UTC clock times only.

Limits of the Markdown export:
- Escaping targets GFM, the common Markdown dialect with tables and bare-URL autolinks. Other renderers have their own extras (wiki macros, `{{...}}` templates, `:emoji:`), which are not escaped.
- Text from the bundle is shown escaped, so raw Markdown reads less nicely (`per\_mille`, `off -&gt; on`); the rendered page shows the original characters.
- Long sections are capped (100 affected services, 200 timeline events, 100 claims, 50 evidence rows) with a line saying how many were left out.

Limits of the several-culprit analysis:
- A culprit hidden behind a victim is not found: a service only counts as a fault site when none of the services it calls is broken too.
- Steps use the error rate only. A latency-only fault has a site but no steps.
- Ramps, and jumps smaller than 10 percentage points, are not found as steps.
- Two changes that land in the same window can be blamed for a joint step; the engine lists both and does not split it.
- Interaction effects (two changes that only break things together) are not modelled.
- The thresholds were first tuned on synthetic incidents, then checked on real recordings of the OpenTelemetry Demo. On those, faults that fail only 7 to 13% of requests (the demo's cart and ad faults) were missed by the 15-point error rule; a second rule (spec 10: 5 points over 90 s, beats chance) now finds most of them, and faults under 5 points are still missed; slow tails need about 3 minutes of evidence; a fault inside a service that emits no spans (the demo's image provider) is invisible.
- Revert evidence can be a coincidence: the service may have recovered for another reason at the same moment. It raises a suspect, it does not prove it.

Limits of the recorder:
- OTLP over HTTP with protobuf only (JSON senders get 415). Traces only; metrics and logs are not ingested.
- Only SERVER and CONSUMER spans count. A service that emits only INTERNAL or CLIENT spans is invisible.
- `200` means queued, not counted. A crash loses what is in the queue and in memory.
- No authentication. It listens on `127.0.0.1` by default and warns on any other address. On a loopback address it also refuses requests whose `Host` header is not a local name (DNS rebinding). See `SECURITY.md`.
- The analysis treats the first 100 seconds of the window as normal, so record healthy traffic for at least that long before the incident.
- Edges need parent span ids. Spans that lose their parent (sampling, broken propagation) give no edge.
- Deploys are found from `service.version` only. A service that does not set it, or a deploy that keeps the same version text, is not seen. Rollbacks (a service going back to an older version) are not detected. At most 16 versions per service are remembered, and versions longer than 32 bytes are ignored (both are counted in `GET /status`).
- Load measured on one laptop (Docker VM, 12 GB): up to 600 simulated users (122 requests a second) with no rejection. A synthetic span flood to find the queue's limit is still to do.
## Security
See [`SECURITY.md`](SECURITY.md) for what listens where, what the viewer can and cannot do, and how to report a problem.

## License
MIT
