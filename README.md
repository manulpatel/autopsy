# Autopsy

![Autopsy: an AI wrote your postmortem. Is it true?](docs/img/banner.png)

**AI postmortems where every claim is checked against the evidence.**

[Live site](https://autopsy-postmortem.pages.dev) · [Demo video](https://www.youtube.com/watch?v=hRQv5_hwKKU) · [Write-up](https://dev.to/manulpatel/autopsy-ai-wrote-postmortem-is-it-true-1b8j)

Built for Kiroween 2026, Frankenstein category.

When microservices fail, the evidence is spread across several tools and mostly gone a week
later. An AI can now write a confident postmortem in seconds, and nobody can tell which
sentences are true. Autopsy records the incident into one small file, lets an AI (Kiro) write
the postmortem as structured claims, and checks every claim against the recording. The checker
is a Rust engine that also runs in your browser.

![A case: what happened, then every claim checked against the recording](docs/img/case.png)

## How it works

1. **Record.** `autopsy-recorder record` takes OpenTelemetry traces over OTLP/HTTP, plus
   changes: flag flips (it can watch a flag file), deploys (found from a new
   `service.version`) and anything posted to `/changes`. It keeps 10-second error and latency
   statistics per service and per call, not raw spans. Memory is bounded: a full queue answers
   503 with `Retry-After`.
2. **Attribute.** A deterministic engine finds the services that broke on their own and ranks
   the changes before them, with the numbers and example trace ids. It is a ranked hypothesis,
   not proof of cause.
3. **Write.** Kiro investigates through the MCP server (`autopsy-recorder mcp`) and writes the
   postmortem as claims, for example
   `{"type": "error_rate", "service": "payment", "phase": "after", "per_mille": 224}`.
4. **Check.** Each claim comes back `supported`, `contradicted` or `unverifiable`, with the
   real numbers. A second check flags a sentence that disagrees with its own claim.
5. **Share.** The `.autopsy` file opens in a static viewer that runs the same engine as
   WebAssembly. No server, no API key, no production access.

On the real recording in the viewer (the OpenTelemetry Demo, 17 services, 91 KB), a draft
written from memory says payment failed about 50% of the time, because the flag said 50%. The
recording says 22.4% over 424 requests, so the claim is contradicted. Kiro's own postmortem
scores 10 of 10.

![A draft written from memory: three claims contradicted by the recording, one unverifiable](docs/img/wrong-claim.png)

## Try it

```bash
rustup target add wasm32-unknown-unknown
cargo test --workspace --all-features

# check a postmortem with false claims against a sample incident
cargo run -p autopsy-recorder -- analyze web/public/samples/shop-outage.autopsy \
    --postmortem web/public/samples/shop-outage.tampered.json

# record: start the receiver, send it a synthetic incident, Ctrl-C, analyze the file
cargo run -p autopsy-recorder -- record --out incident.autopsy
cargo run -p autopsy-recorder --example replay_synth -- --scenario complex   # other terminal
cargo run -p autopsy-recorder -- analyze incident.autopsy

# the viewer (needs the wasm-bindgen CLI; the script says which version)
./scripts/build-wasm.sh
cd web && npm install && npm start
```

Other commands:

```bash
# the incident as a Markdown postmortem (add --exclude ID to rule a change out and re-rank)
cargo run -p autopsy-recorder -- analyze web/public/samples/complex-outage.autopsy \
    --postmortem web/public/samples/complex-outage.honest.json --markdown > incident.md
# store a postmortem inside the bundle
cargo run -p autopsy-recorder -- attach incident.autopsy postmortem.json --out with-pm.autopsy
# make a synthetic incident with a known cause (scenarios: single, two-sites, stepwise,
# shared-change, reverted-full, reverted-partial, complex)
cargo run -p autopsy-core --features synth --example synth -- --seed 4 --scenario two-sites \
    --out two.autopsy
```

To record a real system, point its OpenTelemetry exporter or Collector at
`http://127.0.0.1:4318`. The OpenTelemetry Demo setup is in
[`otel-demo-config/`](otel-demo-config/README.md).

## How well it works

I tested it on the OpenTelemetry Demo (about 20 services) with 28 failure scenarios. I wrote
the expected answers before any run. In the final batch at 400 users, it found 20 of 27 real
fault sites and reported 38 false ones. Precision is the weak point, and the healthy control
is not clean at that load. The full results, misses included, are in
[`docs/EVALUATION.md`](docs/EVALUATION.md).

## Limits

- Traces only. Memory leaks, CPU burn and services that emit no spans are weak or invisible.
- The first 100 seconds of a recording are taken as normal.
- "Rule out" re-ranks the other suspects. It does not simulate a world without that change.
- The recorder has no authentication. It listens on `127.0.0.1` by default.

The rest are in [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md#detailed-limits).

## Docs

| | |
|---|---|
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | How it is built, what it costs, where it breaks |
| [`docs/RECEIVER.md`](docs/RECEIVER.md) | The recorder: backpressure, flowcharts, file map, tests |
| [`docs/EVALUATION.md`](docs/EVALUATION.md) | Results on a real system |
| [`docs/DESIGN.md`](docs/DESIGN.md) | The viewer's design rules |
| [`SECURITY.md`](SECURITY.md) | What listens where, and how to report a problem |
| [`.kiro/`](.kiro) | The specs, steering, hooks, agent and MCP config it was built with |

## Layout

| Path | What |
|---|---|
| `crates/autopsy-core` | Pure Rust engine: model, bundle format, analysis, claim checker, Markdown export |
| `crates/autopsy-recorder` | One binary: `record`, `analyze`, `mcp`, `attach` |
| `crates/autopsy-wasm` | Thin browser wrapper around the engine |
| `web/` | Vite + React + TypeScript viewer |
| `scripts/` | WebAssembly build, browser check, evaluation runner |

## Deploying the viewer

`.github/workflows/deploy.yml` builds and tests the site on every push to `main` and uploads
`web/dist` to Cloudflare Pages. The upload job runs in the `production` environment, which
holds `CLOUDFLARE_API_TOKEN` (Pages edit only, with an end date) and `CLOUDFLARE_ACCOUNT_ID`.
The optional repository variables `VIDEO_URL`, `BLOG_URL` and `SOURCE_URL` add project links
to the page. Locally, copy `web/.env.example` to `web/.env.local`.

## License

MIT
