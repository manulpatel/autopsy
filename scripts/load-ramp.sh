#!/bin/zsh
# Measure how much load the demo can take on this machine before it stops being healthy.
#
#   scripts/load-ramp.sh [users ...]        default: 100 300
#
# For each user count it sets the load, waits for it to settle, then samples for HOLD seconds:
# container CPU and memory (docker stats), the shop's response time, the collector's accepted /
# refused / dropped-on-the-way-to-Autopsy counts, and the recorder's own counters.
# Needs the demo running and nothing else on port 4318. Starts and stops its own recorder.
set -u
ROOT="${0:A:h:h}"
USERS=("$@"); [ ${#USERS[@]} -eq 0 ] && USERS=(100 300)
HOLD="${HOLD:-180}"
BIN="${AUTOPSY_BIN:-$ROOT/target/release/autopsy-recorder}"
OUT="/tmp/autopsy/load-ramp"; mkdir -p "$OUT"
if lsof -iTCP:4318 -sTCP:LISTEN >/dev/null 2>&1; then echo "port 4318 is in use"; exit 1; fi
"$BIN" record --out "$OUT/ramp.autopsy" --listen 127.0.0.1:4318 >"$OUT/recorder.log" 2>&1 &
REC=$!
trap 'kill -INT $REC 2>/dev/null; wait $REC 2>/dev/null' EXIT
sleep 2
for U in "${USERS[@]}"; do
  echo "=== $U users: set, settle 90 s, then sample $HOLD s"
  curl -s -o /dev/null -m 10 -X POST -d "user_count=$U&spawn_rate=5" http://localhost:8080/loadgen/swarm
  sleep 90
  # shop latency: 20 requests to the front page, in ms
  lat=$(for i in {1..20}; do curl -s -o /dev/null -m 10 -w '%{time_total}\n' http://localhost:8080/; done | sort -n | awk '{a[NR]=$1} END{printf "median=%.0fms p90=%.0fms max=%.0fms", a[int((NR+1)/2)]*1000, a[int(NR*0.9)]*1000, a[NR]*1000}')
  echo "shop front page: $lat"
  node "$ROOT/scripts/collector-rates.mjs" "$HOLD" 2>&1 | tail -8
  echo "-- docker stats (top 8 by CPU, then collector)"
  docker stats --no-stream --format '{{.Name}} cpu={{.CPUPerc}} mem={{.MemUsage}}' | sort -t= -k2 -rn | head -8
  docker stats --no-stream --format '{{.Name}} cpu={{.CPUPerc}} mem={{.MemUsage}}' otel-collector load-generator
  echo "-- recorder: $(curl -s -m 3 http://localhost:4318/status | head -c 400)"
  echo "-- load generator: $(curl -s -m 5 http://localhost:8080/loadgen/stats/requests | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{try{const j=JSON.parse(s);const t=j.stats.find(x=>x.name==="Aggregated")||{};console.log("users="+j.user_count,"rps="+(t.current_rps??"?").toString().slice(0,6),"fail/s="+(j.current_fail_per_sec??"?"),"median_ms="+t.median_response_time,"p95_ms="+(j.stats.find(x=>x.name==="Aggregated")||{})["response_time_percentile_0.95"])}catch(e){console.log("no stats")}})')"
done
echo "=== done; setting load back to 100"
curl -s -o /dev/null -m 10 -X POST -d "user_count=100&spawn_rate=5" http://localhost:8080/loadgen/swarm
