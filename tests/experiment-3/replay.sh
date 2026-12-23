#!/usr/bin/env bash
# Runs versions of the API against lab.sh's database and compares them with the first one named.
#   replay.sh build WORK NAME [REF]      builds a commit, or the current files, as WORK/NAME
#   replay.sh run WORK ROUNDS NAME...    alternates them ROUNDS times over the searches QUERIES (queries.py) prints
#   replay.sh cases WORK NAME...         runs the current catalogue_search PostgreSQL tests on each, on an empty lab
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
root=$(cd "$here/../.." && pwd)
[[ $# -ge 3 ]] || { sed -n '2,5p' "$0" >&2; exit 2; }
cmd=$1 work=$(realpath -m "$2")
export NNTUNE_TEST_DATABASE_URL=postgresql://postgres@127.0.0.1:${LAB_PORT:-54183}/nntune_ci
case $cmd in
build)
  name=$3 src=$work/src search=workers/api/src/catalogue_search
  paths=(workers crates migrations fixtures docs containers scripts)
  rm -rf "$src"
  mkdir -p "$src"
  # New file times: Cargo would otherwise take the second version built at this path for the first.
  if [[ $# -gt 3 ]]; then git -C "$root" archive "$4" "${paths[@]}"
  else (cd "$root" && git ls-files -z "${paths[@]}" | tar -c --null -T -); fi | tar -xm -C "$src"
  cp "$root/$search/postgres_tests.rs" "$src/$search/postgres_tests.rs"
  printf '\n#[cfg(all(test, feature = "postgres-tests"))]\n#[path = "%s/replay.rs"]\nmod replay;\n' "$here" >>"$src/$search.rs"
  CARGO_TARGET_DIR=$work/target CARGO_PROFILE_DEV_DEBUG=0 cargo test --locked --no-run --lib --features postgres-tests \
    --manifest-path "$src/workers/api/Cargo.toml" --message-format=json |
    python3 -c '
import json, shutil, sys
built = [m["executable"] for m in map(json.loads, sys.stdin) if m.get("executable")]
shutil.copy(built[-1], sys.argv[1])' "$work/$name"
  rm -rf "$src"
  ;;
run)
  rounds=$3 names=("${@:4}")
  PYTHONDONTWRITEBYTECODE=1 python3 "$here/${QUERIES:-queries.py}" >"$work/queries"
  export REPLAY_QUERIES=$work/queries REPLAY_COUNTER=$here/instructions.py
  exec 9>>"${TIMING_LOCK:-/tmp/experiment-timing.lock}"
  for ((i = 1; i <= rounds; i++)); do
    flock 9
    for ((n = 0; n < ${#names[@]}; n++)); do
      name=${names[(n + i - 1) % ${#names[@]}]}
      REPLAY_OUT=$work/$name.$i.tsv "$work/$name" --exact catalogue_search::replay::replay >/dev/null
    done
    flock -u 9
  done
  python3 "$here/compare.py" "$work" "$rounds" "${names[@]}"
  ;;
cases)
  for name in "${@:3}"; do
    for case in $("$work/$name" catalogue_search::postgres_tests:: --list | sed -n 's/: test$//p'); do
      if "$work/$name" --exact "$case" >"$work/case.log" 2>&1; then echo "$name ok ${case##*:}"
      else echo "$name FAILED ${case##*:}"; grep -A3 'panicked at' "$work/case.log" | cut -c1-400; fi
    done
  done
  ;;
esac
