#!/usr/bin/env bash
# Does the recorder write its file when it is stopped by SIGINT (Ctrl-C) and by
# SIGTERM (docker stop, systemd, Kubernetes)? A flight recorder that loses its
# recording on a normal stop is useless, so this is checked with real data.
#
#   scripts/test-stop-signals.sh [path/to/autopsy-recorder]
#
# For each signal: start a recorder, send it a synthetic incident, send the signal,
# and look for a file that decodes. Exit code 0 only if both signals produce one.
set -u
cd "$(dirname "$0")/.."
BIN="${1:-target/release/autopsy-recorder}"
PORT=4339
DIR="$(mktemp -d)"
fail=0
for SIG in INT TERM; do
  OUT="$DIR/$SIG.autopsy"
  # Note: a background job started from a NON-interactive shell inherits
  # "ignore SIGINT" (POSIX), so a plain `cmd &` can swallow Ctrl-C. This test
  # works because the script runs the recorder with `&` from a bash script run
  # by bash directly; if SIGINT ever stops working here, suspect the shell first.
  "$BIN" record --listen "127.0.0.1:$PORT" --out "$OUT" >"$DIR/$SIG.log" 2>&1 &
  PID=$!
  sleep 1
  cargo run -q --release --offline -p autopsy-recorder --example replay_synth -- \
    --target "127.0.0.1:$PORT" --scenario single >"$DIR/$SIG.replay.log" 2>&1
  kill -"$SIG" "$PID" 2>/dev/null
  for _ in 1 2 3 4 5 6 7 8 9 10; do kill -0 "$PID" 2>/dev/null || break; sleep 1; done
  if kill -0 "$PID" 2>/dev/null; then kill -9 "$PID" 2>/dev/null; echo "SIG$SIG: process did NOT stop"; fail=1; continue; fi
  if [ -s "$OUT" ] && "$BIN" analyze "$OUT" >/dev/null 2>&1; then
    echo "SIG$SIG: file written and it decodes"
  else
    echo "SIG$SIG: NO usable file ($(tail -1 "$DIR/$SIG.log" | cut -c1-100))"; fail=1
  fi
done
rm -rf "$DIR"
exit $fail
