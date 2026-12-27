#!/bin/bash
# run.sh BEFORE LANDED BACK [TEST-NAMES-REGEX]   Tests the release and the way back of #3280 in order. Disposable Linux machine with Docker, Rust and Node only.
# Run it in a checkout of any of the three. Everything is on loopback, and every account and song is made up.
#   BEFORE   main without #3280        LANDED   main with it        BACK   what make-rollback.sh made
# Each lane has a copy of the database, one proxy and the APIs of all three. The two sites are built as CI does.
set -uo pipefail; s=() l=()
here=$(cd "$(dirname "$0")" && pwd) before=$1 landed=$2 back=$3 only=${4:-.}; root=$PWD; w=$(mktemp -d); export CARGO_TERM_COLOR=never CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
fail() { echo "SETUP FAILED, so nothing was tested: $*"; exit 1; }
# Upkeep that an earlier fetch left running in the background can change the shallow file under this one.
git config maintenance.auto false; git config gc.auto 0
for try in 1 2 3; do git fetch -q --depth 1 origin $before $landed $back && break; [ $try = 3 ] && fail fetch; sleep 5; done
git diff --quiet $landed $back -- . ':!workers/api' || { echo "BACK changes more than workers/api"; exit 1; }
for x in before landed api; do git worktree add -q --detach $w/$x $([ $x = before ] && echo $before || echo $landed) || fail worktree; done
echo "before $before, landed $landed, back $back, tree $(git rev-parse $back^{tree})"
# Sites and APIs at the same time.
npm i -g pnpm@10.34.7 > /dev/null 2>&1 || fail pnpm
for x in before landed; do (cd $w/$x/apps/web && pnpm install --frozen-lockfile && pnpm build && { [ $x = before ] || node node_modules/@playwright/test/cli.js install --with-deps chromium; }) > $w/site-$x.log 2>&1 & s[${#s[@]}]=$!; done
rustup toolchain install stable --profile minimal --no-self-update > $w/rust.log 2>&1 && rustup default stable >> $w/rust.log 2>&1 || fail rust
for x in before landed back; do
	cd $w/api && git checkout -q -f --detach ${!x} || fail checkout; cp $here/bridge.rs workers/api/src/order_bridge.rs
	sed -i '0,/^    include!("search_playable_postgres_tests.rs");/s//&\n    include!("order_bridge.rs");/' workers/api/src/handlers.rs; grep -q order_bridge workers/api/src/handlers.rs || fail "bridge in $x"
	cargo test --locked --manifest-path workers/api/Cargo.toml --features postgres-tests --lib --no-run > $w/api-$x.log 2>&1 || { grep -A8 '^error' $w/api-$x.log | head -80; fail "API $x"; }
	exe=$(sed -n 's/.*Executable .*(\(.*\))$/\1/p' $w/api-$x.log | tail -1); case $exe in /*) ;; *) [ -f $exe ] || exe=workers/api/$exe ;; esac; cp $exe $w/api-$x || fail "program $x"; echo "API $x built ${SECONDS}s"
done
for p in ${s[@]}; do wait $p || { tail -30 $w/site-*.log; fail "site or browser"; }; done; echo "sites built ${SECONDS}s"
docker pull -q postgres:18 > /dev/null || fail image; docker run -d --name order-pg -e POSTGRES_HOST_AUTH_METHOD=trust -p 127.0.0.1:5599:5432 postgres:18 -c fsync=off -c max_connections=300 > /dev/null || fail postgres
pg=postgresql://postgres@127.0.0.1:5599; for i in $(seq 60); do psql -q $pg/postgres -c 'SELECT 1' > /dev/null 2>&1 && break; sleep 1; done; q="psql -X -q -v ON_ERROR_STOP=1"
$q $pg/postgres -c 'CREATE DATABASE seeded' || fail database
for f in $w/landed/migrations/*.sql; do PGOPTIONS='-c search_path=public,pg_catalog -c client_min_messages=error' $q $pg/seeded -f $f > /dev/null || fail "$f"; done
python3 -I $here/seed.py | $q $pg/seeded -f - > /dev/null || fail seed
export ORDER_LISTENING='{"owner_user_id":"zj-owner","invite_ids":[9301,9302],"expires_at":4000000000}' PUBLIC_BROWSER_PLAYBACK=1
serve() { (cd $w/$1/apps/web && exec node node_modules/vite/bin/vite.js preview --bypass-lock --port $2 --strictPort --host 127.0.0.1) > $w/preview-$1.log 2>&1 & for i in $(seq 150); do curl -sf -o /dev/null http://127.0.0.1:$2/login && return; sleep 0.2; done; tail -30 $w/preview-$1.log; ls -ld $w/$1/apps/web/node_modules/vite $w/$1/apps/web/node_modules/.bin/vite; fail "site $1"; }
serve before 4192; serve landed 4191; export SITE_BEFORE=4192 SITE_LANDED=4191
d=$w/landed/apps/web/order; mkdir $d; cp $here/*.ts $d/
lane() { local n=$1 p=$((22000 + $1 * 10)); $q $pg/postgres -c "CREATE DATABASE lane$n TEMPLATE seeded" || return 9
	local i=0 x; for x in before landed back; do i=$((i + 1)); NNTUNE_TEST_DATABASE_URL=$pg/lane$n ORDER_PORT=$((p + i)) $w/api-$x --ignored --exact handlers::tests::order_bridge::serve --nocapture > $w/lane$n-$x.log 2>&1 & done
	for x in before landed back; do for i in $(seq 100); do grep -qs '^ready\|ready on' $w/lane$n-$x.log && break; sleep 0.1; done; done
	cd $d && API_BEFORE=$((p + 1)) API_LANDED=$((p + 2)) API_BACK=$((p + 3)) PROXY_PORT=$p RESULTS_DIR=$w/results-$n node ../node_modules/@playwright/test/cli.js test order.spec.ts -c playwright.config.ts -g "$only" --shard=$n/${LANES:-3} --fully-parallel > $w/lane$n.log 2>&1; }
for n in $(seq ${LANES:-3}); do lane $n & l[$n]=$!; done; bad=0; for n in ${!l[@]}; do wait ${l[$n]} || bad=1; done
for n in ${!l[@]}; do echo "== lane $n"; sed 's/\x1b\[[0-9;]*m//g' $w/lane$n.log | cut -c1-1500; done
echo "passed $(cat $w/lane?.log | grep -cE '^ +✓'), failed $(cat $w/lane?.log | grep -cE '^ +✘'), ${SECONDS}s"; exit $bad
