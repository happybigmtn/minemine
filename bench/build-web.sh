#!/usr/bin/env bash
# Builds the benchmark for the browser: the same Rust, compiled to WebAssembly, copied
# beside the page that runs it.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$here/../entropy"
cargo build --release -p draupnir-bench --target wasm32-wasip1
cp target/wasm32-wasip1/release/draupnir-bench.wasm "$here/web/draupnir-bench.wasm"
ls -l "$here/web/draupnir-bench.wasm"
