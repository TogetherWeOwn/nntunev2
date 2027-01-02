#!/usr/bin/env bash
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
bin=${PGBIN:-/usr/lib/postgresql/18/bin}
port=${LAB_PORT:-54183}
cmd=$1 dir=$(realpath -m "$2")
export PGHOST=127.0.0.1 PGPORT=$port PGUSER=postgres PGDATABASE=nntune_ci PGOPTIONS='-c search_path=public,pg_catalog -c client_min_messages=warning'
mark='# Made by tests/experiment-3/lab.sh'
ours() {
  if [[ -L $dir/data ]] || ! grep -qsxF "$mark" "$dir/data/postgresql.conf"; then
    echo "$dir/data is not a database that lab.sh made" >&2
    exit 1
  fi
}
start() { "$bin/pg_ctl" -D "$dir/data" -l "$dir/data/lab.log" -w -t 60 start >/dev/null; }
case $cmd in
up)
  [[ ! -e $dir/data ]] || { echo "$dir/data exists" >&2; exit 1; }
  mkdir -p "$dir"
  "$bin/initdb" -D "$dir/data" -U postgres --auth=trust --encoding=UTF8 --locale=C.UTF-8 >/dev/null
  cat >>"$dir/data/postgresql.conf" <<CONF
$mark
listen_addresses = '127.0.0.1'
port = $port
unix_socket_directories = ''
fsync = off
wal_level = minimal
max_wal_senders = 0
max_wal_size = 256MB
autovacuum = off
synchronize_seqscans = off
CONF
  start
  # A half-made database must not serve a replay.
  trap '(($? == 0)) || { "$0" stop "$dir"; echo "lab.sh: setup failed, so the database in $dir is stopped" >&2; }' EXIT
  psql -qX -d postgres -c 'CREATE DATABASE nntune_ci'
  python3 -c '
import sys, tomllib
for m in tomllib.load(open(sys.argv[1] + "/migrations/manifest.toml", "rb"))["migration"]:
    if m["target"] == "mirror": print(sys.argv[1] + "/migrations/" + m["file"])' "$root" |
    while read -r file; do psql -qX -v ON_ERROR_STOP=1 -f "$file"; done
  if [[ ${3:-1} == 0 ]]; then psql -qAtX -c 'SELECT public.mb_refresh_search()' >/dev/null
  else python3 "$root/tests/experiment-3/catalog.py" "${3:-1}"; fi
  ;;
start) ours; start ;;
stop) ours; "$bin/pg_ctl" -D "$dir/data" -m fast -w stop >/dev/null ;;
drop)
  ours
  status=0
  "$bin/pg_ctl" -D "$dir/data" status >/dev/null || status=$?
  # 3 means that no server runs. After any other answer, only a stop that worked makes it safe to delete.
  ((status == 3)) || "$bin/pg_ctl" -D "$dir/data" -m immediate stop >/dev/null
  rm -rf "$dir/data"
  ;;
*) echo "usage: lab.sh up|start|stop|drop DIR [SCALE]" >&2; exit 2 ;;
esac
