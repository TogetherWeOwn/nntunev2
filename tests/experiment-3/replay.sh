#!/usr/bin/env bash
# Compares versions of the API on lab.sh's database with the first one named. Returns 0 only if every step passed.
#   replay.sh build WORK NAME [REF]      builds a commit, or the current files, as WORK/NAME
#   replay.sh run WORK ROUNDS NAME...    alternates them ROUNDS times over the searches QUERIES (queries.py) prints
#   replay.sh cases WORK NAME...         runs the current catalogue_search PostgreSQL tests on each, on an empty lab
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
root=$(cd "$here/../.." && pwd)
usage() { sed -n '2,5p' "$0" >&2; exit 2; }
[[ $# -ge 3 ]] || usage
cmd=$1 work=$(realpath -m "$2")
export NNTUNE_TEST_DATABASE_URL=postgresql://postgres@127.0.0.1:${LAB_PORT:-54183}/nntune_ci
case $cmd in
build)
  name=$3 out=$work/$3 src=$work/src search=workers/api/src/catalogue_search
  paths=(workers crates migrations fixtures docs containers scripts)
  # The excluded names are files and folders that build and run write in WORK.
  [[ $name =~ ^[[:alnum:]][[:alnum:]_-]*$ && ! $name =~ ^(src|target|queries)$ ]] ||
    { echo "'$name' cannot be a version's name: use letters, digits, - and _, but not src, target or queries" >&2; exit 2; }
  [[ ! -e $out || -f $out && -x $out ]] || { echo "$out exists and is not a program from an earlier build" >&2; exit 1; }
  mkdir -p "$work"
  rm -f "$out"
  mkdir "$src" # Fails if it exists, so the cleanup only ever removes a folder made here.
  trap 'rm -rf "$src"' EXIT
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
shutil.copy(built[-1], sys.argv[1])' "$out"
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
      export REPLAY_OUT=$work/$name.$i.tsv
      rm -f "$REPLAY_OUT"
      "$work/$name" --exact catalogue_search::replay::replay >"$work/run.log" 2>&1 || { tail -n 20 "$work/run.log" >&2; exit 1; }
    done
    flock -u 9
  done
  python3 "$here/compare.py" "$work" "$rounds" "${names[@]}"
  ;;
cases)
  status=0 log=$work/case.log
  for name in "${@:3}"; do
    tests=$("$work/$name" catalogue_search::postgres_tests:: --list | sed -n 's/: test$//p') || tests=
    [[ $tests ]] || { echo "$name FAILED to list any test"; status=1; }
    for case in $tests; do
      # A test program also returns 0 when it runs no test.
      if "$work/$name" --exact "$case" >"$log" 2>&1 && grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$log"; then
        echo "$name ok ${case##*:}"
      else
        status=1
        echo "$name FAILED ${case##*:}"
        { grep -A3 'panicked at' "$log" || tail -n 20 "$log"; } | cut -c1-400
      fi
    done
  done
  exit $status
  ;;
*) usage ;;
esac
