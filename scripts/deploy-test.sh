#!/bin/zsh
# Live check of deploy detection on the OpenTelemetry Demo, about 8 minutes:
# start the demo at 100 users, record, restart `payment` with service.version 3.1.1-test
# after 150 s, record 200 s more, stop, analyse. Output: /tmp/autopsy/deploy-test/
set -u
ROOT="${0:A:h:h}"; OUT=/tmp/autopsy/deploy-test; mkdir -p "$OUT"; cd "$ROOT/opentelemetry-demo"
F=(-f compose.yaml -f compose.full.yaml -f compose.observability.yaml -f compose.extras.yaml -f ../otel-demo-config/compose.autopsy.yaml)
say() { echo "$(date +%T) $*" | tee -a "$OUT/STATUS"; }
unset FLAGD_FILE
node "$ROOT/scripts/demo-flag.mjs" reset >/dev/null
say "starting the demo"
docker compose --env-file .env --env-file .env.override $F up --detach --remove-orphans >> "$OUT/compose.log" 2>&1
for i in {1..120}; do curl -fs -o /dev/null -m 3 http://localhost:8080/ && break; sleep 5; done
for i in {1..60}; do
  curl -s -o /dev/null -m 10 -X POST -d "user_count=100&spawn_rate=10" http://localhost:8080/loadgen/swarm
  sleep 3
  [ "$(curl -s -m 5 http://localhost:8080/loadgen/stats/requests | python3 -c 'import json,sys;print(json.load(sys.stdin).get("user_count",0))' 2>/dev/null)" = 100 ] && break
done
say "shop up, 100 users; warming up 60 s"; sleep 60
"$ROOT/target/release/autopsy-recorder" record --out "$OUT/deploy.autopsy" --flags "$ROOT/opentelemetry-demo/src/flagd/demo.flagd.json" --flag-services "$ROOT/otel-demo-config/flag-services.json" > "$OUT/recorder.log" 2>&1 &
REC=$!
say "recording; deploy in 150 s"; sleep 150
say "restarting payment with service.version 3.1.1-test"
docker compose --env-file .env --env-file .env.override $F -f ../otel-demo-config/compose.deploy-test.yaml up --detach --no-deps --force-recreate payment >> "$OUT/compose.log" 2>&1
sleep 200
curl -s -m 5 http://127.0.0.1:4318/status > "$OUT/status.json"
kill -INT $REC; wait $REC
"$ROOT/target/release/autopsy-recorder" analyze "$OUT/deploy.autopsy" > "$OUT/analysis.txt" 2>&1
say "putting payment back to its normal version"
docker compose --env-file .env --env-file .env.override $F up --detach --no-deps --force-recreate payment >> "$OUT/compose.log" 2>&1
say "DONE: see $OUT/analysis.txt"
