#!/usr/bin/env bash
# The claim binding on a populated ledger: restricted logins, reversal and reapply. One disposable
# PostgreSQL 18 primary on a private socket with no TCP listener.
set -euo pipefail
cd "$(dirname "$0")/.."
PATH="$(pg_config --bindir):$PATH"
umask 077
work=$(mktemp -d)
cleanup() {
    if [[ -f "$work/db/postmaster.pid" ]]; then pg_ctl -D "$work/db" -w -m fast stop >/dev/null; fi
    rm -r -- "$work"
}
trap cleanup EXIT
initdb -D "$work/db" -U postgres -A trust --no-locale -E UTF8 >/dev/null
pg_ctl -D "$work/db" -l "$work/log" -w start -o "-c listen_addresses='' -k $work -c log_min_messages=fatal" >/dev/null

PGHOST=$work python3 -B - <<'PY'
import subprocess
from pathlib import Path


def sql(statement, user='postgres'):
    return subprocess.run(['psql', '-XAtq', '-v', 'ON_ERROR_STOP=1', '-U', user, '-d', 'postgres'],
                          input=statement, text=True, capture_output=True, check=True).stdout.strip()


def refused(statement, user, reason):
    result = subprocess.run(['psql', '-XAtq', '-v', 'ON_ERROR_STOP=1', '-U', user, '-d', 'postgres'],
                            input=statement, text=True, capture_output=True)
    assert result.returncode and reason in result.stderr, (statement, result.stderr)


claims = 'public.nntune_placement_claims_v1'
binding = Path('tests/placement_claim_binding.sql').read_text()
revert = Path('tests/placement_claim_binding_revert.sql').read_text()
sql(Path('tests/placement_fixture.sql').read_text() + f"""
    CREATE ROLE coordinator LOGIN; CREATE ROLE replay_writer LOGIN;
    GRANT SELECT, INSERT, UPDATE ON {claims} TO coordinator;
    GRANT SELECT, UPDATE(retired_at) ON {claims} TO replay_writer;
    INSERT INTO {claims}(claim,publisher,app_xid,created_at,retired_at) VALUES
        ('00000000-0000-4000-8000-000000000001',repeat('a',32),'700',now()-interval '9 days',now()-interval '8 days'),
        ('00000000-0000-4000-8000-000000000002',repeat('a',32),'701',now()-interval '2 days',NULL),
        ('00000000-0000-4000-8000-000000000003',repeat('a',32),NULL,now()-interval '1 day',NULL);""")


def evidence():
    return sql(f"SELECT json_agg(c ORDER BY claim) FROM {claims} c")


def schema():
    return sql(f"""SELECT string_agg(attname||':'||coalesce(attacl::text,''),' ' ORDER BY attnum)
        ||' '||(SELECT relacl::text FROM pg_class WHERE oid='{claims}'::regclass)
        ||' '||(SELECT count(*) FROM pg_trigger WHERE tgrelid='{claims}'::regclass AND NOT tgisinternal)
        ||' '||(SELECT count(*) FROM pg_constraint WHERE conrelid='{claims}'::regclass)
        FROM pg_attribute WHERE attrelid='{claims}'::regclass AND attnum>0 AND NOT attisdropped""")


legacy = evidence()
sql(binding)
applied = schema()
rows = evidence()
assert rows.replace(',"app_started_us":null,"app_incarnation":null', '') == legacy, rows
sql(binding)
assert (schema(), evidence()) == (applied, rows)
print('PASS migration on a populated ledger keeps every row and reapplies unchanged')

start, boot = 1797000000000000, 'c' * 32
open_claim = "claim='00000000-0000-4000-8000-000000000003'"
refused(f"INSERT INTO {claims}(claim,publisher,created_at) VALUES (gen_random_uuid(),repeat('a',32),now())",
        'coordinator', 'permission denied')
sql(f"INSERT INTO {claims}(claim,publisher) VALUES ('00000000-0000-4000-8000-000000000004',repeat('a',32))",
    'coordinator')
for change, reason in [("created_at=now()", 'permission denied'), ("publisher=repeat('b',32)", 'permission denied'),
                       ("app_xid='702'", 'without its application start'),
                       (f"app_xid='702', app_started_us={start}", 'nntune_placement_binding_v1'),
                       (f"app_started_us={start}, app_incarnation='{boot}'", 'nntune_placement_binding_v1')]:
    refused(f"UPDATE {claims} SET {change} WHERE {open_claim}", 'coordinator', reason)
assert sql(f"UPDATE {claims} SET app_xid='702', app_started_us={start}, app_incarnation='{boot}' "
           f"WHERE {open_claim} AND app_xid IS NULL AND retired_at IS NULL RETURNING 1", 'coordinator') == '1'
for change in ("app_xid='703'", f"app_started_us={start + 1}", "app_incarnation=repeat('d',32)", "app_xid=NULL"):
    refused(f"UPDATE {claims} SET {change} WHERE {open_claim}", 'coordinator', 'binding is immutable')
    refused(f"UPDATE {claims} SET {change} WHERE {open_claim}", 'postgres', 'binding is immutable')
refused(f"UPDATE {claims} SET created_at=now() WHERE {open_claim}", 'postgres', 'claim is immutable')
refused(f"UPDATE {claims} SET app_xid='9' WHERE {open_claim}", 'replay_writer', 'permission denied')
assert sql(f"UPDATE {claims} SET retired_at=clock_timestamp() WHERE {open_claim} RETURNING 1", 'replay_writer') == '1'
refused(f"UPDATE {claims} SET retired_at=NULL WHERE {open_claim}", 'coordinator', 'claim is immutable')
# A claim cancelled before its bind cannot be bound later.
cancel = "claim='00000000-0000-4000-8000-000000000004'"
assert sql(f"UPDATE {claims} SET retired_at=clock_timestamp() WHERE {cancel} RETURNING 1", 'coordinator') == '1'
refused(f"UPDATE {claims} SET app_xid='704', app_started_us={start}, app_incarnation='{boot}' WHERE {cancel}",
        'coordinator', 'claim is immutable')
print('PASS restricted logins: mirror-set created_at, one binding with its start, immutable after bind or retirement')

bound = evidence()
sql(revert)
assert evidence() == bound
assert sql(f"""SELECT has_table_privilege('coordinator','{claims}','INSERT'), has_table_privilege('coordinator','{claims}','UPDATE'),
    (SELECT count(*) FROM pg_trigger WHERE tgrelid='{claims}'::regclass AND NOT tgisinternal)""") == 't|t|0'
# Reversed, an old binder sets only app_xid again.
sql(f"""INSERT INTO {claims}(claim,publisher) VALUES ('00000000-0000-4000-8000-000000000005',repeat('a',32));
    UPDATE {claims} SET app_xid='706' WHERE claim='00000000-0000-4000-8000-000000000005';""", 'coordinator')
reversed_rows = evidence()
sql(binding)
assert (schema(), evidence()) == (applied, reversed_rows)
assert reversed_rows.startswith(bound[:-1])
print('PASS reversal keeps the columns and their values; reapply restores the same rules and grants')
PY
