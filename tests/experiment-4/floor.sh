#!/usr/bin/env bash
# Try one stage under several hard memory limits at once: floor.sh <tree> <snapshot> <new work dir> <stage> <MB>...
# Extra measure.py arguments go in EXTRA. Prints pass or killed for each limit.
set -uo pipefail
tree="$1"; snapshot="$2"; work="$3"; stage="$4"; shift 4
here="$(cd "$(dirname "$0")" && pwd)"
mkdir -p "$work"
for limit in "$@"; do
  # shellcheck disable=SC2086
  python3 -B "$here/measure.py" "$tree" "$snapshot" "$work/$stage-$limit" --stages "$stage" --limit "$limit" ${EXTRA:-} > "$work/$stage-$limit.json" 2>/dev/null &
done
wait
for limit in "$@"; do
  python3 -I - "$limit" "$work/$stage-$limit.json" <<'PY'
import json, sys
result = json.loads(open(sys.argv[2]).readline())
print(f"{result['stage']} at {sys.argv[1]} MB: {'pass' if result['exit'] == 0 else 'killed' if result['oom_kills'] or result['exit'] == -9 else 'FAILED'}, {result['seconds']} s")
PY
done
