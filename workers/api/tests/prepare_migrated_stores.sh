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
image="$(env -i PATH=/usr/bin:/bin bash "$root/.github/scripts/ci_image.sh" pull \
  public.ecr.aws/docker/library/postgres:18@sha256:74935e72241653ca55e0414067e6d8763aceb8a810eb51b452253ec3dcfc4336)"
docker_clean run -d --cidfile "$tmp/container-id" \
  -e POSTGRES_PASSWORD=ci-throwaway -e POSTGRES_DB=nntune_ci \
  -p 127.0.0.1::5432 "$image" >/dev/null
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
psql_run -d ts-nntunev2-parity-db < "$fixtures/compact_mirror_parity.sql"
for script in prune-mirror compact-delta; do
  psql_run -d ts-nntunev2-parity-db < "$root/containers/mb-import/$script.sql"
done
psql_run -d nntune_ci -c 'CREATE DATABASE "ts-nntunev2-fulfil-db" TEMPLATE nntune_mirror_ci'
psql_run -d ts-nntunev2-fulfil-db < "$fixtures/compact_fulfilment_parity.sql"
psql_run -d ts-nntunev2-fulfil-db < "$root/containers/mb-import/prune-mirror.sql"
psql_run -d ts-nntunev2-fulfil-db < "$root/containers/mb-import/compact-delta.sql"

psql_run -d nntune_ci -c 'CREATE DATABASE "ts-nntunev2-worker-db" TEMPLATE nntune_mirror_ci'
psql_run -d ts-nntunev2-worker-db < "$root/workers/mb/tests/fixtures/compact_worker_parity.sql"
psql_run -d ts-nntunev2-worker-db < "$root/containers/mb-import/prune-mirror.sql"
psql_run -d ts-nntunev2-worker-db < "$root/containers/mb-import/compact-delta.sql"

port="$(docker_clean port "$id" 5432/tcp)"
[[ "$port" =~ ^127\.0\.0\.1:([0-9]+)$ ]]
port="${BASH_REMATCH[1]}"
playlist_marker="$(psql_run -d nntune_playlist_ci -Atc 'SELECT token FROM private_playlist_rehearsal.marker')"
NNTUNE_TEST_PRIVATE_PLAYLIST_PORT="$port" \
NNTUNE_TEST_PRIVATE_PLAYLIST_MARKER="$playlist_marker" \
  python3 "$root/workers/api/tests/run_postgres_tests.py" handlers::tests::private_playlist_postgres::
NNTUNE_TEST_APP_DATABASE_URL="postgresql://postgres:ci-throwaway@127.0.0.1:$port/nntune_app_ci" \
NNTUNE_TEST_COMPACT_MIRROR_DATABASE_URL="postgresql://postgres:ci-throwaway@127.0.0.1:$port/ts-nntunev2-parity-db" \
  python3 "$root/workers/api/tests/run_postgres_tests.py" worker_entry::catalogue_compact_postgres_tests::
NNTUNE_TEST_COMPACT_FULFILMENT_DATABASE_URL="postgresql://postgres:ci-throwaway@127.0.0.1:$port/ts-nntunev2-fulfil-db" \
  python3 "$root/workers/api/tests/run_postgres_tests.py" request_fulfilment::mirror_compact_postgres_tests::
NNTUNE_TEST_COMPACT_WORKER_DATABASE_URL="postgresql://postgres:ci-throwaway@127.0.0.1:$port/ts-nntunev2-worker-db" \
  python3 "$root/workers/api/tests/run_postgres_tests.py" --crate mb compact_postgres_tests::
NNTUNE_TEST_APP_DATABASE_URL="postgresql://postgres:ci-throwaway@127.0.0.1:$port/nntune_app_ci" \
NNTUNE_TEST_MIRROR_DATABASE_URL="postgresql://postgres:ci-throwaway@127.0.0.1:$port/nntune_mirror_ci" \
  python3 "$root/workers/api/tests/run_postgres_tests.py" --test meter_meta_store_postgres
