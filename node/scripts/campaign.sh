#!/usr/bin/env bash
# The measurement campaign: each run is a fresh local network of separate validator processes on
# this one machine. Results go to <out>/<name>.json, with the machine's load and I/O pressure
# before and after each run in <out>/<name>.env, because the machine is shared.
#   campaign.sh <scratch-dir> <out-dir> [run names...]
set -uo pipefail
scratch=$1; out=$2; shift 2
here=$(cd "$(dirname "$0")" && pwd)
bin=${MINE_VALIDATOR:-${CARGO_TARGET_DIR:-target}/release/mine-validator}
mkdir -p "$scratch" "$out"
runs=${*:-n4-lowest n4-batched n7-lowest n7-standing n7-stop1 n7-stop2 n7-pause3 n7-rekey n4-load}

env_line() { echo "$1 load=$(cut -d' ' -f1-3 /proc/loadavg) io=$(sed -n 's/^some avg10=\([0-9.]*\).*/\1/p' /proc/pressure/io) at=$(date -u +%H:%M:%S)"; }
usage() { # cpu% and resident MB of every validator, averaged over its life
  for f in "$1"/v*.pid; do
    [ -e "$f" ] || continue
    ps -o pcpu=,rss= -p "$(cat "$f")" 2>/dev/null | awk -v n="$(basename "$f" .pid)" '{printf "%s cpu=%s%% rss=%dMB\n", n, $1, $2/1024}'
  done
}
start() { # name validators [flags]
  run="$scratch/$1"; rm -rf "$run"; n=$2; shift 2
  "$here/net.sh" start "$run" "$n" "$@"
  flags=$(cat "$run/flags")
  # Wait for the first blocks rather than a fixed time: a busy disk can hold a start back.
  for _ in $(seq 1 120); do
    grep -q 'finalized' "$run"/v0.log 2>/dev/null && break
    sleep 1
  done
}
finish() { usage "$run" >> "$out/$name.env"; env_line after >> "$out/$name.env"; "$here/net.sh" stop "$run"; grep -h 'WARN\|ERROR' "$run"/v*.log | sed 's/\x1b\[[0-9;]*m//g' | cut -c29-140 | sort | uniq -c | sort -rn | head -5 >> "$out/$name.env"; rm -rf "$run"; }

quiet() { # Wait, up to QUIET_WAIT seconds, for the disk to be free enough to run a network on.
  for _ in $(seq 1 $(( ${QUIET_WAIT:-900} / 5 ))); do
    io=$(sed -n 's/^some avg10=\([0-9]*\).*/\1/p' /proc/pressure/io)
    [ "${io:-0}" -lt "${QUIET_IO:-15}" ] && return 0
    sleep 5
  done
  return 1
}

for name in $runs; do
  quiet || echo "started with the disk still busy" > "$out/$name.env"
  env_line before >> "$out/$name.env"
  case $name in
    n4-lowest)
      start $name 4
      timeout 200 "$bin" $flags bots --tables 1 --seats 8 --heats 2 --tier 0 --out "$out/$name.json" ;;
    n4-batched)
      # The settled tick of the first batched tier: 60 s.
      start $name 4 --tick-ms 60000
      timeout 260 "$bin" $flags bots --tables 1 --seats 8 --heats 1 --tier 1 --out "$out/$name.json" ;;
    n7-lowest)
      start $name 7
      timeout 200 "$bin" $flags bots --tables 2 --seats 8 --heats 1 --tier 0 --out "$out/$name.json" ;;
    n7-standing)
      start $name 7
      timeout 200 "$bin" $flags standing --out "$out/$name.json" ;;
    n7-stop1|n7-stop2)
      k=${name#n7-stop}
      start $name 7
      timeout 240 "$bin" $flags bots --tables 1 --seats 8 --heats 1 --tier 0 --out "$out/$name.json" &
      sleep 30
      for i in $(seq $((7 - k)) 6); do kill "$(cat "$run/v$i.pid")"; done
      echo "killed $k of 7 thirty seconds into the heat" >> "$out/$name.env"
      wait ;;
    n7-pause3)
      start $name 7
      timeout 300 "$bin" $flags bots --tables 1 --seats 8 --heats 1 --tier 0 --out "$out/$name.json" &
      sleep 30
      for i in 4 5 6; do kill -STOP "$(cat "$run/v$i.pid")"; done
      sleep 20
      for i in 4 5 6; do kill -CONT "$(cat "$run/v$i.pid")"; done
      echo "stopped 3 of 7 for twenty seconds, thirty seconds into the heat" >> "$out/$name.env"
      wait ;;
    n7-rekey)
      start $name 7
      timeout 240 "$bin" $flags bots --tables 1 --seats 8 --heats 1 --tier 0 --out "$out/$name.json" &
      sleep 25
      "$bin" $flags advance > /dev/null
      wait
      sed 's/\x1b\[[0-9;]*m//g' "$run/v0.log" | grep 'ceremony\|handoff\|term' | cut -c12-27,34-200 >> "$out/$name.env" ;;
    n4-load)
      start $name 4
      timeout 400 "$bin" $flags bots --tables 1 --seats 8 --heats 3 --tier 0 --out "$out/$name-bots.json" &
      sleep 20
      pid=$(cat "$run/v0.pid")
      for subs in 1 100 500 1000 2000; do
        t0=$(awk '{print $14+$15}' "/proc/$pid/stat")
        timeout 60 "$bin" $flags load --index 0 --subscribers $subs --table 0 --seconds 20 --out "$out/$name-$subs.json"
        t1=$(awk '{print $14+$15}' "/proc/$pid/stat")
        echo "subscribers=$subs gateway-validator cpu=$(( (t1 - t0) * 100 / $(getconf CLK_TCK) / 20 ))% of a core, rss=$(( $(awk '{print $24}' "/proc/$pid/stat") * 4 / 1024 ))MB" >> "$out/$name.env"
      done
      wait ;;
  esac
  finish
done
