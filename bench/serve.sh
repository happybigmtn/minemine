#!/usr/bin/env bash
# Builds the benchmark and serves it, so a phone on the same network can open it.
#   ./serve.sh [port]      default 8080
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
"$here/build-web.sh"
port="${1:-8080}"
echo
echo "Open on the phone:  http://$(hostname -I 2>/dev/null | awk '{print $1}'):$port/"
echo "Stop with Ctrl-C."
cd "$here/web"
exec python3 -m http.server "$port" --bind 0.0.0.0
