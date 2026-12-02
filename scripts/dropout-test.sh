#!/bin/zsh
# Live check of spec 13 on the OpenTelemetry Demo (demo must be running), about 7 minutes:
# record 150 s, then restart `quote` with its telemetry pointed at a dead address (it keeps
# serving), record 180 s more, stop, analyse, put quote back. Output: /tmp/autopsy/dropout-test/
set -u
ROOT="${0:A:h:h}"; OUT=/tmp/autopsy/dropout-test; mkdir -p "$OUT"; cd "$ROOT/opentelemetry-demo"
F=(-f compose.yaml -f compose.full.yaml -f compose.observability.yaml -f compose.extras.yaml -f ../otel-demo-config/compose.autopsy.yaml)
say() { echo "$(date +%T) $*" | tee -a "$OUT/STATUS"; }
"$ROOT/target/release/autopsy-recorder" record --out "$OUT/dropout.autopsy" > "$OUT/recorder.log" 2>&1 &
REC=$!
say "recording; quote's telemetry goes dark in 150 s"; sleep 150
docker compose --env-file .env --env-file .env.override $F -f ../otel-demo-config/compose.dropout-test.yaml up --detach --no-deps --force-recreate quote >> "$OUT/compose.log" 2>&1
say "quote restarted with a dead telemetry address"; sleep 180
docker logs quote --since 3m 2>&1 | grep -c "POST /getquote" > "$OUT/quote-requests-served.txt"
kill -TERM $REC; wait $REC
"$ROOT/target/release/autopsy-recorder" analyze "$OUT/dropout.autopsy" > "$OUT/analysis.txt" 2>&1
docker compose --env-file .env --env-file .env.override $F up --detach --no-deps --force-recreate quote >> "$OUT/compose.log" 2>&1
say "DONE (quote put back); see $OUT/analysis.txt"
