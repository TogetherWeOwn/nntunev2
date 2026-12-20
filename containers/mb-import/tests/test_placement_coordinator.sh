#!/usr/bin/env bash
# The API coordinator's rights on the mirror primary: what they allow, what they refuse, reversal and
# reapply. One disposable PostgreSQL 18 primary and its standby on private sockets with no TCP listener.
set -euo pipefail
cd "$(dirname "$0")/.."
PATH="$(pg_config --bindir):$PATH"
umask 077
work=$(mktemp -d)
mkdir "$work/a" "$work/b"
cleanup() {
    for db in standby primary; do
        if [[ -f "$work/$db/postmaster.pid" ]]; then pg_ctl -D "$work/$db" -w -m immediate stop >/dev/null; fi
    done
    rm -r -- "$work"
}
trap cleanup EXIT
incarnation=$(printf 'a%.0s' {1..32})
start() { pg_ctl -D "$work/$1" -l "$work/$1.log" -w start -o "-c listen_addresses='' -k $2 -c cluster_name=$3" >/dev/null; }
initdb -D "$work/primary" -U postgres -A trust --no-locale -E UTF8 >/dev/null
start primary "$work/a" "$incarnation"
PGHOST=$work/a pg_basebackup -U postgres -D "$work/standby" -R -X stream >/dev/null
start standby "$work/b" "$incarnation"

PRIMARY=$work/a STANDBY=$work/b INCARNATION=$incarnation python3 -B - <<'PY'
import os
import subprocess
import time
from pathlib import Path

PRIMARY, STANDBY, INCARNATION = (os.environ[k] for k in ('PRIMARY', 'STANDBY', 'INCARNATION'))
LOGIN = 'placement_api'
GRANTS, REVERT = 'placement_coordinator_grants.sql', 'placement_coordinator_revert.sql'
GATE, CLAIMS = 'public.nntune_placement_gate_v1', 'public.nntune_placement_claims_v1'


def psql(*args, statement=None, user='postgres', host=PRIMARY):
    return subprocess.run(['psql', '-XAtq', '-v', 'ON_ERROR_STOP=1', '-h', host, '-U', user, '-d', 'postgres', *args],
                          input=statement, text=True, capture_output=True)


def sql(statement, user='postgres', host=PRIMARY):
    result = psql(statement=statement, user=user, host=host)
    assert result.returncode == 0, (statement, result.stderr)
    return result.stdout.strip()


def pins(host=PRIMARY, **wrong):
    oid, started = sql("""SELECT (SELECT oid FROM pg_database WHERE datname = current_database()),
        (extract(epoch FROM pg_postmaster_start_time()) * 1000000)::bigint""", host=host).split('|')
    chosen = dict(login=LOGIN, database_oid=oid, incarnation=INCARNATION, started_us=started) | wrong
    return [arg for name, value in chosen.items() for arg in ('-v', f'{name}={value}')]


def rights():
    return sql("""SELECT string_agg(line, E'\\n' ORDER BY line) FROM (
        SELECT relname || ' ' || coalesce(relacl::text, '') AS line FROM pg_class
            WHERE relnamespace = 'public'::regnamespace AND relkind = 'r'
        UNION ALL SELECT attrelid::regclass || '.' || attname || ' ' || attacl::text FROM pg_attribute
            WHERE attacl IS NOT NULL AND attrelid >= 16384
        UNION ALL SELECT 'schema ' || nspacl::text FROM pg_namespace WHERE nspname = 'public'
        UNION ALL SELECT 'database ' || datacl::text FROM pg_database WHERE datname = current_database()) r""")


def refused(reason, *changes, args=None, file=GRANTS, undo=(), host=PRIMARY):
    for change in changes:
        sql(change)
    before = rights()
    result = psql(*(args or pins(host)), '-f', file, host=host)
    assert result.returncode and reason in result.stderr, (reason, changes, result.stderr)
    assert rights() == before, (reason, changes)
    for change in undo:
        sql(change)


def denied(statement):
    result = psql(statement=statement, user=LOGIN)
    assert result.returncode and 'permission denied' in result.stderr, (statement, result.stderr)


sql("""CREATE TABLE public.mb_release (mbid uuid PRIMARY KEY, artist_mbid uuid, release_group_mbid uuid, title text);
    CREATE TABLE public.mb_track (release_mbid uuid, recording_mbid uuid, medium_no smallint, track_no smallint, title text);
    CREATE TABLE public.mb_recording (mbid uuid PRIMARY KEY, release_mbid uuid, title text, duration_ms integer);
    CREATE TABLE public.mb_artist (mbid uuid PRIMARY KEY, name text);
    CREATE TABLE public.mb_recording_isrc (recording_mbid uuid, isrc text);
    CREATE TABLE public.mb_cc0_refresh_state (singleton boolean, sequence bigint);
    CREATE ROLE placement_api LOGIN NOINHERIT; CREATE ROLE others NOLOGIN;""")
refused('no durable gate, ledger and claim binding')
sql(Path('tests/placement_fixture.sql').read_text())
refused('no durable gate, ledger and claim binding')
sql(Path('tests/placement_claim_binding.sql').read_text() + f"UPDATE {GATE} SET offline = false")
refused('no durable gate, ledger and claim binding', f'ALTER TABLE {CLAIMS} SET UNLOGGED',
        undo=[f'ALTER TABLE {CLAIMS} SET LOGGED'])

for _ in range(100):
    if sql(f"SELECT to_regclass('{GATE}') IS NOT NULL", host=STANDBY) == 't':
        break
    time.sleep(.1)
refused('this is a standby', host=STANDBY)
for wrong in (dict(incarnation='b' * 32), dict(incarnation=''), dict(started_us='1'), dict(database_oid='1')):
    refused('not the pinned mirror primary', args=pins(**wrong))
print('PASS a standby, another start or database, and a primary without the durable gate get nothing')

plain = 'not a plain login'
refused(plain, args=pins(login='missing_login'))
for option, undo in (('SUPERUSER', 'NOSUPERUSER'), ('CREATEROLE', 'NOCREATEROLE'), ('CREATEDB', 'NOCREATEDB'),
                     ('REPLICATION', 'NOREPLICATION'), ('BYPASSRLS', 'NOBYPASSRLS'), ('NOLOGIN', 'LOGIN')):
    refused(plain, f'ALTER ROLE {LOGIN} {option}', undo=[f'ALTER ROLE {LOGIN} {undo}'])
refused(plain, f'GRANT others TO {LOGIN}', undo=[f'REVOKE others FROM {LOGIN}'])
refused(plain, f'CREATE SCHEMA own AUTHORIZATION {LOGIN}', undo=['DROP SCHEMA own'])
beyond = 'it can do more than publish'
for grant, undo in (
        (f'GRANT SELECT ON public.mb_cc0_refresh_state TO {LOGIN}', f'REVOKE ALL ON public.mb_cc0_refresh_state FROM {LOGIN}'),
        (f'GRANT SELECT (sequence) ON public.mb_cc0_refresh_state TO {LOGIN}',
         f'REVOKE ALL ON public.mb_cc0_refresh_state FROM {LOGIN}'),
        ('GRANT SELECT ON public.mb_cc0_refresh_state TO PUBLIC', 'REVOKE ALL ON public.mb_cc0_refresh_state FROM PUBLIC'),
        ('GRANT UPDATE (title) ON public.mb_track TO PUBLIC', 'REVOKE ALL ON public.mb_track FROM PUBLIC'),
        ('GRANT CREATE ON SCHEMA public TO PUBLIC', 'REVOKE CREATE ON SCHEMA public FROM PUBLIC'),
        (f'GRANT CREATE ON DATABASE postgres TO {LOGIN}', f'REVOKE CREATE ON DATABASE postgres FROM {LOGIN}'),
        ("CREATE FUNCTION public.as_owner() RETURNS int SECURITY DEFINER LANGUAGE sql AS 'SELECT 1'",
         'DROP FUNCTION public.as_owner()')):
    refused(beyond, grant, undo=[undo])
print('PASS an unsafe login, or one with any further right, is refused with nothing changed')


def apply(file=GRANTS, args=None):
    result = psql(*(args or pins()), '-f', file)
    assert result.returncode == 0, result.stderr
    return rights()


sql(f'GRANT ALL ON {GATE}, public.mb_track TO {LOGIN}')
applied = apply()
assert apply() == applied
claim, writer = '00000000-0000-4000-8000-000000000001', '00000000-0000-4000-8000-000000000002'
publish = [f"""WITH counted AS (UPDATE {GATE} SET in_flight = in_flight + 1 WHERE singleton AND installed AND NOT offline
        AND writer IS NULL AND operation IS NULL RETURNING 1)
    INSERT INTO {CLAIMS} (claim, publisher) SELECT '{claim}', repeat('c', 32) FROM counted RETURNING 1""",
           f"UPDATE {CLAIMS} SET app_xid = '700', app_started_us = 1, app_incarnation = repeat('c', 32) WHERE claim = '{claim}' RETURNING 1"]
settle = f"""WITH retired AS (UPDATE {CLAIMS} SET retired_at = clock_timestamp() WHERE claim = '{claim}' RETURNING 1)
    UPDATE {GATE} SET in_flight = in_flight - 1 WHERE EXISTS (SELECT FROM retired) RETURNING 1"""
hold = f"UPDATE {GATE} SET writer = '{writer}', operation = 'reference:1:1:{'c' * 32}' WHERE singleton RETURNING 1"
release = f"UPDATE {GATE} SET writer = NULL, operation = NULL WHERE singleton RETURNING 1"
for statement in publish:
    assert sql(statement, LOGIN) == '1'
unsettled = 'is not settled'
refused(unsettled, file=REVERT)
assert sql(settle, LOGIN) == '1'
assert sql(hold, LOGIN) == '1'
refused(unsettled, file=REVERT)
assert sql(release, LOGIN) == '1'
sql("""SELECT r.mbid, r.artist_mbid, r.release_group_mbid, t.recording_mbid, t.medium_no, t.track_no, rec.title, rec.duration_ms, a.name
    FROM public.mb_release r JOIN public.mb_track t ON t.release_mbid = r.mbid
    JOIN public.mb_recording rec ON rec.mbid = t.recording_mbid JOIN public.mb_artist a ON a.mbid = r.artist_mbid
    WHERE rec.release_mbid IS NOT NULL AND NOT EXISTS (SELECT FROM public.mb_recording_isrc i WHERE i.recording_mbid = rec.mbid)""", LOGIN)
for statement in (f'UPDATE {GATE} SET installed = true', f'UPDATE {GATE} SET offline = false', f'DELETE FROM {GATE}',
                  f'TRUNCATE {CLAIMS}', f'DELETE FROM {CLAIMS}', f"UPDATE {CLAIMS} SET publisher = 'x'",
                  f"INSERT INTO {CLAIMS} (claim, publisher, created_at) VALUES (gen_random_uuid(), 'x', now())",
                  'SELECT title FROM public.mb_track', 'UPDATE public.mb_track SET track_no = 1',
                  'SELECT isrc FROM public.mb_recording_isrc', 'SELECT sequence FROM public.mb_cc0_refresh_state',
                  'INSERT INTO public.mb_artist DEFAULT VALUES', 'CREATE TABLE public.own (id int)'):
    denied(statement)
print('PASS the login claims, binds, settles, holds and rereads a placement, and can do nothing else')

ledger = sql(f"SELECT json_agg(c) FROM {CLAIMS} c")
reverted = apply(REVERT, ['-v', f'login={LOGIN}'])
denied(f'SELECT FROM {GATE}')
assert LOGIN not in reverted and sql(f"SELECT json_agg(c) FROM {CLAIMS} c") == ledger
assert apply() == applied
print('PASS reversal leaves no right and every row; reapply restores the same rights')
PY
