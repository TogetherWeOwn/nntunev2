#!/bin/bash
# Boat only. Fresh PostgreSQL 18, all migrations, then the named tests of workers/api. Fails when no test ran.
# usage: [EXPLAIN=ms] [DB='name...'] [KIND=--lib] [THREADS=1] box-test.sh TREE LOG FILTER...   (TREE and LOG are relative to $HOME)
# DB lists the databases that the tests name. The first one goes into NNTUNE_TEST_DATABASE_URL.
set -euo pipefail
[ $# -ge 3 ] || { sed -n 3p "$0"; exit 2; }
tree=$HOME/$1 log=$HOME/$2; shift 2
bin=/usr/lib/postgresql/18/bin port=54397 explain=${EXPLAIN:-}
read -ra databases <<<"${DB:-nntune_search_ci}"
export PATH=$HOME/.cargo/bin:$PATH PGHOST=127.0.0.1 PGPORT=$port PGUSER=postgres
d=$(mktemp -d /tmp/pg.XXXX)
cleanup() {
	"$bin/pg_ctl" -D "$d/data" -m immediate stop >/dev/null 2>&1 || true
	[ -z "$explain" ] || cp "$d/log" "$log.pglog" || true
	rm -rf "$d"
}
trap cleanup EXIT

"$bin/initdb" -D "$d/data" -U postgres -A trust --no-sync >/dev/null
options="-k $d -c listen_addresses=127.0.0.1 -p $port -c fsync=off"
[ -z "$explain" ] || options+=" -c shared_preload_libraries=auto_explain -c auto_explain.log_min_duration=$explain -c auto_explain.log_analyze=on -c auto_explain.log_buffers=on -c auto_explain.log_parameter_max_length=60 -c log_parameter_max_length=60"
"$bin/pg_ctl" -D "$d/data" -l "$d/log" -w -o "$options" start >/dev/null

cd "$tree"
"$bin/createdb" nntune_ci
for f in migrations/*.sql; do
	PGOPTIONS='-c search_path=public,pg_catalog -c client_min_messages=warning' "$bin/psql" -d nntune_ci -Xq -v ON_ERROR_STOP=1 -f "$f" >/dev/null
done
for db in "${databases[@]}"; do [ "$db" = nntune_ci ] || "$bin/createdb" -T nntune_ci "$db"; done

# Each tree gets its own target directory: two trees in one clash on the path crates, and every mutant then looks caught.
export NNTUNE_TEST_DATABASE_URL=postgresql://postgres:x@localhost:$port/${databases[0]} CARGO_TARGET_DIR=$tree-target
rc=0
# shellcheck disable=SC2086 # KIND may hold several words, such as "--test name"
cargo test --manifest-path workers/api/Cargo.toml --features postgres-tests ${KIND:---lib} "$@" -- --test-threads="${THREADS:-1}" --nocapture >"$log" 2>&1 || rc=$?
grep -E '^error|^test result|FAILED$' "$log" | head -30 || true
if [ $rc = 0 ] && ! grep -qE '^test result: ok\. [1-9]' "$log"; then
	echo "no test ran for: $*"
	exit 3
fi
exit $rc
