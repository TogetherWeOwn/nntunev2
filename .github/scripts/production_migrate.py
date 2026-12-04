"""Apply the manifest to the production database: first launch, or a post-launch successor window."""

import hashlib
import json
import os
from pathlib import Path
import re
import sys
import time
from urllib.parse import quote, urlsplit

from apply_migration import ApplyError, connection_env, psql, quote_literal
from database_bootstrap_snapshot import consistent_readback, unique_fields
from staging_apply import SECRET_ENV, StagingApplyError, apply_files, load_entries, normalize_url

DATABASE = "nntunev2_production"


def ensure_owner_invitation(connection, email, code, query):
    code_hash = hashlib.sha256(code.encode("ascii")).hexdigest()
    address = quote_literal(email, label="owner email")
    invited = query(connection, f"""
        LOCK TABLE public.users, public.invite_codes IN SHARE ROW EXCLUSIVE MODE;
        WITH clock AS (SELECT floor(extract(epoch FROM statement_timestamp()))::bigint AS at),
        owner_invite AS (
            SELECT id, expires_at, expiry_observed_at, clock.at
            FROM public.invite_codes CROSS JOIN clock
            WHERE NOT EXISTS (SELECT 1 FROM public.users)
              AND (SELECT count(*) FROM public.invite_codes) = 1
              AND code_hash = '{code_hash}' AND email = {address}
              AND kind = 'admin' AND issued_by IS NULL AND window_id IS NULL
              AND NOT used AND redeemed_at IS NULL AND redeemed_by IS NULL
              AND revoked_at IS NULL AND revoked_by IS NULL
        ),
        issued AS (
            INSERT INTO public.invite_codes (code_hash, created_at, email, expires_at)
            SELECT '{code_hash}', at, {address}, at + 86400 FROM clock
            WHERE NOT EXISTS (SELECT 1 FROM public.users)
              AND NOT EXISTS (SELECT 1 FROM public.invite_codes)
            RETURNING id
        ),
        renewed AS (
            UPDATE public.invite_codes AS invite
            SET expires_at = owner_invite.at + 86400
            FROM owner_invite
            WHERE invite.id = owner_invite.id
              AND owner_invite.expires_at <= owner_invite.at
              AND owner_invite.expiry_observed_at IS NULL
            RETURNING invite.id
        )
        SELECT 'ready' WHERE EXISTS (SELECT 1 FROM issued)
            OR EXISTS (SELECT 1 FROM renewed)
            OR EXISTS (SELECT 1 FROM owner_invite WHERE expires_at > at);""", single_transaction=True)
    if invited.strip() != "ready":
        raise ValueError("First owner invitation refused")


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


def admitted_target(root, env, receipt, branch, query, *, populated):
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
    # A successor applies only on top of a recorded ledger; the first launch also accepts an empty schema.
    baseline = "to_regclass('public.schema_migrations') IS NOT NULL" + ("" if populated else """ OR NOT EXISTS (
            SELECT 1 FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
            WHERE c.relkind IN ('r', 'p', 'f') AND n.nspname <> 'information_schema' AND n.nspname NOT LIKE 'pg_%'
        )""")
    # Check the PostgreSQL identity again through the credential that will apply.
    observed = query(connection, f"""SELECT d.oid::text || ':' || current_database()
        FROM pg_catalog.pg_database d WHERE d.datname = current_database()
        AND pg_catalog.has_database_privilege(current_user, d.oid, 'CREATE')
        AND NOT pg_catalog.has_database_privilege(current_user, 'nntunev2_staging', 'CONNECT')
        AND ({baseline});""")
    if observed.strip() != f"{receipt['database_oid']}:{DATABASE}":
        raise ValueError("Connected PostgreSQL target, ownership or staging isolation did not match")
    return url, connection


def manifest_digest(root):
    return hashlib.sha256((root / "migrations/manifest.toml").read_bytes()).hexdigest()


def apply_app(root, env, url, apply):
    last = [e["file"] for e in load_entries(root) if e["target"] == "app"][-1]
    return apply(root, root, last, f"production-actions-{env['GITHUB_RUN_ID']}", "all-pending",
                 DATABASE, {**env, SECRET_ENV: url})


def migrate(env, *, now=time.time, query=psql, apply=apply_files):
    root = Path(__file__).resolve().parents[2]
    receipt = json.loads(env["PRODUCTION_DATABASE_ADMISSION"], object_pairs_hook=unique_fields)
    snapshot = receipt["snapshot_readback"]
    if (
        receipt["sha"] != env["DEPLOY_SHA"]
        or receipt["manifest_sha256"] != manifest_digest(root)
        or receipt["baseline"] != "empty"
        or not consistent_readback(json.dumps(snapshot).encode(), baseline_handoff=True)
        or not snapshot["review"]["protected_write_at"] <= now() <= snapshot["review"]["window_end_at"]
    ):
        raise ValueError("Database admission or snapshot did not match the migration window")
    url, connection = admitted_target(root, env, receipt, snapshot["baseline_branch_id"], query, populated=False)
    email = env["PRODUCTION_ACCESS_OWNER_EMAIL"].strip().lower()
    code = env["PRODUCTION_OWNER_INVITE_CODE"]
    if not re.fullmatch(r"[^\s@]{1,128}@[^\s@]{1,126}", email) or not re.fullmatch(r"[A-Za-z0-9_-]{22}", code):
        raise ValueError("Owner invitation inputs refused")
    completed = apply_app(root, env, url, apply)
    if now() > snapshot["review"]["window_end_at"]:
        raise ValueError("Database approval expired before owner invitation")
    ensure_owner_invitation(connection, email, code, query)
    return completed


# Each file applies in its own transaction under a 180 s child timeout, so a file may start only while
# this much of the window remains; no commit can land after the approved window closes.
FILE_RESERVE = 240
BACKUP_FRESHNESS = 900


def ledger_baseline(root, receipt, connection, query):
    """Require the checksum-verified ledger rows for every app migration through the admitted head."""
    app = [e for e in load_entries(root) if e["target"] == "app"]
    names = [e["file"] for e in app]
    head = receipt["ledger_head"]
    if head not in names:
        raise ValueError("Ledger head is not an app migration in the pinned manifest")
    rows = ", ".join(f"({quote_literal(e['file'], label='file')}, '{e['sha256']}')"
                     for e in app[:names.index(head) + 1] if re.fullmatch(r"[0-9a-f]{64}", e["sha256"]))
    expected = names.index(head) + 1
    observed = query(connection, f"""SELECT count(*) FROM public.schema_migrations
        WHERE (file, sha256) IN (VALUES {rows});""")
    if observed.strip() != str(expected):
        raise ValueError("Production ledger does not hold the checksum-verified launch baseline")
    return names[names.index(head) + 1:]


def migrate_successor(env, *, now=time.time, query=psql, apply=apply_files):
    """Apply pending app migrations after launch, inside a reviewed window that follows a provider backup."""
    root = Path(__file__).resolve().parents[2]
    receipt = json.loads(env["PRODUCTION_DATABASE_ADMISSION"], object_pairs_hook=unique_fields)
    backup, window = receipt["backup"], receipt["window"]
    stamps = (backup["created_at"], window["start"], window["end"])
    if (
        receipt["sha"] != env["DEPLOY_SHA"]
        or receipt["manifest_sha256"] != manifest_digest(root)
        or receipt["baseline"] != "backup"
        or not re.fullmatch(r"[A-Za-z0-9_-]{6,64}", str(backup["id"]))
        or not re.fullmatch(r"[a-z0-9]{10,12}", str(receipt["branch_id"]))
        or not all(type(stamp) is int for stamp in stamps)
        or not window["start"] - BACKUP_FRESHNESS <= backup["created_at"] <= window["start"]
        # Provider readback recorded by the operator: a completed backup of this branch kept past the window.
        or backup["state"] != "success" or backup["branch_id"] != receipt["branch_id"]
        or type(backup["expires_at"]) is not int or backup["expires_at"] < window["end"] + 86400
        or not window["start"] <= now() <= window["end"] - FILE_RESERVE
        or not window["end"] <= window["start"] + 3600
    ):
        raise ValueError("Database admission, backup or window did not match the successor migration")
    url, connection = admitted_target(root, env, receipt, receipt["branch_id"], query, populated=True)
    pending = ledger_baseline(root, receipt, connection, query)
    completed = []
    for filename in pending:
        if now() > window["end"] - FILE_RESERVE:
            raise ValueError(f"Approved window too short to start {filename}; applied {len(completed)}")
        completed += apply(root, root, filename, f"production-actions-{env['GITHUB_RUN_ID']}", "single",
                           DATABASE, {**env, SECRET_ENV: url})
    return completed


if __name__ == "__main__":
    try:
        if sys.argv[1:] == ["verify-runtime"]:
            verify_runtime(os.environ)
            print("Production runtime database and scoped grants verified")
        elif sys.argv[1:] == ["successor"]:
            completed = migrate_successor(os.environ)
            print(f"Production successor migrations applied or verified ({len(completed)} entries).")
        else:
            completed = migrate(os.environ)
            print(f"Production migration manifest applied or verified ({len(completed)} entries).")
    except (ApplyError, StagingApplyError, OSError, TypeError, ValueError, KeyError, IndexError):
        sys.exit("Production migration refused. Reconcile target, snapshots and migration ledger before retrying.")
