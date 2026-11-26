#!/usr/bin/env bash
# The measurement campaign: each run is a fresh network of separate validator processes. Results
# go to <out>/<name>.json, with the machines' load and I/O pressure before and after each run in
# <out>/<name>.env, because the machines are shared.
#   campaign.sh <scratch-dir> <out-dir> [run names...]
#
# By default every validator runs on this machine (net.sh). With FLEET=1 the network is the
# devnet, one validator per fleet host (fleet.sh, which must have built and copied the binary
# first); the agents then run on validator CLIENT's host (default 0) and all go to validator
# GATEWAY's gateway (default 2), so that they cross the network to a validator that is the
# leader in only one view of n.
#
# Run names: nN-lowest (N validators, eight agents, one heat at the lowest tier), nN-stopK (K
# validators killed thirty seconds into the heat), nN-pauseK (K stopped for twenty seconds,
# thirty seconds in), and n4-batched, n7-lowest (two tables), n7-standing, n7-rekey, n4-load.
# The validators killed or stopped are the last K. A suffix -rM names a repeat of a run.
set -uo pipefail
scratch=$1; out=$2; shift 2
here=$(cd "$(dirname "$0")" && pwd)
bin=${MINE_VALIDATOR:-${CARGO_TARGET_DIR:-target}/release/mine-validator}
mkdir -p "$scratch" "$out"
runs=${*:-n4-lowest n4-batched n7-lowest n7-standing n7-stop1 n7-stop2 n7-pause3 n7-rekey n4-load}
fleet="$here/fleet.sh"

env_line() { echo "$1 load=$(cut -d' ' -f1-3 /proc/loadavg) io=$(sed -n 's/^some avg10=\([0-9.]*\).*/\1/p' /proc/pressure/io) at=$(date -u +%H:%M:%S)"; }

if [ -n "${FLEET:-}" ]; then
  CLIENT=${CLIENT:-0}; GATEWAY=${GATEWAY:-2}
  host_line() { echo "$1 hosts: $("$fleet" load) at=$(date -u +%H:%M:%S)"; }
  start() { # name validators [flags]
    run="$scratch/$1"; rm -rf "$run"; mkdir -p "$run"; shift
    # A measurement network on the fleet's devnet ports: the deterministic test keys, named as
    # such, on public addresses. Never the phone devnet's directory or ports.
    FLEET_ALLOW_PUBLIC_TEST_KEYS=1 "$fleet" start "$@" > "$run/start.log"
    "$fleet" wait
  }
  # A client of the network, given a time limit in seconds; its report comes to stdout.
  client() { local t=$1; shift; CLIENT_TIMEOUT=$t "$fleet" client "$CLIENT" "$@"; }
  env_line() { :; }
  agents() { client "$@" --gateway "$GATEWAY"; }
  # Killed and kept down: `fleet.sh kill` would let the loop start it again.
  vkill() { "$fleet" down "$1"; }
  vpause() { local s=$1; shift; for i in "$@"; do "$fleet" pause "$i" "$s" & done; wait; }
  usage() { "$fleet" status; }
  finish() {
    usage >> "$out/$name.env"; host_line after >> "$out/$name.env"
    "$fleet" collect "$run" > /dev/null; "$fleet" stop > /dev/null
    grep -h 'WARN\|ERROR' "$run"/v*.log | cut -c29-140 | sort | uniq -c | sort -rn | head -5 >> "$out/$name.env"
    rm -rf "$run"
  }
  quiet() { :; }
else
  host_line() { :; }
  start() { # name validators [flags]
    run="$scratch/$1"; rm -rf "$run"; local n=$2; shift 2
    "$here/net.sh" start "$run" "$n" "$@"
    flags=$(cat "$run/flags")
    # Wait for the first blocks rather than a fixed time: a busy disk can hold a start back.
    for _ in $(seq 1 120); do
      grep -q 'finalized' "$run"/v0.log 2>/dev/null && break
      sleep 1
    done
  }
  # shellcheck disable=SC2086
  client() { local t=$1; shift; timeout "$t" "$bin" $flags "$@"; }
  agents() { client "$@" ${GATEWAY:+--gateway "$GATEWAY"}; }
  vkill() { kill "$(cat "$run/v$1.pid")"; }
  vpause() {
    local s=$1; shift
    for i in "$@"; do kill -STOP "$(cat "$run/v$i.pid")"; done
    sleep "$s"
    for i in "$@"; do kill -CONT "$(cat "$run/v$i.pid")"; done
  }
  usage() { # cpu% and resident MB of every validator, averaged over its life
    for f in "$run"/v*.pid; do
      [ -e "$f" ] || continue
      ps -o pcpu=,rss= -p "$(cat "$f")" 2>/dev/null | awk -v n="$(basename "$f" .pid)" '{printf "%s cpu=%s%% rss=%dMB\n", n, $1, $2/1024}'
    done
  }
  finish() { usage >> "$out/$name.env"; env_line after >> "$out/$name.env"; "$here/net.sh" stop "$run"; grep -h 'WARN\|ERROR' "$run"/v*.log | sed 's/\x1b\[[0-9;]*m//g' | cut -c29-140 | sort | uniq -c | sort -rn | head -5 >> "$out/$name.env"; rm -rf "$run"; }
  quiet() { # Wait, up to QUIET_WAIT seconds, for the disk to be free enough to run a network on.
    for _ in $(seq 1 $(( ${QUIET_WAIT:-900} / 5 ))); do
      io=$(sed -n 's/^some avg10=\([0-9]*\).*/\1/p' /proc/pressure/io)
      [ "${io:-0}" -lt "${QUIET_IO:-15}" ] && return 0
      sleep 5
    done
    return 1
  }
fi

for name in $runs; do
  rm -f "$out/$name.env"
  quiet || echo "started with the disk still busy" > "$out/$name.env"
  env_line before >> "$out/$name.env"
  host_line before >> "$out/$name.env"
  kind=${name%-r[0-9]*}
  n=${kind%%-*}; n=${n#n}
  case $kind in
    n4-batched)
      # The settled tick of the first batched tier: 60 s.
      start "$name" 4 --tick-ms 60000
      agents 500 bots --tables 1 --seats 8 --heats 1 --tier 1 > "$out/$name.json" ;;
    n7-lowest)
      start "$name" 7
      agents 400 bots --tables 2 --seats 8 --heats 1 --tier 0 > "$out/$name.json" ;;
    n[0-9]-lowest)
      start "$name" "$n"
      agents 400 bots --tables 1 --seats 8 --heats 1 --tier 0 > "$out/$name.json" ;;
    n7-standing)
      start "$name" 7
      client 400 standing > "$out/$name.json" ;;
    n[0-9]-stop[0-9])
      k=${kind#*-stop}
      start "$name" "$n"
      agents 400 bots --tables 1 --seats 8 --heats 1 --tier 0 > "$out/$name.json" &
      sleep 30
      for i in $(seq $((n - k)) $((n - 1))); do vkill "$i"; done
      echo "killed $k of $n thirty seconds into the heat at $(date -u +%H:%M:%S)" >> "$out/$name.env"
      wait ;;
    n[0-9]-pause[0-9])
      k=${kind#*-pause}
      start "$name" "$n"
      agents 400 bots --tables 1 --seats 8 --heats 1 --tier 0 > "$out/$name.json" &
      sleep 30
      echo "stopping $k of $n for twenty seconds, thirty seconds into the heat, at $(date -u +%H:%M:%S)" >> "$out/$name.env"
      # shellcheck disable=SC2046
      vpause 20 $(seq $((n - k)) $((n - 1)))
      wait ;;
    n7-rekey)
      start "$name" 7
      agents 400 bots --tables 1 --seats 8 --heats 1 --tier 0 > "$out/$name.json" &
      sleep 25
      client 60 advance > /dev/null
      wait
      grep -h 'ceremony\|handoff\|term' "$run/v0.log" 2>/dev/null | sed 's/\x1b\[[0-9;]*m//g' | cut -c12-27,34-200 >> "$out/$name.env" ;;
    n4-load)
      [ -z "${FLEET:-}" ] || { echo "n4-load reads a local validator's /proc and runs on one machine only" >&2; continue; }
      start "$name" 4
      client 600 bots --tables 1 --seats 8 --heats 3 --tier 0 > "$out/$name-bots.json" &
      sleep 20
      pid=$(cat "$run/v0.pid")
      for subs in 1 100 500 1000 2000; do
        t0=$(awk '{print $14+$15}' "/proc/$pid/stat")
        client 60 load --index 0 --subscribers $subs --table 0 --seconds 20 > "$out/$name-$subs.json"
        t1=$(awk '{print $14+$15}' "/proc/$pid/stat")
        echo "subscribers=$subs gateway-validator cpu=$(( (t1 - t0) * 100 / $(getconf CLK_TCK) / 20 ))% of a core, rss=$(( $(awk '{print $24}' "/proc/$pid/stat") * 4 / 1024 ))MB" >> "$out/$name.env"
      done
      wait ;;
    *) echo "unknown run $name" >&2; continue ;;
  esac
  finish
done
