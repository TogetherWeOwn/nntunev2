#!/usr/bin/env bash
# Replays the searches through the real Rust code of two commits and compares every answer.
#   replay.sh build WORK BASE_REF      builds BASE_REF and the current files into WORK/base and WORK/new
#   replay.sh run WORK ROUNDS [REGEX]  alternates them ROUNDS times on lab.sh's database, one search at a time
#   replay.sh report WORK              prints the comparison again
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
root=$(cd "$here/../.." && pwd)
cmd=$1 work=$(realpath -m "$2")
build() {
  local name=$1 src=$work/src-$1
  printf '\n#[cfg(all(test, feature = "postgres-tests"))]\n#[path = "%s/replay.rs"]\nmod replay;\n' "$here" \
    >>"$src/workers/api/src/catalogue_search.rs"
  CARGO_TARGET_DIR=$work/target CARGO_PROFILE_DEV_DEBUG=0 cargo test --locked --no-run --lib --features postgres-tests \
    --manifest-path "$src/workers/api/Cargo.toml" --message-format=json |
    python3 -c '
import json, sys
print(*[m["executable"] for m in map(json.loads, sys.stdin) if m.get("executable")][-1:])' >"$work/path"
  cp "$(cat "$work/path")" "$work/$name"
  rm -rf "$src"
}
case $cmd in
build)
  mkdir -p "$work/src-base" "$work/src-new"
  paths=(workers crates migrations fixtures docs containers scripts)
  git -C "$root" archive "$3" "${paths[@]}" | tar -x -C "$work/src-base"
  git -C "$root" ls-files -z "${paths[@]}" | (cd "$root" && tar -c --null -T -) | tar -x -C "$work/src-new"
  build base
  build new
  ;;
run)
  PYTHONDONTWRITEBYTECODE=1 python3 "$here/queries.py" | grep -P "^${4:-.*}\t" >"$work/queries"
  export REPLAY_QUERIES=$work/queries REPLAY_COUNTER=$here/instructions.py
  export NNTUNE_TEST_DATABASE_URL=postgresql://postgres@127.0.0.1:${LAB_PORT:-54183}/nntune_ci
  for ((i = 1; i <= $3; i++)); do
    order=(base new)
    ((i % 2)) || order=(new base)
    for name in "${order[@]}"; do
      REPLAY_OUT=$work/$name.$i.tsv flock "${TIMING_LOCK:-/tmp/experiment-timing.lock}" \
        "$work/$name" --exact catalogue_search::replay::replay >/dev/null
    done
  done
  python3 "$here/compare.py" "$work"
  ;;
report) python3 "$here/compare.py" "$work" ;;
*) sed -n '2,5p' "$0" >&2; exit 2 ;;
esac
