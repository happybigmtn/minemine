#!/usr/bin/env bash
# The durability runs on the fleet devnet (docs/build/DURABLE.md): validators that stop, start
# again, fall behind and join late, while eight agents play a heat.
#
#   durable.sh <out-dir> <step>...
#
# Unlike campaign.sh, the steps run on the network that is already up (fleet.sh start) and
# leave it up, because most of them need a chain that is some thousands of blocks old. Steps:
#
#   warm:<height>          wait until validator 0 has finalized that height
#   heat:<name>            a heat with nothing disturbed
#   killrestart:<name>     thirty seconds into a heat validator V is killed (SIGKILL); the loop
#                          it runs under starts it again on its disk
#   down:<name>            validator V is taken down and stays down; then a heat is played
#   back:<name>            a heat is started, and thirty seconds in validator V is started again
#   join:<name>            thirty seconds into a heat validator J, which has no storage, is
#                          started for the first time
#   twodown:<name>         thirty seconds into a heat validators V and W are taken down; twenty
#                          seconds later both are started again
#   sleep:<seconds>        wait
#
# Each heat's report goes to <out-dir>/<name>.json (summarize.py reads it), and beside it
# <name>.env has the hosts' load before and after, what was done and when, and what the
# disturbed validators logged about restarting, syncing and catching up.
#
# Settings: V (default 3), W (default 4), J (default 4), CLIENT (the host the agents run on,
# default validator 0's), GATEWAY (the validator whose gateway they use, default 2), and
# FIRST_PLAYER (the first of the eight accounts the first heat uses, default 0; each heat takes
# the next eight).
set -uo pipefail
out=$1; shift
here=$(cd "$(dirname "$0")" && pwd)
fleet="$here/fleet.sh"
V=${V:-3}; W=${W:-4}; J=${J:-4}
CLIENT=${CLIENT:-0}; GATEWAY=${GATEWAY:-2}
player=${FIRST_PLAYER:-0}
mkdir -p "$out"

now() { date -u +%H:%M:%S.%3N; }
note() { echo "$(now) $*" | tee -a "$out/$name.env"; }
hosts_line() { echo "$1 hosts: $("$fleet" load) at=$(date -u +%H:%M:%S)" >> "$out/$name.env"; }

# The last height validator $1 has logged as final (it logs every fiftieth).
height_of() { "$fleet" logs "$1" 400 | grep -o 'finalized.*height=[0-9]*' | tail -1 | grep -o '[0-9]*$'; }

# Eight agents play one heat through one gateway; the report goes to the run's file.
heat() {
  CLIENT_TIMEOUT=${HEAT_TIMEOUT:-600} "$fleet" client "$CLIENT" bots --tables 1 --seats 8 --heats 1 --tier 0 \
    --first-player "$player" --gateway "$GATEWAY" > "$out/$name.json" 2> "$out/$name.agents.log"
  player=$(( (player + 8) % 240 ))
}

# What a validator logged about coming back, since it was last started.
came_back() {
  for i in "$@"; do
    "$fleet" logs "$i" 3000 | awk '/^== (started|validator)/ { buf = "" } { buf = buf $0 "\n" } END { printf "%s", buf }' |
      grep -E '^==|restarted from disk|shares loaded|far behind|synced to a peer|caught up|does not verify|consensus initialized' |
      cut -c1-220 | sed "s|^|v$i: |" >> "$out/$name.env"
  done
}

finish() {
  "$fleet" status >> "$out/$name.env"
  hosts_line after
}

for step in "$@"; do
  kind=${step%%:*}; name=${step#*:}
  case $kind in
    warm)
      until h=$(height_of 0) && [ "${h:-0}" -ge "$name" ]; do sleep 20; done
      echo "$(now) validator 0 is at height $h" ;;
    sleep)
      sleep "$name" ;;
    heat)
      rm -f "$out/$name.env"; hosts_line before
      note "a heat with nothing disturbed, at height $(height_of 0)"
      heat; finish ;;
    killrestart)
      rm -f "$out/$name.env"; hosts_line before
      heat & sleep 30
      note "killed validator $V with SIGKILL thirty seconds into the heat, at height $(height_of 0); its loop starts it again"
      "$fleet" kill "$V" KILL
      wait; sleep 5
      came_back "$V"; finish ;;
    down)
      rm -f "$out/$name.env"; hosts_line before
      note "took validator $V down at height $(height_of 0); it stays down through this heat"
      "$fleet" down "$V"
      heat; finish ;;
    back)
      rm -f "$out/$name.env"; hosts_line before
      heat & sleep 30
      note "started validator $V again thirty seconds into the heat, at height $(height_of 0)"
      "$fleet" restart "$V" >> "$out/$name.env"
      wait; sleep 5
      came_back "$V"; finish ;;
    join)
      rm -f "$out/$name.env"; hosts_line before
      heat & sleep 30
      note "started validator $J for the first time, on no storage, thirty seconds into the heat, at height $(height_of 0)"
      "$fleet" restart "$J" >> "$out/$name.env"
      wait; sleep 5
      came_back "$J"; finish ;;
    twodown)
      rm -f "$out/$name.env"; hosts_line before
      heat & sleep 30
      note "took validators $V and $W down thirty seconds into the heat, at height $(height_of 0)"
      "$fleet" down "$V"; "$fleet" down "$W"
      note "both are down"
      sleep 20
      note "starting both again"
      "$fleet" restart "$V" >> "$out/$name.env"; "$fleet" restart "$W" >> "$out/$name.env"
      wait; sleep 5
      came_back "$V" "$W"; finish ;;
    *) echo "unknown step $step" >&2 ;;
  esac
done
