from collections.abc import Callable, Mapping
from contextlib import contextmanager
import datetime as dt
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time
from urllib.parse import quote, urlsplit

from apply_migration import ApplyError, connection_env, psql
from database_sessions import census
from staging_api_schema_gate import (
    GUARD_SQL, ROWS_SQL, CategorizedFailure, GateError, compare, load_expected, parse_rows)
from staging_apply import SECRET_ENV, StagingApplyError, apply_files, load_entries, normalize_url

Query = Callable[[dict[str, str], str], str]

DATABASE = "nntunev2_production"
# About five minutes between them. Both waits end before a migration starts.
RUNTIME_WAIT_SECONDS = 240
MIGRATOR_WAIT_SECONDS = 60


@contextmanager
def stage(name):
    try:
        yield
    except Exception as error:
        error.stage = name
        raise


def log(message):
    print(f"{dt.datetime.now(dt.timezone.utc):%Y-%m-%dT%H:%M:%SZ} {message}", flush=True)


def wait_for_slot(query, seconds, what) -> Query:
    """Retry a query only while the cluster refuses its connection for want of a free session.

    That refusal means no statement ran. Every query passed here shares one time budget.
    """
    deadline = time.monotonic() + seconds

    def run(connection, sql):
        attempt, delay = 1, 5
        while True:
            try:
                result = query(connection, sql)
            except ApplyError as error:
                if error.reason != "connect-too-many-connections":
                    raise
                left = deadline - time.monotonic()
                if left <= 0:
                    log(f"{what}: attempt {attempt} refused [{error.reason}], giving up after {seconds} s")
                    raise
                pause = min(delay, left)
                log(f"{what}: attempt {attempt} refused [{error.reason}], retrying in {pause:.0f} s")
                time.sleep(pause)
                attempt, delay = attempt + 1, min(delay * 2, 60)
            else:
                if attempt > 1:
                    log(f"{what}: attempt {attempt} connected")
                return result

    return run


def census_first(query):
    """Log who holds the cluster on the first connection that gets in, before running the query."""
    logged = False

    def run(connection, sql):
        nonlocal logged
        if not logged:
            try:
                log(f"Database sessions: {census(lambda statement: query(connection, statement))}")
                logged = True
            except (ApplyError, KeyError, ValueError) as error:
                log(f"Database sessions unavailable [{getattr(error, 'reason', None) or type(error).__name__}]")
        return query(connection, sql)

    return run


def verify_runtime(env: Mapping[str, str], *, query: Query = psql, check_return_path=False):
    host = env["PRODUCTION_DB_HOST"]
    user = env["PRODUCTION_DB_RUNTIME_LOGIN"]
    password = env["PRODUCTION_DB_RUNTIME_PASSWORD"]
    if not re.fullmatch(r"[a-z0-9.-]+\.psdb\.cloud", host) or not re.fullmatch(r"[a-z0-9_]+\.[a-z0-9]{10,12}", user) or not password:
        raise ValueError("Invalid production runtime identity")
    connection = connection_env(
        f"postgresql://{quote(user, safe='')}:{quote(password, safe='')}@{host}:5432/{DATABASE}?sslmode=verify-full")
    sql = """
        SELECT 'runtime' WHERE current_database() = 'nntunev2_production'
        AND NOT has_database_privilege(current_user, 'nntunev2_staging', 'CONNECT')
        AND NOT has_database_privilege(current_user, current_database(), 'CREATE')
        AND NOT has_schema_privilege(current_user, 'public', 'CREATE')
        AND NOT pg_has_role(current_user, (SELECT relowner FROM pg_class WHERE oid = 'public.users'::regclass), 'USAGE')
        AND NOT EXISTS (
            SELECT 1 FROM unnest(ARRAY['SELECT', 'INSERT', 'UPDATE', 'DELETE']) p
            WHERE NOT has_table_privilege(current_user, 'public.users', p)
        );"""
    if check_return_path:
        # Keep the identity check and both column privileges in the same runtime session.
        sql = "BEGIN READ ONLY;\n" + sql + """
            SELECT atttypid = 'pg_catalog.text'::regtype, NOT attnotnull,
                   pg_catalog.has_column_privilege(current_user, attrelid, attnum, 'SELECT'),
                   pg_catalog.has_column_privilege(current_user, attrelid, attnum, 'INSERT')
            FROM pg_catalog.pg_attribute
            WHERE attrelid = 'public.magic_link_tokens'::regclass
              AND attname = 'return_path' AND attnum > 0 AND NOT attisdropped
              AND attgenerated = '';  -- The Worker inserts an explicit value.
            COMMIT;"""
    observed = query(connection, sql).strip().splitlines()
    if check_return_path and observed != ["runtime", "t|t|t|t"]:
        raise ValueError("Could not verify runtime SELECT and INSERT on nullable text public.magic_link_tokens.return_path")
    if not check_return_path and observed != ["runtime"]:
        raise ValueError("Runtime privileges or logical target did not match")


def admitted_target(root, env, receipt, branch, query):
    url = normalize_url(env["PRODUCTION_MIGRATOR_URL"], DATABASE)
    origin = urlsplit(url)
    connection = connection_env(url)
    if (
        origin.hostname != receipt["direct_host"]
        or not origin.hostname.endswith(".psdb.cloud")
        or (origin.port or 5432) != 5432
        or not connection["PGUSER"].endswith("." + branch)
        or connection["PGUSER"] != receipt["migrator_login"]
        or not connection.get("PGPASSWORD")
        or not re.fullmatch(r"[1-9][0-9]{0,9}", str(receipt["database_oid"]))
    ):
        raise ValueError("Migrator does not match the approved production database identity")
    observed = query(connection, """SELECT d.oid::text || ':' || current_database()
        FROM pg_catalog.pg_database d WHERE d.datname = current_database()
        AND pg_catalog.has_database_privilege(current_user, d.oid, 'CREATE')
        AND NOT pg_catalog.has_database_privilege(current_user, 'nntunev2_staging', 'CONNECT')
        AND (to_regclass('public.schema_migrations') IS NOT NULL OR NOT EXISTS (
            SELECT 1 FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
            WHERE c.relkind IN ('r', 'p', 'f') AND n.nspname <> 'information_schema' AND n.nspname NOT LIKE 'pg_%'
        ));""")
    if observed.strip() != f"{receipt['database_oid']}:{DATABASE}":
        raise ValueError("Connected PostgreSQL target, ownership or staging isolation did not match")
    return url, connection


def apply_app(root, env, url, apply):
    last = [e["file"] for e in load_entries(root) if e["target"] == "app"][-1]
    return apply(root, root, last, f"production-actions-{env['GITHUB_RUN_ID']}", "all-pending",
                 DATABASE, {**env, SECRET_ENV: url})


LAUNCH_HEAD = "0067_playback_lease_slots.sql"
LEDGER_GUARD = GUARD_SQL.replace("'nntunev2_staging'", f"'{DATABASE}'", 1)
LEDGER_ROWS = "SET row_security = off;\n" + ROWS_SQL  # a policy-filtered read errors instead of hiding rows
LAUNCH_ANCHORS = """SELECT count(*) = 2 AND bool_and(c.relkind = 'r' AND c.relowner = l.relowner)
    FROM pg_catalog.pg_class c, pg_catalog.pg_class l
    WHERE l.oid = to_regclass('public.schema_migrations')
      AND c.oid IN (to_regclass('public.users'), to_regclass('public.invite_codes'));"""


def ledger_prefix(root, connection, query, *, complete):
    if query(connection, LEDGER_GUARD).strip() != "t" or query(connection, LAUNCH_ANCHORS).strip() != "t":
        raise ValueError("Production ledger or launch schema is missing or writable by another role")
    expected = load_expected(root / "migrations/manifest.toml")
    rows = parse_rows(query(connection, LEDGER_ROWS))
    least = len(expected) if complete else [e[0] for e in expected].index(LAUNCH_HEAD) + 1
    if not least <= len(rows) <= len(expected) or not compare(expected[:len(rows)], rows):
        raise ValueError("Production ledger is not a checksum-valid manifest prefix from the launch")
    return expected[:len(rows)], expected[len(rows):]


def checked_ledger(root, env, query):
    """Return the URL, the connection and what the ledger has and lacks, after checking that this is production."""
    url = normalize_url(env["PRODUCTION_MIGRATOR_URL"], DATABASE)
    receipt = {
        "direct_host": env["PRODUCTION_DB_HOST"],
        "database_oid": env["PRODUCTION_DATABASE_OID"],
        "migrator_login": connection_env(url)["PGUSER"],
    }
    branch = env["PRODUCTION_DB_RUNTIME_LOGIN"].rpartition(".")[2]
    waiting = wait_for_slot(query, MIGRATOR_WAIT_SECONDS, "migrator connection")
    with stage("migrator target check"):
        _, connection = admitted_target(root, env, receipt, branch, waiting)
    with stage("ledger check"):
        return url, connection, *ledger_prefix(root, connection, waiting, complete=False)


def write_ledger(env, path, *, query=psql):
    """Write what production applied and lacks, for checks/live-base of mausbot-tools. Reads only."""
    _, _, applied, pending = checked_ledger(Path(__file__).resolve().parents[2], env, query)
    ledger = {"applied": [[file, sha] for file, sha, _ in applied], "pending": [file for file, _, _ in pending]}
    Path(path).write_text(json.dumps(ledger), encoding="utf-8")
    print(f"Production has {len(applied)} app migrations and lacks {len(pending)}.")


def migrate_pending(env: Mapping[str, str], *, query: Query = psql, apply: Callable[..., object] = apply_files):
    root = Path(__file__).resolve().parents[2]
    url, connection, _, pending = checked_ledger(root, env, query)
    if pending:
        with stage("migration apply"):
            apply_app(root, env, url, apply)
        with stage("ledger readback"):
            ledger_prefix(root, connection, query, complete=True)
    else:
        print("No pending app migrations; the ledger already matches the manifest.")
    with stage("runtime return_path check"):
        verify_runtime(env, query=query, check_return_path=True)


if __name__ == "__main__":
    try:
        if sys.argv[1:] == ["verify-runtime"]:
            with stage("runtime login check"):
                verify_runtime(os.environ, query=wait_for_slot(
                    census_first(psql), RUNTIME_WAIT_SECONDS, "runtime login check"))
            print("Production runtime database and scoped grants verified")
        elif sys.argv[1:] == ["apply"]:
            migrate_pending(os.environ)
            print("Production migrations applied or verified; ledger matches the manifest.")
        elif len(sys.argv) == 3 and sys.argv[1] == "ledger":
            write_ledger(os.environ, sys.argv[2])
        else:
            sys.exit("usage: production_migrate.py verify-runtime|apply|ledger FILE")
    except (ApplyError, StagingApplyError, GateError, CategorizedFailure, OSError, TypeError, ValueError, KeyError,
            IndexError, subprocess.TimeoutExpired, KeyboardInterrupt) as error:
        cause = f" <- {type(error.__cause__).__name__}" if error.__cause__ else ""
        where = getattr(error, "stage", "configuration")
        label = getattr(error, "reason", None) or type(error).__name__
        sys.exit(f"Production migration refused at {where} [{label}] ({type(error).__name__}: {error}{cause}). "
                 "Reconcile target and migration ledger before retrying.")
