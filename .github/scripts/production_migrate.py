"""Apply pending app migrations to the production database on every deploy."""

import os
from pathlib import Path
import re
import subprocess
import sys
from urllib.parse import quote, urlsplit

from apply_migration import ApplyError, connection_env, psql
from staging_api_schema_gate import (
    GUARD_SQL, ROWS_SQL, CategorizedFailure, GateError, compare, load_expected, parse_rows)
from staging_apply import SECRET_ENV, StagingApplyError, apply_files, load_entries, normalize_url

DATABASE = "nntunev2_production"


def verify_runtime(env):
    host = env["PRODUCTION_DB_HOST"]
    user = env["PRODUCTION_DB_RUNTIME_LOGIN"]
    password = env["PRODUCTION_DB_RUNTIME_PASSWORD"]
    if not re.fullmatch(r"[a-z0-9.-]+\.psdb\.cloud", host) or not re.fullmatch(r"[a-z0-9_]+\.[a-z0-9]{10,12}", user) or not password:
        raise ValueError("Invalid production runtime identity")
    connection = connection_env(
        f"postgresql://{quote(user, safe='')}:{quote(password, safe='')}@{host}:5432/{DATABASE}?sslmode=verify-full")
    observed = psql(connection, """
        SELECT 'runtime' WHERE current_database() = 'nntunev2_production'
        AND NOT has_database_privilege(current_user, 'nntunev2_staging', 'CONNECT')
        AND NOT has_database_privilege(current_user, current_database(), 'CREATE')
        AND NOT has_schema_privilege(current_user, 'public', 'CREATE')
        AND NOT pg_has_role(current_user, (SELECT relowner FROM pg_class WHERE oid = 'public.users'::regclass), 'USAGE')
        AND NOT EXISTS (
            SELECT 1 FROM unnest(ARRAY['SELECT', 'INSERT', 'UPDATE', 'DELETE']) p
            WHERE NOT has_table_privilege(current_user, 'public.users', p)
        );""")
    if observed.strip() != "runtime":
        raise ValueError("Runtime privileges or logical target did not match")


def admitted_target(root, env, receipt, branch, query):
    """Check the approved migrator URL and its live PostgreSQL identity; return (url, connection)."""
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
    # Check the PostgreSQL identity again through the credential that will apply.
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


# The launch migration (run 47135569418 at 4cc2d300) recorded every app entry through this file.
LAUNCH_HEAD = "0067_playback_lease_slots.sql"
# The staging API gate's ledger guard: a public base table, (file, sha256) text, written only by its owner.
LEDGER_GUARD = GUARD_SQL.replace("'nntunev2_staging'", f"'{DATABASE}'", 1)
LEDGER_ROWS = "SET row_security = off;\n" + ROWS_SQL  # a policy-filtered read errors instead of hiding rows
LAUNCH_ANCHORS = """SELECT count(*) = 2 AND bool_and(c.relkind = 'r' AND c.relowner = l.relowner)
    FROM pg_catalog.pg_class c, pg_catalog.pg_class l
    WHERE l.oid = to_regclass('public.schema_migrations')
      AND c.oid IN (to_regclass('public.users'), to_regclass('public.invite_codes'));"""


def ledger_prefix(root, connection, query, *, complete):
    """An owner-written ledger beside the launch tables, recording exactly the first k app entries."""
    if query(connection, LEDGER_GUARD).strip() != "t" or query(connection, LAUNCH_ANCHORS).strip() != "t":
        raise ValueError("Production ledger or launch schema is missing or writable by another role")
    expected = load_expected(root / "migrations/manifest.toml")
    rows = parse_rows(query(connection, LEDGER_ROWS))
    least = len(expected) if complete else [e[0] for e in expected].index(LAUNCH_HEAD) + 1
    if not least <= len(rows) <= len(expected) or not compare(expected[:len(rows)], rows):
        raise ValueError("Production ledger is not a checksum-valid manifest prefix from the launch")
    return len(rows) == len(expected)


def migrate_pending(env, *, query=psql, apply=apply_files):
    """Apply every pending app migration to the production database, then check the ledger."""
    root = Path(__file__).resolve().parents[2]
    url = normalize_url(env["PRODUCTION_MIGRATOR_URL"], DATABASE)
    receipt = {
        "direct_host": env["PRODUCTION_DB_HOST"],
        "database_oid": env["PRODUCTION_DATABASE_OID"],
        "migrator_login": connection_env(url)["PGUSER"],
    }
    branch = env["PRODUCTION_DB_RUNTIME_LOGIN"].rpartition(".")[2]
    _, connection = admitted_target(root, env, receipt, branch, query)
    # The shared runner writes the ledger as its owner, so a deploy with nothing pending must not call it.
    if ledger_prefix(root, connection, query, complete=False):
        print("No pending app migrations; the ledger already matches the manifest.")
        return
    apply_app(root, env, url, apply)
    ledger_prefix(root, connection, query, complete=True)


if __name__ == "__main__":
    try:
        if sys.argv[1:] == ["verify-runtime"]:
            verify_runtime(os.environ)
            print("Production runtime database and scoped grants verified")
        elif sys.argv[1:] == ["apply"]:
            migrate_pending(os.environ)
            print("Production migrations applied or verified; ledger matches the manifest.")
        else:
            sys.exit("usage: production_migrate.py verify-runtime|apply")
    except (ApplyError, StagingApplyError, GateError, CategorizedFailure, OSError, TypeError, ValueError, KeyError,
            IndexError, subprocess.TimeoutExpired, KeyboardInterrupt) as error:
        # These messages are fixed text or already redacted (psql output never is);
        # a wrapped cause shows only its class.
        cause = f" <- {type(error.__cause__).__name__}" if error.__cause__ else ""
        sys.exit(f"Production migration refused ({type(error).__name__}: {error}{cause}). "
                 "Reconcile target and migration ledger before retrying.")
