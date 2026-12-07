"""Apply the manifest to the production database: first launch, or a post-launch successor window."""

import contextlib
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import time
from urllib.parse import quote, urlsplit

from apply_migration import ApplyError, connection_env, psql, quote_literal
from database_bootstrap_snapshot import consistent_readback, unique_fields
from staging_api_schema_gate import (
    GUARD_SQL, ROWS_SQL, CategorizedFailure, GateError, compare, load_expected, parse_rows)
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
    url, connection = admitted_target(root, env, receipt, snapshot["baseline_branch_id"], query)
    email = env["PRODUCTION_ACCESS_OWNER_EMAIL"].strip().lower()
    code = env["PRODUCTION_OWNER_INVITE_CODE"]
    if not re.fullmatch(r"[^\s@]{1,128}@[^\s@]{1,126}", email) or not re.fullmatch(r"[A-Za-z0-9_-]{22}", code):
        raise ValueError("Owner invitation inputs refused")
    completed = apply_app(root, env, url, apply)
    if now() > snapshot["review"]["window_end_at"]:
        raise ValueError("Database approval expired before owner invitation")
    ensure_owner_invitation(connection, email, code, query)
    return completed


# Killing the runner's process group this long before the window ends stops new work and unsent COMMITs;
# a COMMIT already sent may still land, so a killed run leaves its last file unresolved (see docs/ops.md).
KILL_RESERVE = 60
# The launch migration (run 47135569418 at 4cc2d300) recorded every app entry through this file.
LAUNCH_HEAD = "0067_playback_lease_slots.sql"
BACKUP_FRESHNESS = 900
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


def bounded_apply(root, env, url, deadline, *, now=time.time, command=None):  # the shared runner, own group
    command = command or [sys.executable, "-EsB", str(Path(__file__).resolve()), "successor-apply"]
    if now() >= deadline:
        raise ValueError("Approved window closed before the runner started")
    child = subprocess.Popen(command, env={**env, SECRET_ENV: url}, cwd=root, start_new_session=True)
    try:
        code = child.wait(timeout=max(0, deadline - now()))
    except subprocess.TimeoutExpired:
        code = None
    finally:
        # Every exit path (deadline, runner failure, SIGINT/SIGTERM) also kills a surviving psql.
        with contextlib.suppress(ProcessLookupError):
            os.killpg(child.pid, signal.SIGKILL)
        child.wait()
    if code is None:
        raise ValueError("Approved window closed; the runner was killed and its last file is unresolved")
    if code != 0:
        raise ValueError("Successor migration refused by the shared runner")


def successor_target(env, now, query, *, root=None):
    root = root or Path(__file__).resolve().parents[2]
    receipt = json.loads(env["PRODUCTION_DATABASE_ADMISSION"], object_pairs_hook=unique_fields)
    backup, window = receipt["backup"], receipt["window"]
    stamps = (backup["created_at"], backup["completed_at"], backup["expires_at"], window["start"], window["end"])
    deadline = window["end"] - KILL_RESERVE
    if (
        receipt["sha"] != env["DEPLOY_SHA"]
        or receipt["manifest_sha256"] != manifest_digest(root)
        or receipt["baseline"] != "backup"
        # Bound to the protected identity the serving runtime uses, not only to this admission.
        or receipt["direct_host"] != env["PRODUCTION_DB_HOST"]
        or str(receipt["database_oid"]) != env["PRODUCTION_DATABASE_OID"]
        or receipt["branch_id"] != env["PRODUCTION_DB_RUNTIME_LOGIN"].rpartition(".")[2]
        or not re.fullmatch(r"[A-Za-z0-9_-]{6,64}", str(backup["id"]))
        or not re.fullmatch(r"[a-z0-9]{10,12}", str(receipt["branch_id"]))
        or not all(type(stamp) is int for stamp in stamps)
        or not window["start"] - BACKUP_FRESHNESS <= backup["created_at"] <= backup["completed_at"] <= window["start"]
        or backup["state"] != "success" or backup["branch_id"] != receipt["branch_id"]
        or backup["expires_at"] < window["end"] + 86400
        or not window["start"] <= now() < deadline
        or not window["end"] <= window["start"] + 3600
    ):
        raise ValueError("Database admission, backup or window did not match the successor migration")
    url, connection = admitted_target(root, env, receipt, receipt["branch_id"], query)
    return root, receipt, url, connection, deadline


def migrate_successor(env, *, now=time.time, query=psql, apply=bounded_apply):
    root, receipt, url, connection, deadline = successor_target(env, now, query)
    if receipt.get("phase", "app-migrate") != "app-migrate":
        raise ValueError("Database admission is not for app-migrate")
    ledger_prefix(root, connection, query, complete=False)
    apply(root, env, url, deadline, now=now)
    admitted_target(root, env, receipt, receipt["branch_id"], query)
    ledger_prefix(root, connection, query, complete=True)


# Provider and database clocks differ, and the promotion commits after its statement starts.
BACKUP_COMMIT_MARGIN = 300


def set_bootstrap_owner_role(connection, invite_hash, deadline, backup_at, *, restore=False, query=psql):
    if (not re.fullmatch(r"[a-f0-9]{64}", invite_hash) or type(deadline) is not int
            or type(backup_at) is not int):
        raise ValueError("Invalid owner bootstrap authorization")
    old_role, new_role = ("admin", "member") if restore else ("member", "admin")
    # Restore must undo the effective promotion by this invite, taken before the restore's backup.
    restored_guard = f"""
          AND (SELECT a.details @> jsonb_build_object('old', 'member', 'new', 'admin',
                         'via', 'protected-owner-bootstrap', 'invite_id', i.id) AND a.at + {BACKUP_COMMIT_MARGIN} < {backup_at}
               FROM public.audit_log a
               WHERE a.subject_user_id = u.id AND a.action = 'user.role_changed' AND a.ok
               ORDER BY a.at DESC, a.id DESC LIMIT 1)
          AND NOT EXISTS (SELECT 1 FROM public.invite_codes child WHERE child.issued_by = u.id)
    """ if restore else """
          AND EXISTS (
              SELECT 1 FROM public.webauthn_credentials w WHERE w.user_id = u.id FOR KEY SHARE
          )
          AND NOT EXISTS (
              SELECT 1 FROM public.audit_log a
              WHERE a.action = 'user.role_changed' AND a.details @> jsonb_build_object(
                  'via', 'protected-owner-bootstrap', 'invite_id', i.id)
          )
    """
    changed = query(connection, f"""
        SET LOCAL lock_timeout = '2s';
        SET LOCAL statement_timeout = '10s';
        LOCK TABLE public.users, public.invite_codes IN SHARE ROW EXCLUSIVE MODE;
        WITH changed AS (
            UPDATE public.users u SET role = '{new_role}'
            FROM public.invite_codes i
            WHERE i.code_hash = '{invite_hash}' AND i.kind = 'admin'
              AND i.issued_by IS NULL AND i.window_id IS NULL
              AND i.used AND i.revoked_at IS NULL AND i.redeemed_at < i.expires_at
              AND i.redeemed_by = u.id AND i.email = u.email
              AND u.role = '{old_role}' AND u.deleting_at IS NULL
              AND NOT EXISTS (SELECT 1 FROM public.users other WHERE other.role = 'admin' AND other.id <> u.id)
              AND extract(epoch FROM clock_timestamp()) < {deadline}
              {restored_guard}
            RETURNING u.id, i.id AS invite_id
        )
        INSERT INTO public.audit_log (user_id, action, ok, source_ip, at, subject_user_id, details)
        SELECT id, 'user.role_changed', true, 'ops-bootstrap',
               floor(extract(epoch FROM statement_timestamp()))::bigint, id,
               jsonb_build_object('old', '{old_role}', 'new', '{new_role}', 'via', 'protected-owner-bootstrap',
                                  'invite_id', invite_id)
        FROM changed RETURNING 'ok';
        DO $owner_window$
        BEGIN
            IF extract(epoch FROM clock_timestamp()) >= {deadline} THEN
                RAISE EXCEPTION 'Protected owner bootstrap window ended';
            END IF;
        END
        $owner_window$;
    """, single_transaction=True)
    if changed.strip() != "ok":
        raise ValueError("Protected owner bootstrap preconditions refused")


def bootstrap_owner(env, *, restore=False, now=time.time, query=psql):
    root, receipt, _, connection, deadline = successor_target(env, now, query)
    # The admission names its phase, so a promotion's backup window cannot authorize a restore.
    if receipt.get("phase") != ("owner-bootstrap-restore" if restore else "owner-bootstrap"):
        raise ValueError("Database admission is not for this owner phase")
    ledger_prefix(root, connection, query, complete=True)
    set_bootstrap_owner_role(connection, env["PRODUCTION_OWNER_BOOTSTRAP_INVITE_SHA256"],
                             deadline, receipt["backup"]["created_at"], restore=restore, query=query)


def rotate_bootstrap_invite(env, *, now=time.time, query=psql):
    phase = env["PHASE"]
    if phase not in {"owner-invite-reissue", "owner-invite-revoke"}:
        raise ValueError("Unknown owner invitation operation")
    hashes = env["PRODUCTION_OWNER_INVITE_ROTATION_SHA256"]
    if not re.fullmatch(r"[a-f0-9]{64}:[a-f0-9]{64}", hashes):
        raise ValueError("Invalid owner invitation pins")
    previous, replacement = hashes.split(":")
    if previous == replacement:
        raise ValueError("The replacement invitation must use a fresh code")
    root, receipt, _, connection, deadline = successor_target(env, now, query)
    if receipt.get("phase") != phase:
        raise ValueError("Database admission is not for this invitation phase")
    ledger_prefix(root, connection, query, complete=True)
    oid = int(env["PRODUCTION_DATABASE_OID"])
    operation = f"""
        INSERT INTO public.invite_codes (code_hash, created_at, email, expires_at)
        SELECT '{replacement}', at, owner_email, at + 86400
        WHERE NOT EXISTS (SELECT FROM public.invite_codes WHERE code_hash = '{replacement}');
        IF NOT EXISTS (
            SELECT FROM public.invite_codes WHERE code_hash = '{replacement}' AND email = owner_email
              AND kind = 'admin' AND issued_by IS NULL AND window_id IS NULL
              AND expires_at > at AND NOT used AND revoked_at IS NULL
              AND redeemed_at IS NULL AND redeemed_by IS NULL
        ) THEN
            RAISE EXCEPTION 'Replacement invitation unavailable';
        END IF;
    """ if phase == "owner-invite-reissue" else f"""
        UPDATE public.invite_codes SET revoked_at = coalesce(revoked_at, at)
        WHERE code_hash = '{replacement}' AND email = owner_email
          AND kind = 'admin' AND issued_by IS NULL AND window_id IS NULL
          AND NOT used AND redeemed_at IS NULL AND redeemed_by IS NULL;
        IF NOT FOUND THEN
            RAISE EXCEPTION 'Replacement invitation cannot be revoked';
        END IF;
    """
    reissue_check = """
        IF EXISTS (SELECT FROM public.users WHERE role = 'admin' OR lower(email) = lower(owner_email))
           OR EXISTS (
               SELECT FROM public.invite_codes WHERE lower(email) = lower(owner_email)
                 AND code_hash <> replacement_hash AND NOT used AND revoked_at IS NULL AND expires_at > at
           ) THEN
            RAISE EXCEPTION 'Owner invitation is already available or enrolled';
        END IF;
    """ if phase == "owner-invite-reissue" else ""
    query(connection, f"""
        SET LOCAL lock_timeout = '2s';
        SET LOCAL statement_timeout = '10s';
        LOCK TABLE public.users, public.invite_codes IN SHARE ROW EXCLUSIVE MODE;
        DO $owner_invite$
        DECLARE
            at bigint := floor(extract(epoch FROM clock_timestamp()))::bigint;
            owner_email text;
            replacement_hash constant text := '{replacement}';
        BEGIN
            IF current_database() <> '{DATABASE}' OR NOT EXISTS (
                SELECT FROM pg_database WHERE datname=current_database() AND oid={oid}
            ) OR at >= {deadline} THEN
                RAISE EXCEPTION 'Owner invitation target or window refused';
            END IF;
            SELECT email INTO STRICT owner_email FROM public.invite_codes
            WHERE code_hash = '{previous}' AND email IS NOT NULL
              AND kind = 'admin' AND issued_by IS NULL AND window_id IS NULL AND expires_at <= at
              AND NOT used AND redeemed_at IS NULL AND redeemed_by IS NULL AND revoked_at IS NULL;
            {reissue_check}
            {operation}
            IF extract(epoch FROM clock_timestamp()) >= {deadline} THEN
                RAISE EXCEPTION 'Owner invitation window ended';
            END IF;
        END
        $owner_invite$;
    """, single_transaction=True)


if __name__ == "__main__":
    try:
        if sys.argv[1:] == ["verify-runtime"]:
            verify_runtime(os.environ)
            print("Production runtime database and scoped grants verified")
        elif sys.argv[1:] == ["successor"]:
            signal.signal(signal.SIGTERM, signal.default_int_handler)  # cancellation still reaps the runner
            migrate_successor(os.environ)
            print("Production successor migrations applied or verified; ledger matches the manifest.")
        elif sys.argv[1:] == ["successor-apply"]:
            # Child of bounded_apply only: the admitted URL, all pending app files, in manifest order.
            root = Path(__file__).resolve().parents[2]
            apply_app(root, os.environ, os.environ[SECRET_ENV], apply_files)
        elif sys.argv[1:] in (["owner-bootstrap"], ["owner-bootstrap-restore"]):
            bootstrap_owner(os.environ, restore=sys.argv[1] == "owner-bootstrap-restore")
            print("Protected owner role change and audit recorded.")
        elif sys.argv[1:] == ["owner-invite"]:
            rotate_bootstrap_invite(os.environ)
            print("Protected owner invitation phase completed.")
        else:
            completed = migrate(os.environ)
            print(f"Production migration manifest applied or verified ({len(completed)} entries).")
    except (ApplyError, StagingApplyError, GateError, CategorizedFailure, OSError, TypeError, ValueError, KeyError,
            IndexError, subprocess.TimeoutExpired, KeyboardInterrupt):
        sys.exit("Production migration refused. Reconcile target, snapshots and migration ledger before retrying.")
