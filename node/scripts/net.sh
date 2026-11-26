#!/usr/bin/env bash
# Start a local network of N validators as separate processes, each with its gateway.
#   net.sh start <run-dir> <validators> [extra flags for every process]
#   net.sh stop <run-dir>
# The run directory holds each validator's storage, log and pid, and `flags`: the flags every
# client of the network must be given. Nothing is written outside it.
set -euo pipefail
cmd=$1; run=$2
bin=${MINE_VALIDATOR:-${CARGO_TARGET_DIR:-target}/release/mine-validator}
case "$cmd" in
  start)
    n=$3; shift 3
    mkdir -p "$run"
    start_ms=$(( $(date +%s%N) / 1000000 ))
    port=${BASE_PORT:-24300}
    echo "--validators $n --base-port $port --start-ms $start_ms --insecure-test-keys $*" > "$run/flags"
    for i in $(seq 0 $((n - 1))); do
      # shellcheck disable=SC2046
      "$bin" $(cat "$run/flags") validator --index "$i" --storage "$run/v$i" \
        ${BLOCK_MS:+--block-ms "$BLOCK_MS"} > /dev/null 2> "$run/v$i.log" &
      echo $! > "$run/v$i.pid"
    done
    ;;
  stop)
    for f in "$run"/v*.pid; do
      [ -e "$f" ] || continue
      pid=$(cat "$f")
      kill "$pid" 2>/dev/null || true
      # Wait for it to be gone, so that its ports are free for the next network.
      for _ in $(seq 1 50); do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done
      rm -f "$f"
    done
    ;;
esac
