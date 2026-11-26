#!/usr/bin/env bash
set -euo pipefail

# Execute all Kani proof harnesses (or an explicit list passed as args) in chain/kernel.
# Writes summary lines ("PASS <harness> <seconds>s" / "FAIL <harness> <seconds>s") to
# chain/kernel/fv/logs/summary.txt and exits non-zero if any harness fails.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
KERNEL_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
MANIFEST="$SCRIPT_DIR/manifest.json"
LOG_DIR="${KANI_LOG_DIR:-$SCRIPT_DIR/logs}"

mkdir -p "$LOG_DIR"
SUMMARY="$LOG_DIR/summary.txt"
: > "$SUMMARY"

if [ "$#" -gt 0 ]; then
  HARNESSES=("$@")
else
  mapfile -t HARNESSES < <(python3 -c '
import json, sys
with open(sys.argv[1], "r", encoding="utf-8") as f:
    data = json.load(f)
for h in data["harnesses"]:
    print(h["name"])
' "$MANIFEST")
fi

if [ "${#HARNESSES[@]}" -eq 0 ]; then
  echo "error: no harnesses found in $MANIFEST" >&2
  exit 1
fi

cd "$KERNEL_DIR"
echo "Kani version: $(cargo-kani --version 2>&1 | tr '\n' ' ')"
echo "Running ${#HARNESSES[@]} Kani harness(es) in $KERNEL_DIR..."

FAILED=0
for h in "${HARNESSES[@]}"; do
  start_s=$(date +%s)
  log_file="$LOG_DIR/${h}.log"
  echo "--- [$h] ---"
  if cargo kani -Z stubbing --harness "$h" >"$log_file" 2>&1; then
    end_s=$(date +%s)
    elapsed=$((end_s - start_s))
    echo "PASS $h ${elapsed}s" | tee -a "$SUMMARY"
  else
    end_s=$(date +%s)
    elapsed=$((end_s - start_s))
    echo "FAIL $h ${elapsed}s (see $log_file)" | tee -a "$SUMMARY"
    tail -n 40 "$log_file" >&2 || true
    FAILED=1
  fi
done

echo "=== Summary ==="
cat "$SUMMARY"
if [ "$FAILED" -ne 0 ]; then
  exit 1
fi
