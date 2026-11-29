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
- `compose.autopsy.yaml`: gives `product-catalog` enough memory, so the demo is healthy before any fault.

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
3. Start the recorder (terminal 1, in this repo):
   ```bash
   mkdir -p /tmp/autopsy
   cargo run --release -p autopsy-recorder -- record --out /tmp/autopsy/demo.autopsy
   ```
4. Start the demo (terminal 2). The first start downloads several GB of images.
   This is the demo's documented full-mode command plus our compose layer
   (`compose.autopsy.yaml`, which gives `product-catalog` enough memory):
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
6. Stop: Ctrl-C in terminal 1 writes `/tmp/autopsy/demo.autopsy`. Then `make stop` in the demo folder.

## Check the config without starting the demo

The collector's own `validate` command merges the three layers and checks them.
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
  -v "$PWD/$D/otelcol-config-observability.yml:/c2.yml:ro" \
  -v "$PWD/otel-demo-config/otelcol-config-extras.yml:/c3.yml:ro" \
  ghcr.io/open-telemetry/opentelemetry-collector-releases/opentelemetry-collector-contrib:0.165.0 \
  validate --config=/c1.yml --config=/c2.yml --config=/c3.yml --feature-gates=service.profilesSupport
```
No output and exit code 0 means valid. On 2026-11-29 this passed (first version
and the current one with the separate pipeline). Two broken copies of the first
version failed as they should: one without `span_metrics` ("connector
span_metrics used as receiver ... but not used in any supported exporter
pipeline") and one with a misspelled `queue_size`.

## If nothing arrives

- `docker logs otel-collector 2>&1 | grep -i autopsy` shows the exporter's errors.
- "connection refused": the collector cannot reach a listener bound to
  127.0.0.1 on the host. Restart the recorder with `--listen 0.0.0.0:4318`. It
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
