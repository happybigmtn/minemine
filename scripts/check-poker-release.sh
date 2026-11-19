#!/usr/bin/env bash
# Run only on approved build capacity. Keep the logs even on a failed or unselected test.
set -euo pipefail
umask 077
if [[ $# != 1 || $1 != /* ]]; then echo 'usage: check-poker-release.sh NEW_ABSOLUTE_EVIDENCE_DIR' >&2; exit 2; fi
out=$1
mkdir -- "$out"
cd "$(dirname -- "$0")/.."
export CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true
check() {
  local package=$1 target=$2 name=$3 log="$out/$2.log"
  cargo test --locked --offline --release -p "$package" --features toy --test "$target" -- "$name" --exact --format pretty >"$log" 2>&1 || { cat "$log"; return 1; }
  cat "$log"
  grep -Fxq "test $name ... ok" "$log" && grep -Eq '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$log"
}
check mine-poker-crypto crypto the_toy_backend_is_absent
check mine-table games poker_is_catalogued_exactly_where_the_toy_backend_is
