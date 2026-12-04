# Recording the OpenTelemetry Demo with Autopsy

The demo is a small online shop of about 20 services that sends its traces to
an OpenTelemetry Collector. We add one exporter to that collector, so Autopsy
gets a copy of every trace. Nothing in the demo is replaced, and Jaeger keeps
working. This is how a team would add Autopsy next to an existing pipeline.

```
demo services --OTLP--> collector "traces" pipeline --+--> Jaeger, span metrics (unchanged)
                                                      +--> forward/autopsy
                         "traces/autopsy" pipeline <--+
                           batch/autopsy (accepts at once, sends in the background)
                           otlp_http/autopsy --> autopsy-recorder on the host
```
Our exporter sits in its own pipeline behind a batch processor. Without that,
a stopped recorder pushed "queue is full" errors back to the demo's services
and their spans were refused (seen on the first real run, 2026-11-29).

Files here:
- `otelcol-config-extras.yml`: the extra exporter, in its own pipeline. The demo's collector loads this layer last.
- `compose.autopsy.yaml`: makes the demo healthy before any fault and busy enough to judge. It raises the memory of `product-catalog`, `checkout`, `shipping`, `currency`, `flagd` and the collector (each change explained in the file), sets `LOCUST_USERS=100` and turns browser traffic off.
- `flag-services.json`: which services each failure flag affects (used by the recorder's flag watcher, `record --flag-services`, and by `scripts/demo-flag.mjs --post`).
- `compose.deploy-test.yaml`: restarts `payment` with a new `service.version`, so the recorder should derive a `deploy` change (`dep-<n>`, `source: trace_version`) from the traces alone.
- `compose.dropout-test.yaml`: points `product-catalog`'s telemetry at a dead address while it keeps serving, so the engine should report a telemetry dropout, not an outage (spec 13; run by `scripts/dropout-test.sh`).

## Run it (macOS, Docker Desktop)

The layout assumed below is the demo cloned inside this repo as
`opentelemetry-demo/`. That folder must never be committed: keep it out of git
with a line `/opentelemetry-demo/` in `.git/info/exclude` (local only) or in `.gitignore`.

1. Get the demo (once, from the repo root):
   ```bash
   git clone --depth 1 https://github.com/open-telemetry/opentelemetry-demo.git
   ```
2. Point the demo at our file. Add this line to `opentelemetry-demo/.env.override`.
   Compose resolves a relative path from the demo folder. If the demo sits next
   to this repo instead (`../opentelemetry-demo`), use
   `../autopsy/otel-demo-config/otelcol-config-extras.yml`, or an absolute path.
   ```
   OTEL_COLLECTOR_CONFIG_EXTRAS=../otel-demo-config/otelcol-config-extras.yml
   ```
3. Start the recorder (terminal 1, in this repo). `--flags` makes it record every flag flip by
   itself, including flips made in the browser:
   ```bash
   mkdir -p /tmp/autopsy
   cargo run --release -p autopsy-recorder -- record --out /tmp/autopsy/demo.autopsy \
     --flags opentelemetry-demo/src/flagd/demo.flagd.json \
     --flag-services otel-demo-config/flag-services.json
   ```
4. Start the demo (terminal 2). The first start downloads several GB of images.
   This is the demo's documented full-mode command plus our compose layer
   (`compose.autopsy.yaml`, see "Files here"):
   ```bash
   cd opentelemetry-demo
   docker compose --env-file .env --env-file .env.override \
     -f compose.yaml -f compose.full.yaml -f compose.observability.yaml -f compose.extras.yaml \
     -f ../otel-demo-config/compose.autopsy.yaml \
     up --force-recreate --remove-orphans --detach
   ```
   If the demo is already running, recreate only what changed, for example
   `... up -d --no-deps --force-recreate otel-collector product-catalog` with the same `-f` list.
5. Check that traces arrive. After a minute, these should keep rising:
   ```bash
   curl -s localhost:4318/status | grep -E '"accepted"|"spans_counted"'
   ```
   Jaeger should still show traces at <http://localhost:8080/jaeger/ui/>.
6. Stop: Ctrl-C (or SIGTERM) in terminal 1 writes `/tmp/autopsy/demo.autopsy`. Then `make stop` in the demo folder.

Start the recorder BEFORE the demo (step 3 before step 4), or keep both running.
If the recorder is down while the collector runs, the collector queues spans and
sends the old ones first when the recorder returns. Those land in old buckets and
make the start of the recording thin (spec 09).

## Look at the shop (all on port 8080 of your Mac)

| What | URL |
|---|---|
| The web shop (Astronomy Shop) | <http://localhost:8080/> |
| Load generator (fake users; change their number here) | <http://localhost:8080/loadgen/> |
| Failure flags (switch faults on and off) | <http://localhost:8080/feature> |
| Traces | <http://localhost:8080/jaeger/ui/> |
| Dashboards | <http://localhost:8080/grafana/> |
| Autopsy recorder counters | <http://localhost:4318/status> |

Open the shop and click around: every click is a trace. The load generator keeps
users busy even when you do nothing. The demo's own default is 5 simulated users
(`LOCUST_USERS` in its `.env`), which gives `checkout` and `payment` only a few requests a
minute, too few to judge. `compose.autopsy.yaml` sets 100. Change the number in the load
generator page, and read it back (see "Traps" below). Measured capacity: up to 1000 users
with no recorder refusal (`docs/EVALUATION.md`).

## Trigger a failure, and record it

The demo's failures are feature flags in `opentelemetry-demo/src/flagd/demo.flagd.json`.
You can flip them in the browser at `/feature`, or from a terminal with our script.
Both edit the same file, and the flag service reloads it.

```bash
node scripts/demo-flag.mjs list                                   # all flags, * = switched on
node scripts/demo-flag.mjs set paymentFailure 50% --post http://127.0.0.1:4318
node scripts/demo-flag.mjs set paymentFailure off --post http://127.0.0.1:4318 --reverts chg-1
node scripts/demo-flag.mjs reset                                  # everything off (not recorded)
```
With `record --flags`, the recorder's flag watcher reads this file every second and
records each flip by itself, with the services from `flag-services.json` and a link to
the change it undoes. That covers flips made in the browser too.

Without `--flags`, use the script's `--post`: it tells the recorder what changed and when
(`POST /changes`), and `--reverts chg-1` says the new change undoes the earlier one, which
gives the analysis its "undone, and the service recovered" evidence. Do not combine
`--post` with `--flags`, or each flip is recorded twice.

A recording session, in order:
1. Start the recorder, then the demo. Wait about 5 minutes of live traffic with no fault (the baseline).
2. Switch the fault on (browser, or the script; add `--post` only without `--flags`).
3. Wait 3 to 5 minutes.
4. Switch it off (without `--flags`: `--post --reverts <id of step 2>`). Wait 3 minutes to show recovery.
5. Ctrl-C the recorder, then `autopsy-recorder analyze /tmp/autopsy/demo.autopsy`.

Complex runs, each is one session (answers are written before each run):
- **Two faults at once**, in different services: `paymentFailure` 50% and `adFailure` on, 2 minutes apart.
- **A fault in stages**: `paymentFailure` 25%, then 75%, then 100%, 2 minutes each.
- **A slow fault**: `intlShippingSlowdown` 5sec (only some requests slow down), `imageSlowLoad` 5sec.
- **A cascade**: `paymentUnreachable` (checkout fails because it cannot reach payment).
- **A flapping fault**: `paymentFailure` on, off, on, off.
- **A decoy**: a harmless change on another service (for example `adManualGc`) a few seconds before a real fault.
- **A silent fault**: `kafkaConsumerDead` (no errors, a consumer goes quiet). The traffic-drop rule (spec 09) sees it: in the `full-8` rerun the engine noted that `fraud-detection` went quiet, but reported it as a consequence of `checkout` failing upstream, not as a fault site.

## Check the config without starting the demo

The collector's own `validate` command merges the four layers the demo loads in full mode
(core, full, observability, ours) and checks them.
Run from the repo root. The demo's image must already be pulled. The `-e`
values only fill the demo's placeholders, and `/hostfs` only needs to exist.
```bash
mkdir -p /tmp/autopsy-hostfs
D=opentelemetry-demo/src/otel-collector
docker run --rm --pull=never \
  -e AD_PROMETHEUS_PORT=9464 -e FRONTEND_PROXY_ADDR=frontend-proxy:8080 \
  -e IMAGE_PROVIDER_HOST=image-provider -e IMAGE_PROVIDER_PORT=8081 \
  -e OTEL_COLLECTOR_HOST=otel-collector -e OTEL_COLLECTOR_PORT_GRPC=4317 \
  -e OTEL_COLLECTOR_PORT_HTTP=4318 -e POSTGRES_MONITORING_PASSWORD=x \
  -v /tmp/autopsy-hostfs:/hostfs:ro \
  -v "$PWD/$D/otelcol-config.yml:/c1.yml:ro" \
  -v "$PWD/$D/otelcol-config-full.yml:/c2.yml:ro" \
  -v "$PWD/$D/otelcol-config-observability.yml:/c3.yml:ro" \
  -v "$PWD/otel-demo-config/otelcol-config-extras.yml:/c4.yml:ro" \
  ghcr.io/open-telemetry/opentelemetry-collector-releases/opentelemetry-collector-contrib:0.165.0 \
  validate --config=/c1.yml --config=/c2.yml --config=/c3.yml --config=/c4.yml --feature-gates=service.profilesSupport
```
No output and exit code 0 means valid. On 2026-11-29 a three-layer version of this
command (without the full layer) passed (first version and the current one with the
separate pipeline); the four-layer command above is what the demo actually loads (to
verify by running it). Two broken copies of the first
version failed as they should: one without `span_metrics` ("connector
span_metrics used as receiver ... but not used in any supported exporter
pipeline") and one with a misspelled `queue_size`.

## If nothing arrives

- `docker logs otel-collector 2>&1 | grep -i autopsy` shows the exporter's errors.
- "connection refused" on a system where `host.docker.internal` does not reach the
  host's loopback (Docker Desktop on the Mac does, see below; Linux is untested):
  restart the recorder with `--listen 0.0.0.0:4318`. It
  prints a warning because there is no authentication, so use it only on a
  network you trust.
- The collector does not start: check that the exporter list in
  `otelcol-config-extras.yml` still matches the demo's own list (see the comment
  at the top of that file). The demo's upstream names are listed in its
  `src/otel-collector/otelcol-config-extras.yml`.
- Linux: `host.docker.internal` needs `extra_hosts: ["host.docker.internal:host-gateway"]`
  on the collector service. Not tested here.

## What the first run showed (2026-11-29, full mode, 5 load-generator users)

- Traces arrive. About 14,500 spans in 7 minutes, 1,996 requests, no 503s, 19 services, 16 call edges.
- Docker Desktop does forward `host.docker.internal` to a loopback-only
  listener on the Mac, so `--listen 0.0.0.0` is not needed there.
- Every backend service sends SERVER or CONSUMER spans. `frontend-web` (the
  browser) and `load-generator` only send client spans, which is expected for callers.
- Stopping the recorder was safe only after the separate pipeline was added.
  Tested: with the recorder stopped, no demo service got a "queue is full" error
  in 75 s, the errors stayed inside `otlp_http/autopsy` and `batch/autopsy`, and
  Jaeger kept receiving traces. Restarting the recorder resumed the flow.
- Service names seen: accounting, ad, cart, checkout, currency, email, flagd,
  fraud-detection, frontend, frontend-proxy, image-provider, payment,
  product-catalog, quote, recommendation, shipping, telemetry-docs (plus
  frontend-web and load-generator, client spans only).
- The demo was not fully healthy: `product-catalog` sat at its 20 MiB memory
  limit using about 200% CPU, with a median latency near 3 s, and
  `recommendation` failed 90% of its requests. Fix this before recording an
  incident, otherwise the "normal" period is already broken.

Checked on 2026-11-29 against the demo's `compose.yaml`, `.env`, `Makefile` and
collector config files, at demo commit `10b10b78` (2026-11-28).

## What we measured about load (2026-12-01, Docker VM with 12 GB and 10 CPUs)
Load generator users against what the shop and the collector did, one level at a time, all
failure flags off:

| Users | Requests/s | Shop front page (median) | Recorder rejections |
|---|---|---|---|
| 100 | 20 | 14 ms | 0 |
| 200 | 44 | 14 ms | 0 |
| 300 | 64 | 12 ms | 0 |
| 400 | 86 | 12 ms | 0 |
| 500 | 103 | 11 ms | 0 |
| 600 | 122 | 11 ms | 0 |

CPU stays low (about 21% of 10 cores at 300 users). The limits that matter are the memory
caps of single containers (`frontend`, `prometheus`, `grafana` sat at 91 to 96% of their cap
at 300 users), not the machine. Users are not requests: 600 users made only 122 requests a second.

## Traps found while running scenarios
- **Set the load and read it back.** The load generator starts at `LOCUST_USERS=100`. A single
  request to raise it can be lost while the container starts, so ask `/loadgen/stats/requests`
  for `user_count` until it matches. `user_count` is the number running now, so it climbs at the
  spawn rate.
- **`productCatalogFailure` is a targeting rule, not a plain switch.** It reads
  `if product_id == OLJCESPC7Z then <variant> else off`. Changing `defaultVariant` alone has no
  effect; `scripts/demo-flag.mjs` sets the rule too. The fault only hits that one product.
- **`cartFailure` and `adFailure` are partial.** Even at 100% the cart error rate rose only to 7
  to 10%, and ad to 8 to 13%. A detector that needs a large jump will not see them.
- **Docker Desktop settings restart the engine** and stop every container. Change them before a
  run, all at once.
- **A recorder started late first receives a stale, gappy backlog.** While no recorder
  listens, the collector queues up to 120 batches for our exporter and then drops new
  data. Start the recorder BEFORE the thing you want to record, or receive and discard
  for about 2 minutes first (`scripts/dropout-test.sh` does the latter). The recorder
  already skips such stale spans when it chooses where a recording starts,
  but a drain keeps the first minutes clean.
