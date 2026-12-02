#!/bin/zsh
# Live check of spec 13 on the OpenTelemetry Demo (demo must be running), about 7 minutes:
# record 150 s, then restart `product-catalog` with its telemetry pointed at a dead address (it keeps
# serving), record 180 s more, stop, analyse, put product-catalog back. Output: /tmp/autopsy/dropout-test/
set -u
ROOT="${0:A:h:h}"; OUT=/tmp/autopsy/dropout-test; mkdir -p "$OUT"; cd "$ROOT/opentelemetry-demo"
F=(-f compose.yaml -f compose.full.yaml -f compose.observability.yaml -f compose.extras.yaml -f ../otel-demo-config/compose.autopsy.yaml)
say() { echo "$(date +%T) $*" | tee -a "$OUT/STATUS"; }
# Drain first: while no recorder listens, the collector queues up to 120 batches and then
# drops new data. A recorder started late would first receive that stale, gappy backlog
# (seen on 2026-12-02: 12 minutes of it). So receive and discard for 120 s, then restart
# at once, before the queue can fill again.
"$ROOT/target/release/autopsy-recorder" record --out "$OUT/drain.autopsy" > "$OUT/drain.log" 2>&1 &
DRAIN=$!
say "draining the collector's backlog for 120 s"; sleep 120
kill -TERM $DRAIN; wait $DRAIN
"$ROOT/target/release/autopsy-recorder" record --out "$OUT/dropout.autopsy" > "$OUT/recorder.log" 2>&1 &
REC=$!
say "recording; product-catalog's telemetry goes dark in 240 s"; sleep 240
docker compose --env-file .env --env-file .env.override $F -f ../otel-demo-config/compose.dropout-test.yaml up --detach --no-deps --force-recreate product-catalog >> "$OUT/compose.log" 2>&1
say "product-catalog restarted with a dead telemetry address"; sleep 180
docker logs product-catalog --since 3m 2>&1 | grep -c "POST /getquote" > "$OUT/served-log-lines.txt"
kill -TERM $REC; wait $REC
"$ROOT/target/release/autopsy-recorder" analyze "$OUT/dropout.autopsy" > "$OUT/analysis.txt" 2>&1
docker compose --env-file .env --env-file .env.override $F up --detach --no-deps --force-recreate product-catalog >> "$OUT/compose.log" 2>&1
say "DONE (product-catalog put back); see $OUT/analysis.txt"
