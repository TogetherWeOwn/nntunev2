#!/usr/bin/env bash
# CPU seconds of the ETL, old and new in turn: speed.sh <old tree> <new tree> <snapshot> <new work dir> [pairs]
# Runs share a lock so that two timing jobs on one machine never overlap.
set -euo pipefail
# shellcheck disable=SC2034 # read by name in the loop
old="$1" new="$2"
snapshot="$3" work="$4" pairs="${5:-5}"
exec 9> /tmp/experiment-timing.lock
flock 9
for ((pair = 1; pair <= pairs; pair++)); do
  for side in old new; do
    dump="$work/$side-$pair"
    mkdir -p "$dump"
    find "$snapshot" -maxdepth 1 -type f -exec ln -s -t "$dump" {} +
    TIMEFORMAT="$side %U %S %R"
    time DUMP_TS=2026-12-01T00:00:00Z bash "${!side}/containers/mb-import/etl.sh" "$dump" >/dev/null
  done
done 2>&1 | awk '{ cpu = $2 + $3; print $1, "cpu", cpu, "wall", $4; n[$1]++; v[$1, n[$1]] = cpu }
  END { for (s in n) { for (i = 1; i <= n[s]; i++) for (j = i + 1; j <= n[s]; j++) if (v[s, j] < v[s, i]) { t = v[s, i]; v[s, i] = v[s, j]; v[s, j] = t }
    print s, "median cpu", v[s, int((n[s] + 1) / 2)], "range", v[s, 1], "to", v[s, n[s]] } }'
