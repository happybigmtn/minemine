#!/usr/bin/env bash
# Every native measurement the specification quotes, in one run. Other work on the machine
# can only slow a run, so each figure is repeated and the fastest is the one to read.
#
#   ./measure.sh > results/$(date +%F)-native.txt
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$here/../entropy"
cargo build --release -p draupnir-bench 2>/dev/null
bench=target/release/draupnir-bench

echo "# machine: $(grep -m1 'model name' /proc/cpuinfo | cut -d: -f2 | xargs), $(nproc) cores, $(grep -m1 MHz /proc/cpuinfo | cut -d: -f2 | xargs) MHz"
echo "# $(rustc --version); $(uname -sr); $(date -u +%FT%TZ); load $(cut -d' ' -f1-3 /proc/loadavg)"
for backend in b64 b32 b28; do
  for _ in 1 2 3 4 5; do "$bench" squarings 1000000 "$backend"; done
done
if command -v gcc >/dev/null && echo '#include <gmp.h>' | gcc -E - >/dev/null 2>&1; then
  mkdir -p "$here/scratch"
  gcc -O2 -o "$here/scratch/gmpref" "$here/gmpref.c" -lgmp
  for _ in 1 2 3 4 5; do "$here/scratch/gmpref" 2000000; done
  rm -rf "$here/scratch"
fi
# The piece sizes: this lane's recommendation, the GDD's minute, the GDD's round delay.
for t in 180000 900000 3370000; do
  for _ in 1 2 3; do "$bench" piece "$t" $((16 << 20)); done
done
# The round delay and the beacon with more memory for the proof, as a standby machine has.
for _ in 1 2 3; do "$bench" piece 3370000 $((256 << 20)); done
"$bench" piece 36000000 $((256 << 20))
"$bench" verify 180000 5000
