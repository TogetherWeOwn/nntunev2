#!/usr/bin/env bash
# Two disposable primaries. Keep both trust listeners inside a fresh network namespace.
set -euo pipefail
if [[ ${1-} != isolated ]]; then
    exec env -i PATH="$PATH" unshare -Un --keep-caps --map-current-user \
        bash -ec "ip link set lo up; exec bash \"\$1\" isolated" test "$0"
fi
# Only loopback, and nothing listening (state 0A) yet.
[[ $(tail -n +3 /proc/net/dev | wc -l) == 1 && -z $(cat /proc/net/tcp /proc/net/tcp6 2>/dev/null | awk '$4 == "0A"') ]]
cd "$(dirname "$0")/.."
PATH="$(pg_config --bindir):$PATH"
umask 077
work=$(mktemp -d)
cleanup() {
    for data in "$work/app" "$work/mirror"; do
        if [[ -f "$data/postmaster.pid" ]]; then
            pg_ctl -D "$data" -w -m fast stop
        fi
    done
    rm -r -- "$work"
}
trap cleanup EXIT
start_primary() {
    initdb -D "$work/$1" -U postgres -A trust --no-locale -E UTF8 >/dev/null
    openssl req -new -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 1 \
        -subj '/CN=localhost' -addext 'subjectAltName=IP:127.0.0.1' \
        -keyout "$work/$1.key" -out "$work/$1.crt" >/dev/null 2>&1
    {
        echo 'hostssl all outcome_reader,replay_writer 127.0.0.1/32 scram-sha-256'
        echo 'host all outcome_reader,replay_writer 127.0.0.1/32 reject'
        cat "$work/$1/pg_hba.conf"
    } > "$work/hba"
    mv "$work/hba" "$work/$1/pg_hba.conf"
    local boot
    boot=$(tr -d - </proc/sys/kernel/random/uuid)
    echo "$boot" > "$work/$1.boot"
    {
        echo "ssl = on"
        echo "ssl_cert_file = '$work/$1.crt'"
        echo "ssl_key_file = '$work/$1.key'"
    } >> "$work/$1/postgresql.conf"
    pg_ctl -D "$work/$1" -l "$work/$1.log" -w start \
        -o "-h 127.0.0.1 -k $work -p $2 -c log_statement=$3 -c cluster_name=$boot"
}
start_primary app 18765 all
start_primary mirror 18766 none

python3 -B - "$work/app.log" <<'PY'
import json
import os
import secrets
import subprocess
import sys
import threading
import time
import uuid
from pathlib import Path
from unittest.mock import patch

import placement
import refresh

app = ['psql', '-XAtq', '-v', 'ON_ERROR_STOP=1', '-U', 'postgres', '-h', '127.0.0.1', '-p', '18765']
mirror = [*app[:-1], '18766']
admin = os.environ.copy()


def sql(statement, db=mirror):
    return subprocess.run(db, env=admin, input=statement, text=True, check=True, stdout=subprocess.PIPE,
                          timeout=5).stdout.strip()


sql("CREATE TABLE public.storage_environments(id uuid PRIMARY KEY); "
    "INSERT INTO public.storage_environments VALUES ('11111111-1111-4111-8111-111111111111');", app)
pin = sql("""SELECT replace(id::text,'-',''), (pg_control_system()).system_identifier,
          (pg_control_checkpoint()).timeline_id, pg_postmaster_start_time(), current_database(),
          oid, inet_server_port() FROM public.storage_environments, pg_database
          WHERE datname=current_database()""", app)
sql(Path('tests/placement_fixture.sql').read_text())
sql(Path('tests/placement_claim_binding.sql').read_text())
sql('CREATE EXTENSION dblink WITH SCHEMA public;')
sql(Path('placement_primary.sql').read_text())
register = "INSERT INTO public.nntune_placement_primary_v1 VALUES ('" + pin.replace("|", "','") + "');"
sql(register)

# Commit unrelated transactions covering the same numbers on the mirror.
target = int(sql('SELECT pg_snapshot_xmax(pg_current_snapshot())', app)) + 10
sql(f"DO $$ BEGIN WHILE pg_current_xact_id()::text::bigint < {target} LOOP COMMIT; END LOOP; END $$;")
gate, claims = placement.GATE, placement.CLAIMS
state = f"""SELECT in_flight, writer IS NOT NULL,
            (SELECT count(*) FROM {claims} WHERE retired_at IS NULL) FROM {gate}"""
with patch.object(placement, 'WAIT_MS', 500):
    close, _, _ = placement._claim('dump:' + 'a'*64, offline=True, start_at='true', end_at='true')


def usage():
    # Keep the observer outside the app database being counted.
    sessions = sql("SELECT sessions FROM pg_stat_database WHERE datname='postgres'",
                   app + ['-d', 'template1'])
    calls = Path(sys.argv[1]).read_text().count("pg_xact_status(")
    return int(sessions), calls


def timeout(count):
    before, queries = usage()
    blocked = subprocess.run(mirror + ['-v', 'ON_ERROR_STOP=0', '-v', 'VERBOSITY=sqlstate'],
                             input=close+"SELECT dblink_get_connections() IS NULL;",
                             capture_output=True, text=True, timeout=5)
    assert '57014' in blocked.stderr and blocked.stdout.strip() == 't', blocked
    assert sql(state) == f'{count}|t|{count}'
    after, total = usage()
    assert after - before == 1, (before, after)
    assert 0 < total - queries <= 8, (queries, total)


committed = sql("SELECT pg_current_xact_id()", app)
with subprocess.Popen(app, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as publisher:
    publisher.stdin.write("BEGIN; SELECT pg_current_xact_id();\n")
    publisher.stdin.flush()
    xid = int(publisher.stdout.readline())
    assert sql(f"SELECT pg_xact_status('{xid}')") == 'committed'
    sql(f"""BEGIN; UPDATE {gate} SET in_flight=1;
        INSERT INTO {claims}(claim,publisher,app_xid,created_at)
        SELECT 'ffffffff-ffff-ffff-ffff-ffffffffffff',publisher,'{xid}',now()-interval '1 day'
        FROM public.nntune_placement_primary_v1; COMMIT;""")
    timeout(1)
    # Force the still-active transaction into the second batch.
    sql(f"""BEGIN; UPDATE {gate} SET in_flight=129;
        INSERT INTO {claims}(claim,publisher,app_xid)
        SELECT gen_random_uuid(), publisher, '{committed}'
        FROM public.nntune_placement_primary_v1, generate_series(1,128); COMMIT;""")
    timeout(129)
    publisher.communicate('ROLLBACK;\n', timeout=5)

assert sql(f"SELECT pg_xact_status('{xid}')", app) == 'aborted'
for field in ("system_id=0", "app_oid=0", "timeline=0", "started_at='epoch'"):
    sql(f"UPDATE public.nntune_placement_primary_v1 SET {field}")
    wrong = subprocess.run(mirror, input=close, capture_output=True, text=True, timeout=5)
    assert wrong.returncode and 'outcome unverified' in wrong.stderr, wrong.stderr
    assert sql(state) == '129|t|129'
    sql("DELETE FROM public.nntune_placement_primary_v1; " + register)
retry, _, finish = placement._claim('dump:' + 'a'*64, offline=True, start_at='true', end_at='true')
before, queries = usage()
assert sql(retry + finish + 'SELECT dblink_get_connections() IS NULL;') == 't'
assert sql(state) == '0|f|0'
assert usage() == (before + 1, queries + 2)
print('PASS colliding xid8, bounded multi-batch timeout, wrong primary and recovery after abort')

# The same gate with no remote SQL extension or control-file privileges.
work = Path(sys.argv[1]).parent
sql(f"""DROP FUNCTION {placement.STATUS}(uuid,text[],xid8[]), {placement.DISCONNECT}(uuid);
    DROP EXTENSION dblink;
    CREATE ROLE replay_writer LOGIN CONNECTION LIMIT 2;
    GRANT SELECT, UPDATE(writer,operation,in_flight) ON {gate} TO replay_writer;
    GRANT SELECT, UPDATE(retired_at) ON {claims} TO replay_writer;""")
sql("""CREATE ROLE outcome_reader LOGIN CONNECTION LIMIT 1;
    GRANT SELECT(id) ON public.storage_environments TO outcome_reader;"""
    + Path('tests/publication_receipts.sql').read_text()
    + f"GRANT SELECT ON {placement.RECEIPTS} TO outcome_reader;", app)


def primary(db, name, user):
    sql("REVOKE EXECUTE ON FUNCTION pg_control_system(), pg_control_checkpoint() FROM PUBLIC;", db)
    identity = sql(f"""SELECT d.oid, r.oid, (extract(epoch FROM pg_postmaster_start_time())*1000000)::bigint
        FROM pg_database d, pg_roles r WHERE d.datname=current_database() AND r.rolname='{user}'""", db)
    database_oid, login_oid, started = map(int, identity.split('|'))
    return dict(host=str(work), port=int(db[-1]), database='postgres', database_oid=database_oid,
                login=user, login_oid=login_oid, started_us=started,
                incarnation=(work / (name + '.boot')).read_text().strip())


publisher_id = pin.split('|')[0]
route = work / 'authority.json'
lifetime = "SELECT (extract(epoch FROM stats_reset)*1000000)::bigint FROM pg_stat_checkpointer"
pins = dict(application={**primary(app, 'app', 'outcome_reader'), 'lifetime': int(sql(lifetime, app))},
            mirror=primary(mirror, 'mirror', 'replay_writer'), publishers=[publisher_id])
start = pins['application']['started_us']
boot = pins['application']['incarnation']
os.environ.update(PGHOST=str(work), PGPORT='18766', PGUSER='replay_writer', PGDATABASE='postgres',
                  MB_PLACEMENT_AUTHORITY=str(route))


def attempt():
    return placement._claim('dump:' + 'b'*64, offline=True, start_at='true', end_at='true')


def held(count=129):
    try:
        refresh.psql(statement=attempt()[0])
    except placement.PlacementError:
        assert sql(state) == f'{count}|t|{count}'
    else:
        raise AssertionError('unverified application outcome retired a claim')


with subprocess.Popen(app, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as publisher:
    publisher.stdin.write("BEGIN; SELECT pg_current_xact_id();\n")
    publisher.stdin.flush()
    xid = int(publisher.stdout.readline())
    published = ",".join(f"('{uuid.uuid4()}','{publisher_id}')" for _ in range(128))
    receipted = sql(f"""BEGIN; INSERT INTO {placement.RECEIPTS}(claim,publisher) VALUES {published};
        SELECT pg_current_xact_id(); COMMIT;""", app)
    # A full first batch of claims bound with their start.
    sql(f"""BEGIN; UPDATE {gate} SET in_flight=129;
        INSERT INTO {claims}(claim,publisher,app_xid,app_started_us,app_incarnation)
        SELECT c::uuid, p, '{receipted}', {start}, '{boot}' FROM (VALUES {published}) v(c,p);
        INSERT INTO {claims}(claim,publisher,app_xid,app_started_us,app_incarnation)
        VALUES ('ffffffff-ffff-ffff-ffff-fffffffffffe','{publisher_id}','{xid}',{start},'{boot}'); COMMIT;""")
    route.write_text(json.dumps(pins))
    before, queries = usage()
    with patch.object(placement, 'WAIT_MS', 500):
        held()
    after, total = usage()
    assert after == before + 1 and 0 < total - queries <= 8
    publisher.communicate("ROLLBACK;\n", timeout=5)

# An abort under the pinned start counts only with a pinned lifetime from before the start that the server still reports.
for changed in (dict(incarnation="0"*32), dict(started_us=1), dict(database_oid=1), dict(lifetime=None),
                dict(lifetime=pins['application']['lifetime'] + 1), dict(lifetime=start)):
    route.write_text(json.dumps({**pins, 'application': {**pins['application'], **changed}}))
    held()
route.write_text(json.dumps(pins))
# A committed transaction number without this claim's receipt proves nothing.
sql(f"""BEGIN; UPDATE {gate} SET in_flight=130;
    INSERT INTO {claims}(claim,publisher,app_xid) VALUES (gen_random_uuid(),'{publisher_id}','{committed}');
    COMMIT;""")
started = time.monotonic()
held(130)
assert time.monotonic() - started < 2
sql(f"BEGIN; DELETE FROM {claims} WHERE app_xid='{committed}' AND retired_at IS NULL; UPDATE {gate} SET in_flight=129; COMMIT;")
# An abort proves nothing for a claim bound before the binding existed or under another start.
legacy = f"INSERT INTO {claims}(claim,publisher,app_xid) VALUES (gen_random_uuid(),'{publisher_id}','{xid}')"
earlier = (f"INSERT INTO {claims}(claim,publisher,app_xid,app_started_us,app_incarnation) "
           f"VALUES (gen_random_uuid(),'{publisher_id}','{xid}',{start - 1},'{'e' * 32}')")
for other in (legacy, earlier):
    sql(f"BEGIN; UPDATE {gate} SET in_flight=130; {other}; COMMIT;")
    held(130)
    if other == legacy:
        sql(f"BEGIN; DELETE FROM {claims} WHERE app_xid='{xid}' AND app_started_us IS NULL AND retired_at IS NULL; UPDATE {gate} SET in_flight=129; COMMIT;")
# A binding is immutable, and the writer rechecks it as it retires.
for change, rows in [("app_started_us=app_started_us+1", f"app_xid='{xid}'"),
                     ("app_incarnation=repeat('d',32)", f"app_xid='{xid}'"), ("app_xid=NULL", f"app_xid='{xid}'"),
                     ("created_at=created_at-interval '1 day'", "retired_at IS NULL"),
                     ("retired_at=NULL", "retired_at IS NOT NULL")]:
    rejected = subprocess.run(mirror, input=f"UPDATE {claims} SET {change} WHERE {rows};",
                              capture_output=True, text=True, timeout=5)
    assert rejected.returncode and 'immutable' in rejected.stderr, (change, rejected.stderr)
# Continuity is attested per start with the end of that start's transactions, and each start
# needs its own incarnation. An end at or below the claim's transaction pairs a later start's
# work with an earlier start's shutdown.
for continues in ([[boot, start - 1, xid + 1]], [['e' * 32, start - 1, xid + 1], ['e' * 32, start - 3, xid + 1]],
                  [['e' * 32, start - 1]], [['e' * 32, start - 1, xid]]):
    route.write_text(json.dumps({**pins, 'application': {**pins['application'], 'continues': continues}}))
    held(130)
route.write_text(json.dumps({**pins, 'application': {**pins['application'], 'continues': [['e' * 32, start - 1, xid + 1]]}}))
original_ready = placement.DirectDrain.ready


def rebound(self, *args):
    ready = original_ready(self, *args)
    sql(f"""SET session_replication_role=replica; UPDATE {claims} SET app_started_us={start - 2}
        WHERE claim='ffffffff-ffff-ffff-ffff-fffffffffffe';""")
    return ready


with patch.object(placement.DirectDrain, 'ready', rebound):
    held(130)
assert sql(f"SELECT app_started_us FROM {claims} WHERE claim='ffffffff-ffff-ffff-ffff-fffffffffffe'") == str(start - 2)
sql(f"""SET session_replication_role=replica; UPDATE {claims} SET app_started_us={start}
    WHERE claim='ffffffff-ffff-ffff-ffff-fffffffffffe';""")
before, queries = usage()
retry, _, finish = attempt()
refresh.psql(statement=retry)
assert sql(state) == '0|t|0'
route.write_text(json.dumps(pins))
refresh.psql(statement=finish)
assert sql(state) == '0|f|0'
assert usage() == (before + 1, queries + 2)
print('PASS restricted direct recovery, last batch active, stale route, other starts, immutable binding, '
      'retirement recheck, attested continuity, fresh retry and cleanup')

# A verified connection to one primary supplies no trust or login for the other.
for db, name, target in [(app, 'app', 'application'), (mirror, 'mirror', 'mirror')]:
    role = pins[target]['login']
    pins[target]['host'] = '127.0.0.1'
    password = secrets.token_hex(24)
    sql("SET log_statement=none; SET password_encryption='scram-sha-256';"
        f"ALTER ROLE {role} PASSWORD '{password}';", db)
    (work / (name + '.pass')).write_text(f"127.0.0.1:{db[-1]}:postgres:{role}:{password}\n")
route.write_text(json.dumps(pins))
os.environ.update(PGHOST='127.0.0.1', PGSSLMODE='verify-full', PGCHANNELBINDING='require',
                  PGREQUIREAUTH='scram-sha-256', PGSSLROOTCERT=str(work / 'mirror.crt'),
                  PGPASSFILE=str(work / 'mirror.pass'))
sql(f"""BEGIN; UPDATE {gate} SET in_flight=1;
    INSERT INTO {claims}(claim,publisher,app_xid,app_started_us,app_incarnation)
    VALUES(gen_random_uuid(),'{publisher_id}','{xid}',{start},'{boot}'); COMMIT;""")
for root, login in [('mirror.crt', 'app.pass'), ('app.crt', 'mirror.pass'), ('', 'app.pass')]:
    with patch.dict(os.environ, MB_PLACEMENT_APP_SSLROOTCERT=str(work / root) if root else '',
                    MB_PLACEMENT_APP_PASSFILE=str(work / login)):
        held(1)
os.environ.update(MB_PLACEMENT_APP_SSLROOTCERT=str(work / 'app.crt'),
                  MB_PLACEMENT_APP_PASSFILE=str(work / 'app.pass'))
retry, _, finish = attempt()
refresh.psql(statement=retry)
assert sql(state) == '0|t|0'
refresh.psql(statement=finish)
assert sql(state) == '0|f|0'
print('PASS separate TLS and SCRAM logins, wrong trust or login holds admission until retry')

# A transaction's status is live, but its receipt is read in the statement's snapshot. Hold the
# outcome statement after its snapshot, in its identity check, while the publication commits.
sql("""CREATE TABLE public.race_gate(armed boolean NOT NULL); INSERT INTO public.race_gate VALUES (true);
    CREATE FUNCTION public.race_wait() RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER
    SET search_path=pg_catalog,public AS $$
    BEGIN WHILE (SELECT armed FROM public.race_gate) LOOP PERFORM pg_sleep(0.01); END LOOP; RETURN true; END $$;
    ALTER TABLE public.storage_environments ENABLE ROW LEVEL SECURITY;
    CREATE POLICY race ON public.storage_environments
    USING (current_user <> 'outcome_reader' OR public.race_wait());""", app)
with subprocess.Popen(app, env=admin, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as publisher:
    racing = str(uuid.uuid4())
    publisher.stdin.write(f"BEGIN; INSERT INTO {placement.RECEIPTS}(claim,publisher) VALUES ('{racing}','{publisher_id}');"
                          " SELECT pg_current_xact_id();\n")
    publisher.stdin.flush()
    racing_xid = int(publisher.stdout.readline())
    sql(f"""BEGIN; UPDATE {gate} SET in_flight=1;
        INSERT INTO {claims}(claim,publisher,app_xid,app_started_us,app_incarnation)
        VALUES('{racing}','{publisher_id}','{racing_xid}',{start},'{boot}'); COMMIT;""")
    retry, _, finish = attempt()
    failures = []

    def run_drain():
        try:
            refresh.psql(statement=retry)
        except placement.PlacementError as error:
            failures.append(str(error))


    drain = threading.Thread(target=run_drain)
    drain.start()
    for _ in range(400):
        if sql("SELECT count(*) FROM pg_stat_activity WHERE application_name='placement-outcome' "
               "AND wait_event='PgSleep'", app) == '1':
            break
        time.sleep(0.005)
    else:
        raise AssertionError('outcome statement never reached the gate')
    publisher.communicate('COMMIT;\n', timeout=5)
    sql("UPDATE public.race_gate SET armed=false", app)
    drain.join(timeout=20)
assert not failures and sql(state) == '0|t|0', (failures, sql(state))
refresh.psql(statement=finish)
assert sql(state) == '0|f|0'
sql("DROP POLICY race ON public.storage_environments; ALTER TABLE public.storage_environments DISABLE ROW LEVEL SECURITY;",
    app)
print('PASS a publication committed after the outcome snapshot is read again and retired once')

# A backend crash reinitializes the server inside the same start and can lose an acknowledged
# asynchronous commit, whose number is then reused. An abort bound before it proves nothing.
aborted = sql("BEGIN; SELECT pg_current_xact_id(); ROLLBACK;", app)
sql(f"""BEGIN; UPDATE {gate} SET in_flight=1;
    INSERT INTO {claims}(claim,publisher,app_xid,app_started_us,app_incarnation)
    VALUES(gen_random_uuid(),'{publisher_id}','{aborted}',{start},'{boot}'); COMMIT;""")
with subprocess.Popen(app, env=admin, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                      text=True) as victim:
    victim.stdin.write("SELECT pg_backend_pid();\n")
    victim.stdin.flush()
    os.kill(int(victim.stdout.readline()), 9)
    victim.communicate(timeout=5)
for _ in range(100):
    if subprocess.run(app + ['-c', 'SELECT 1'], env=admin, capture_output=True, timeout=5).returncode == 0:
        break
    time.sleep(0.1)
started_us = "SELECT (extract(epoch FROM pg_postmaster_start_time())*1000000)::bigint"
assert int(sql(started_us, app)) == start and int(sql(lifetime, app)) != pins['application']['lifetime']
held(1)
print('PASS an abort bound before a crash inside the pinned start stays held')
PY
