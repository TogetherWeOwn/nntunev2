#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 0 ] || [ "${DATABASE_URL+x}" = x ]; then
  echo 'external database targets and arguments are not accepted' >&2
  exit 1
fi

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
tmp="$(mktemp -d)"
cleanup() {
  if [ -s "$tmp/container-id" ]; then
    id="$(<"$tmp/container-id")"
    if [[ "$id" =~ ^[0-9a-f]{64}$ ]]; then
      env -i PATH=/usr/bin:/bin /usr/bin/docker rm -fv "$id" >/dev/null
    fi
  fi
  rm -rf -- "$tmp"
}
trap cleanup EXIT

docker_clean() { env -i PATH=/usr/bin:/bin /usr/bin/docker "$@"; }
docker_clean run -d --cidfile "$tmp/container-id" \
  -e POSTGRES_PASSWORD=ci-throwaway -e POSTGRES_DB=nntune_ci \
  -p 127.0.0.1::5432 \
  public.ecr.aws/docker/library/postgres:18@sha256:74935e72241653ca55e0414067e6d8763aceb8a810eb51b452253ec3dcfc4336 >/dev/null
id="$(<"$tmp/container-id")"
[[ "$id" =~ ^[0-9a-f]{64}$ ]]
for _ in {1..60}; do
  if docker_clean exec "$id" pg_isready -h 127.0.0.1 -U postgres -d nntune_ci >/dev/null 2>&1; then
    break
  fi
  sleep 1
done
docker_clean exec "$id" pg_isready -h 127.0.0.1 -U postgres -d nntune_ci >/dev/null

psql_run() {
  docker_clean exec -i -e PGOPTIONS='-c search_path=public,pg_catalog' "$id" \
    psql -U postgres -X -q -v ON_ERROR_STOP=1 "$@"
}
for db in nntune_app_ci nntune_mirror_ci; do
  psql_run -d nntune_ci -c "CREATE DATABASE $db"
done

python3 - "$root" > "$tmp/migrations" <<'PYEOF'
import sys, tomllib
from pathlib import Path
root = Path(sys.argv[1])
with (root / 'migrations/manifest.toml').open('rb') as fh:
    migrations = tomllib.load(fh)['migration']
for target in ('app', 'mirror'):
    files = [m['file'] for m in migrations if m['target'] == target]
    if not files:
        sys.exit(f'no {target}-target migrations in manifest')
    for name in files:
        if Path(name).name != name or '\n' in name or '\t' in name:
            sys.exit('invalid migration filename')
        print(f'{target}\t{name}')
PYEOF
while IFS=$'\t' read -r target name; do
  printf 'migrate %s: %s\n' "$target" "$name"
  psql_run -d "nntune_${target}_ci" < "$root/migrations/$name"
done < "$tmp/migrations"

fixtures="$root/workers/api/tests/fixtures"
psql_run -d nntune_ci -c 'CREATE DATABASE nntune_playlist_ci TEMPLATE nntune_app_ci'
psql_run -d nntune_playlist_ci \
  -v corpus="$(<"$fixtures/legacy-playlists-v1.json")" \
  -v playlist_schema="$(cat "$fixtures/private_playlist_tables.sql" "$fixtures/private_playlist_schema.sql")" \
  -v playlist_crud="$(<"$fixtures/private_playlist_crud.sql")" \
  < "$fixtures/private_playlist_rehearsal.sql"

locator_schema="$(<"$fixtures/storage_s3_locator_schema.sql")"
locator_fixture="$fixtures/storage_s3_locator_upgrade.sql"
echo 'test (populated upgrade): storage_s3_locator_upgrade.sql'
psql_run -d nntune_app_ci -v locator_schema="$locator_schema" -v replay=false < "$locator_fixture"
echo 'test (after replay): storage_s3_locator_upgrade.sql'
psql_run -d nntune_app_ci -v locator_schema="$locator_schema" -v replay=true < "$locator_fixture"

docker_clean exec --user root "$id" bash -ec 'apt-get update -qq; cd /tmp
  apt-get download postgresql-18-roaringbitmap; dpkg-deb -x postgresql-18-roaringbitmap_*.deb /'
psql_run -d nntune_ci -c 'CREATE DATABASE "ts-nntunev2-parity-db" TEMPLATE nntune_mirror_ci'
cat "$fixtures/compact_mirror_parity.sql" "$root/containers/mb-import/prune-mirror.sql" \
  | psql_run -d ts-nntunev2-parity-db
psql_run -d nntune_ci -c 'CREATE DATABASE "ts-nntunev2-fulfil-db" TEMPLATE nntune_mirror_ci'
cat "$fixtures/compact_fulfilment_parity.sql" "$root/containers/mb-import/prune-mirror.sql" \
  | psql_run -d ts-nntunev2-fulfil-db
psql_run -d nntune_ci -c 'CREATE DATABASE "ts-nntunev2-worker-db" TEMPLATE nntune_mirror_ci'
cat "$root/workers/mb/tests/fixtures/compact_worker_parity.sql" "$root/containers/mb-import/prune-mirror.sql" \
  | psql_run -d ts-nntunev2-worker-db

port="$(docker_clean port "$id" 5432/tcp)"
[[ "$port" =~ ^127\.0\.0\.1:([0-9]+)$ ]]
port="${BASH_REMATCH[1]}"
playlist_test=(--locked --manifest-path "$root/workers/api/Cargo.toml" --features postgres-tests --lib)
playlist_marker="$(psql_run -d nntune_playlist_ci -Atc 'SELECT token FROM private_playlist_rehearsal.marker')"
for test_name in repeated_entries_read owned_library_playlist_reload owner_scope_and_fences_via_route postgres_store_rehearsal; do
  NNTUNE_TEST_PRIVATE_PLAYLIST_PORT="$port" \
  NNTUNE_TEST_PRIVATE_PLAYLIST_MARKER="$playlist_marker" \
    cargo test "${playlist_test[@]}" "handlers::tests::private_playlist_postgres::$test_name" \
      -- --exact --ignored | tee "$tmp/$test_name.log"
  grep -F 'test result: ok. 1 passed; 0 failed; 0 ignored;' "$tmp/$test_name.log"
done
test_name='worker_entry::catalogue_compact_postgres_tests::layouts_answer_alike_and_dropping_the_marker_rolls_back'
NNTUNE_TEST_APP_DATABASE_URL="postgresql://postgres:ci-throwaway@127.0.0.1:$port/nntune_app_ci" \
NNTUNE_TEST_COMPACT_MIRROR_DATABASE_URL="postgresql://postgres:ci-throwaway@127.0.0.1:$port/ts-nntunev2-parity-db" \
  cargo test "${playlist_test[@]}" "$test_name" -- --exact | tee "$tmp/compact.log"
grep -F 'test result: ok. 1 passed; 0 failed; 0 ignored;' "$tmp/compact.log"
test_name='request_fulfilment::mirror_compact_postgres_tests::requests_fulfil_alike_in_both_layouts_and_after_the_marker_is_dropped'
NNTUNE_TEST_COMPACT_FULFILMENT_DATABASE_URL="postgresql://postgres:ci-throwaway@127.0.0.1:$port/ts-nntunev2-fulfil-db" \
  cargo test "${playlist_test[@]}" "$test_name" -- --exact | tee "$tmp/fulfilment.log"
grep -F 'test result: ok. 1 passed; 0 failed; 0 ignored;' "$tmp/fulfilment.log"
test_name='compact_postgres_tests::layouts_answer_alike_and_dropping_the_marker_rolls_back'
NNTUNE_TEST_COMPACT_WORKER_DATABASE_URL="postgresql://postgres:ci-throwaway@127.0.0.1:$port/ts-nntunev2-worker-db" \
  cargo test --locked --manifest-path "$root/workers/mb/Cargo.toml" --lib "$test_name" -- --exact --ignored | tee "$tmp/worker.log"
grep -F 'test result: ok. 1 passed; 0 failed; 0 ignored;' "$tmp/worker.log"
NNTUNE_TEST_APP_DATABASE_URL="postgresql://postgres:ci-throwaway@127.0.0.1:$port/nntune_app_ci" \
NNTUNE_TEST_MIRROR_DATABASE_URL="postgresql://postgres:ci-throwaway@127.0.0.1:$port/nntune_mirror_ci" \
  cargo test --locked --manifest-path "$root/workers/api/Cargo.toml" --features postgres-tests --test meter_meta_store_postgres
