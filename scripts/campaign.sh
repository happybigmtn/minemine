#!/usr/bin/env bash
# The measurement runs behind docs/chain/ARCHITECTURE.md and LANE-REPORT.md. Each writes one JSON under evidence/.
set -u
cd "$(dirname "$0")/.."
run() { name=$1; shift; echo "== $name"; python3 scripts/localnet.py "$@" --out "evidence/$name.json" > /dev/null 2>&1 || echo "   $name failed"; }
run n4-open --validators 4 --heats 2
run n4-sealed --validators 4 --heats 1 --sealed
run n10-open --validators 10 --heats 2
run n10-sealed --validators 10 --heats 1 --sealed
run n10-stop1 --validators 10 --heats 2 --stop 1@40
run n10-stop3 --validators 10 --heats 2 --stop 3@40
run n10-pause4 --validators 10 --heats 2 --pause 4@40:20
run n10-delay1 --validators 10 --heats 1 --seed-delay 1
run n10-block100 --validators 10 --heats 1 --block-ms 100
run n10-tables12 --validators 10 --heats 1 --tables 12
