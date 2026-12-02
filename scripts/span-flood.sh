#!/bin/zsh
# Flood the recorder with synthetic spans and report what happens. RUN ONLY WHEN NO BATCH IS RUNNING.
#
#   scripts/span-flood.sh [workers:rate ...]   default: 4:250 8:1000 16:2500 32:0   (60 s each, FLOOD_SECS)
#   rate = traces per second per worker (0 = as fast as possible); each trace is 4 spans
#
# Uses its own recorder on port 4319 (not the demo's 4318) and `telemetrygen` from a Docker image,
# so nothing here touches the demo. For each level it prints: spans sent per second (accepted),
# 503 rejections (backpressure), and the recorder's peak memory (RSS). The point is to find where the
# bounded queue starts saying 503 and to check that memory stays flat (hard rules 3 and 4).
# First use pulls the telemetrygen image (needs internet once). Flags to verify on first run.
set -u
ROOT="${0:A:h:h}"
LEVELS=("$@"); [ ${#LEVELS[@]} -eq 0 ] && LEVELS=(4:250 8:1000 16:2500 32:0)
SECS="${FLOOD_SECS:-60}"
BIN="${AUTOPSY_BIN:-$ROOT/target/release/autopsy-recorder}"
OUT="/tmp/autopsy/flood"; mkdir -p "$OUT"
IMAGE="ghcr.io/open-telemetry/opentelemetry-collector-contrib/telemetrygen:latest"
if pgrep -f "run-scenario.mjs run" >/dev/null; then echo "a batch is running: stop it first"; exit 1; fi
if lsof -iTCP:4319 -sTCP:LISTEN >/dev/null 2>&1; then echo "port 4319 is in use"; exit 1; fi
docker image inspect "$IMAGE" >/dev/null 2>&1 || docker pull -q "$IMAGE" >/dev/null || { echo "no local $IMAGE and could not pull it (internet needed once)"; exit 1; }
for L in "${LEVELS[@]}"; do
  W=${L%%:*}; RATE=${L##*:}
  echo "=== $W workers at $RATE traces/s each (0 = unthrottled), $SECS s"
  "$BIN" record --out "$OUT/flood-$W.autopsy" --listen 127.0.0.1:4319 >"$OUT/recorder-$W.log" 2>&1 &
  REC=$!; sleep 2
  peak=0
  docker run --rm "$IMAGE" traces --otlp-endpoint host.docker.internal:4319 --otlp-http --otlp-insecure \
    --workers "$W" --rate "$RATE" --duration "${SECS}s" --child-spans 3 --service "flood" >"$OUT/telemetrygen-$W.log" 2>&1 &
  GEN=$!
  while kill -0 $GEN 2>/dev/null; do
    rss=$(ps -o rss= -p $REC | tr -d ' '); [ -n "$rss" ] && [ "$rss" -gt "$peak" ] && peak=$rss
    sleep 2
  done
  snap=$(curl -s -m 3 http://127.0.0.1:4319/status)
  echo "$snap" | python3 -c 'import json,sys
d=json.load(sys.stdin); h=d["handler"]; a=d.get("aggregator",{}).get("stats",{})
print("requests", h["requests"], "accepted", h["accepted"], "503 overload", h["rejected_overload"], "spans counted", a.get("spans_counted"), "spans/s %.0f" % (a.get("spans_counted",0)/float('"$SECS"')))' 
  echo "recorder peak memory: $((peak / 1024)) MiB"
  kill -INT $REC 2>/dev/null; wait $REC 2>/dev/null
  tail -2 "$OUT/telemetrygen-$W.log"
done
echo "logs: $OUT"
