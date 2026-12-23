#!/bin/bash
# Boat only. Run Playwright specs against the build that variant.sh serves. Exits with Playwright's code, or 2 when nothing is served.
# usage: spec.sh VARIANT TAG WORKERS PLAYWRIGHT_ARGS...   (output goes to $HOME/logs/VARIANT-TAG.log)
set -euo pipefail
[ $# -ge 3 ] || { sed -n 3p "$0"; exit 2; }
n=$1 tag=$2 w=$3; shift 3
log=$HOME/logs/$n-$tag.log
mkdir -p "$HOME/logs"
docker exec "$n" curl -fs -o /dev/null http://localhost:4173/install || { echo "$n: no server" | tee "$log"; exit 2; }
rc=0
docker exec "$n" pnpm exec playwright test --reporter=list --output="/tmp/out-$tag" --trace=off --workers="$w" "$@" >"$log" 2>&1 || rc=$?
echo "exit $rc" >>"$log"
exit $rc
