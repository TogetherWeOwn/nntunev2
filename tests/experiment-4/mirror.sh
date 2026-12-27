#!/usr/bin/env bash
# Private PostgreSQL 18 for one run: Unix socket only, no TCP port.
#   mirror.sh start <dir> | mirror.sh reset <dir> <database> | mirror.sh facts <dir> <database> | mirror.sh stop <dir>
set -euo pipefail
bin="${PG_BIN:-/usr/lib/postgresql/18/bin}"
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
dir="$2"; database="${3:-}"
export PGHOST="$dir" PGUSER=postgres PGOPTIONS='-c search_path=public,pg_catalog'
case "$1" in
  start)
    "$bin/initdb" -D "$dir/data" -U postgres -A trust --no-sync >/dev/null
    # Durability is off for both sides: the database is thrown away and is not what we measure.
    "$bin/pg_ctl" -D "$dir/data" -w -l "$dir/server.log" -o "-k $dir -c listen_addresses='' -c fsync=off -c synchronous_commit=off -c full_page_writes=off" start >/dev/null
    ;;
  reset)
    psql -Xq -d postgres -c "DROP DATABASE IF EXISTS $database" -c "CREATE DATABASE $database TEMPLATE template0"
    python3 -I - "$repo" > "$dir/$database.chain" <<'PY'
import sys, tomllib
with open(sys.argv[1] + "/migrations/manifest.toml", "rb") as fh:
    for migration in tomllib.load(fh)["migration"]:
        if migration["target"] == "mirror":
            print(f"--file={sys.argv[1]}/migrations/{migration['file']}")
PY
    mapfile -t chain < "$dir/$database.chain"
    # Trees with a publication interlock refuse a database that lacks it. Use the test suite's model of it.
    fixture="$repo/containers/mb-import/tests/placement_fixture.sql"
    [[ ! -f "$fixture" ]] || chain+=("--file=$fixture"
      "--command=CREATE FUNCTION nntune_placement_ready_v2(uuid,text[],xid8[]) RETURNS boolean LANGUAGE sql RETURN false"
      "--command=CREATE FUNCTION nntune_placement_disconnect_v2(uuid) RETURNS void LANGUAGE sql RETURN NULL::void")
    psql -Xq -d "$database" -v ON_ERROR_STOP=1 "${chain[@]}" >/dev/null 2>"$dir/$database.migrate.log" || { tail -5 "$dir/$database.migrate.log" >&2; exit 1; }
    ;;
  facts) psql -XqAt -F ' ' -v ON_ERROR_STOP=1 -d "$database" -f "$here/facts.sql" ;;
  stop) "$bin/pg_ctl" -D "$dir/data" -m immediate stop >/dev/null; echo "stopped; $dir is yours to delete" ;;
esac
