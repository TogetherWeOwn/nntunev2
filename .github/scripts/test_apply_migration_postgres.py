#!/usr/bin/env python3
"""Exercise the migrator end-to-end on the disposable PostgreSQL CI service.

The atomicity claim of ``apply_migration.py`` — advisory lock, database
pin, prior-history guard, migration body and tracking insert committing
or rolling back as one — rests on psql's non-interactive
``--single-transaction`` behaviour, which the unit tests (``compose()``
only) cannot prove and which floats with the distro psql client. This
test drives the real ``main()`` / ``psql()`` path against a throwaway
database and proves:

- a wrong expected database creates nothing, not even the tracking
  table (DDL step), and records nothing via ``--record-only`` either;
- applying out of manifest order refuses until priors are recorded;
- the advisory lock is held while the migration body runs;
- a mid-migration failure leaves neither schema change nor tracking row;
- recorded rows under an identity name or a source-rename-history name
  that are not a permitted (file, sha256) pair, and duplicate accepted
  rows (current name plus alias), refuse before "already recorded", for
  normal and record-only applies, with migration effects and rows left
  unchanged, and history never satisfies a prior;
- re-running the DDL revokes a stray non-owner write grant, table-level
  or column-level (``pg_attribute.attacl``).

No provider calls or deployed databases: require the workflow's exact
throwaway endpoint, create a fresh fixture database, and refuse to
reuse an existing one.
"""
from concurrent.futures import ThreadPoolExecutor
import contextlib
import hashlib
import io
import os
import pathlib
import subprocess
import tempfile
import time
from unittest.mock import patch

import apply_migration
import production_migrate


TEST_URL = "postgresql://postgres:ci-throwaway@localhost:5432/nntune_ci"
TEST_DB = "nntune_apply_test"
OTHER_DB = "nntune_ci"

ARGS = ["psql", "--no-psqlrc", "--no-password", "--quiet", "--tuples-only",
        "--no-align", "--set", "ON_ERROR_STOP=1"]


def run_psql(env, sql):
    result = subprocess.run(ARGS, input=sql, env=env, text=True,
                            capture_output=True, timeout=15)
    if result.returncode != 0:
        # Never print connection details or database stderr.
        raise RuntimeError("apply fixture PostgreSQL execution failed")
    return result.stdout.strip()


def scalar(env, sql):
    return run_psql(env, sql)


def assert_psql_fails(env, sql):
    result = subprocess.run(ARGS, input=sql, env=env, text=True,
                            capture_output=True, timeout=15)
    # Never print connection details or database stderr.
    assert result.returncode != 0, "expected psql to fail, but it succeeded"


def run_owner_invitation_rotation_case(env, previous, row):
    digest = hashlib.sha256(b"replacement-fixture").hexdigest()
    competing = hashlib.sha256(b"competing-fixture").hexdigest()
    oid = scalar(env, "SELECT oid FROM pg_database WHERE datname=current_database();")
    run_psql(env, """
        INSERT INTO public.users (id, email, created_at) VALUES ('member', 'member@example.test', 1);
    """)

    def rotate(phase, *, receipt_phase=None, replacement=digest, pending_migration=False):
        authorization = {
            "PHASE": phase,
            "PRODUCTION_DATABASE_OID": oid,
            "PRODUCTION_OWNER_INVITE_ROTATION_SHA256": f"{previous}:{replacement}",
        }
        target = (None, {"phase": receipt_phase or phase}, None, env, int(time.time()) + 60)
        ledger_error = ValueError("Migration ledger incomplete") if pending_migration else None
        with patch.object(production_migrate, "DATABASE", TEST_DB), \
                patch.object(production_migrate, "successor_target", return_value=target), \
                patch.object(production_migrate, "ledger_prefix", side_effect=ledger_error) as ledger:
            production_migrate.rotate_bootstrap_invite(authorization)
            ledger.assert_called_once_with(None, env, apply_migration.psql, complete=True)

    def expect_refused(phase, **options):
        before = row()
        try:
            rotate(phase, **options)
        except (ValueError, apply_migration.ApplyError):
            assert row() == before
        else:
            raise AssertionError("an ineligible invitation rotation succeeded")

    reissue, revoke = "owner-invite-reissue", "owner-invite-revoke"
    expect_refused(reissue, receipt_phase=revoke)
    expect_refused(reissue, pending_migration=True)
    expect_refused(revoke, replacement=competing)
    rotate(reissue)
    issued = row()
    assert scalar(env, f"""
        SELECT email = 'owner@example.test' AND kind = 'admin' AND NOT used
          AND expires_at = created_at + 86400 AND revoked_at IS NULL
        FROM public.invite_codes WHERE code_hash = '{digest}';
    """) == "t"
    rotate(reissue)
    assert row() == issued, "a replay must preserve the initial expiry"
    expect_refused(reissue, replacement=competing)
    expect_refused(revoke, receipt_phase=reissue)
    run_psql(env, f"UPDATE public.invite_codes SET used = true WHERE code_hash = '{digest}';")
    expect_refused(revoke)
    run_psql(env, f"UPDATE public.invite_codes SET used = false WHERE code_hash = '{digest}';")
    rotate(revoke)
    revoked = row()
    rotate(revoke)
    assert row() == revoked, "a revoke replay must preserve the original revocation"
    assert scalar(env, f"""
        SELECT (SELECT revoked_at IS NULL AND expires_at = 1 FROM public.invite_codes WHERE code_hash = '{previous}')
          AND (SELECT revoked_at IS NOT NULL FROM public.invite_codes WHERE code_hash = '{digest}');
    """) == "t"
    expect_refused(reissue)
    run_psql(env, "UPDATE public.users SET role = 'admin' WHERE id = 'member';")
    expect_refused(reissue, replacement=competing)
    run_psql(env, "UPDATE public.users SET role = 'member', email = 'owner@example.test' WHERE id = 'member';")
    expect_refused(reissue, replacement=competing)
    run_psql(env, "DELETE FROM public.users WHERE id = 'member';")
    print("apply-migration-postgres: passed protected owner invitation rotation")


def run_owner_invitation_case(env):
    root = pathlib.Path(__file__).resolve().parents[2] / "migrations"
    for name in ("0002_auth_vault.sql", "0006_account_deletion.sql", "0028_admin_foundation.sql",
                 "0033_invite_codes.sql", "0060_invite_expiry_observation.sql"):
        run_psql(env, (root / name).read_text())

    email = "owner@example.test"
    code = "A" * 22

    def invite(address=email, value=code):
        production_migrate.ensure_owner_invitation(env, address, value, apply_migration.psql)

    def row():
        return scalar(env, "SELECT row_to_json(i)::text FROM public.invite_codes i ORDER BY id;")

    def expect_refused(address=email, value=code):
        before = row()
        try:
            invite(address, value)
        except ValueError:
            assert row() == before
        else:
            raise AssertionError("an ineligible invitation was accepted")

    invite()
    initial = row()
    invite()
    assert row() == initial, "a live invite must not be extended"
    run_psql(env, "UPDATE public.invite_codes SET expires_at = 1;")
    expired = row()
    expect_refused(email, "B" * 22)
    expect_refused("other@example.test")
    run_psql(env, "UPDATE public.invite_codes SET used = true;")
    expect_refused()
    run_psql(env, "UPDATE public.invite_codes SET used = false, revoked_at = 2;")
    expect_refused()
    run_psql(env, "UPDATE public.invite_codes SET revoked_at = NULL;")
    invite()
    assert scalar(env, """
        SELECT count(*) = 1 AND min(expires_at) > extract(epoch FROM statement_timestamp())
        FROM public.invite_codes;
    """) == "t"
    run_psql(env, "UPDATE public.invite_codes SET expires_at = 1;")
    assert row() == expired, "renewal must change only the expiry"

    run_psql(env, "UPDATE public.invite_codes SET expiry_observed_at = 2;")
    expect_refused()
    print("apply-migration-postgres: passed first-owner-invitation")
    invite_hash = hashlib.sha256(code.encode("ascii")).hexdigest()
    run_owner_invitation_rotation_case(env, invite_hash, row)
    run_psql(env, f"""
        INSERT INTO public.users (id, email, created_at) VALUES ('owner', 'owner@example.test', 1);
        UPDATE public.invite_codes SET used = true, redeemed_by = 'owner', redeemed_at = 2,
            expires_at = 100, expiry_observed_at = NULL WHERE code_hash = '{invite_hash}';
    """)

    def bootstrap(*, digest=invite_hash, deadline=253402300799, backup_at=None, restore=False):
        backup_at = int(time.time()) + 400 if backup_at is None else backup_at
        production_migrate.set_bootstrap_owner_role(env, digest, deadline, backup_at, restore=restore)

    def expect_bootstrap_refused(*, expected_error=ValueError, **kwargs):
        audit_count = scalar(env, "SELECT count(*) FROM public.audit_log;")
        owner_role = scalar(env, "SELECT role FROM public.users WHERE id = 'owner';")
        try:
            bootstrap(**kwargs)
        except expected_error:
            assert scalar(env, "SELECT count(*) FROM public.audit_log;") == audit_count
            assert scalar(env, "SELECT role FROM public.users WHERE id = 'owner';") == owner_role
        else:
            raise AssertionError("an ineligible owner role change succeeded")

    expect_bootstrap_refused()  # No passkey enrollment.
    run_psql(env, """
        INSERT INTO public.webauthn_credentials (cred_id, user_id, public_key, sign_count, registered_at)
        VALUES ('test-credential', 'owner', decode('00', 'hex'), 0, 2);
    """)
    expect_bootstrap_refused(digest="0" * 64)
    # The final SQL window guard aborts the transaction and psql reports the failure.
    expect_bootstrap_refused(expected_error=apply_migration.ApplyError, deadline=1)
    run_psql(env, "INSERT INTO public.users (id, email, created_at, role) VALUES ('other', 'other@example.test', 1, 'admin');")
    expect_bootstrap_refused()
    run_psql(env, "DELETE FROM public.users WHERE id = 'other';")

    bootstrap()
    assert scalar(env, "SELECT role FROM public.users WHERE id = 'owner';") == "admin"
    expect_bootstrap_refused()
    expect_bootstrap_refused(restore=True, backup_at=1)  # The restore backup predates the promotion.
    expect_bootstrap_refused(restore=True, backup_at=int(time.time()) + 30)  # Inside the commit margin.
    run_psql(env, """
        INSERT INTO public.audit_log (user_id, action, ok, source_ip, at, subject_user_id, details)
        VALUES ('owner', 'user.role_changed', true, 'test', 9999999999, 'owner', '{"old":"admin","new":"admin"}');
    """)
    expect_bootstrap_refused(restore=True, backup_at=10000000400)  # A later role change supersedes it.
    run_psql(env, """
        UPDATE public.audit_log SET details = details || '{"via":"protected-owner-bootstrap","invite_id":0,
            "old":"member","new":"admin"}' WHERE at = 9999999999;
    """)
    expect_bootstrap_refused(restore=True, backup_at=10000000400)  # Another invitation's promotion.
    run_psql(env, "DELETE FROM public.audit_log WHERE at = 9999999999;")
    run_psql(env, """
        INSERT INTO public.invite_codes (code_hash, used, created_at, expires_at, issued_by)
        VALUES (repeat('c', 64), false, 3, 100, 'owner');
    """)
    expect_bootstrap_refused(restore=True)  # The new admin has already issued an invitation.
    run_psql(env, "DELETE FROM public.invite_codes WHERE issued_by = 'owner';")
    assert scalar(env, "SELECT role FROM public.users WHERE id = 'owner';") == "admin"
    bootstrap(restore=True, backup_at=int(time.time()) + 400)
    assert scalar(env, "SELECT role FROM public.users WHERE id = 'owner';") == "member"
    expect_bootstrap_refused(restore=True)
    expect_bootstrap_refused()  # One promotion per invite, even after a restore.
    assert scalar(env, f"""
        SELECT count(*) = 2 AND bool_and(subject_user_id = 'owner' AND ok
            AND action = 'user.role_changed' AND details->>'via' = 'protected-owner-bootstrap'
            AND details->'invite_id' = (SELECT to_jsonb(id) FROM public.invite_codes WHERE code_hash = '{invite_hash}'))
        FROM public.audit_log;
    """) == "t"
    print("apply-migration-postgres: passed protected-owner-role-change")


MIGRATIONS = {
    "0002_alpha.sql": "CREATE TABLE alpha (id int);\n",
    # Records, from inside the migration body, whether this backend
    # holds a granted advisory lock — true only if the guard's
    # pg_advisory_xact_lock ran in the same transaction before the body.
    "0003_beta.sql": (
        "CREATE TABLE beta (id int);\n"
        "CREATE TABLE lock_probe (held boolean NOT NULL);\n"
        "INSERT INTO lock_probe SELECT EXISTS (\n"
        "    SELECT 1 FROM pg_locks\n"
        "    WHERE locktype = 'advisory' AND granted AND pid = pg_backend_pid());\n"
    ),
    "0004_broken.sql": "CREATE TABLE should_not_exist (id int);\nSELECT 1 / 0;\n",
    "0005_own_txn.sql": "BEGIN;\nCREATE TABLE own_txn (id int);\nCOMMIT;\n",
}


class Fixture:
    def __init__(self, root):
        self.root = root
        manifest = ""
        for name in sorted(MIGRATIONS):
            (root / name).write_text(MIGRATIONS[name], encoding="utf-8")
            sha = hashlib.sha256(MIGRATIONS[name].encode()).hexdigest()
            manifest += (f'[[migration]]\nfile = "{name}"\ntarget = "app"\n'
                         f'sha256 = "{sha}"\n')
        self.manifest = root / "manifest.toml"
        self.manifest.write_text(manifest, encoding="utf-8")

    def apply(self, name, expect_database=TEST_DB, record_only=False, database=TEST_DB):
        old = os.environ.get("DATABASE_URL")
        os.environ["DATABASE_URL"] = (
            f"postgresql://postgres:ci-throwaway@localhost:5432/{database}")
        argv = ["--file", str(self.root / name),
                "--manifest", str(self.manifest),
                "--applied-by", "apply-fixture",
                "--expect-database", expect_database]
        if record_only:
            argv.append("--record-only")
        try:
            return apply_migration.main(argv)
        finally:
            if old is None:
                del os.environ["DATABASE_URL"]
            else:
                os.environ["DATABASE_URL"] = old


def recorded_files(env):
    return scalar(env, "SELECT string_agg(file, ',' ORDER BY file) "
                       "FROM public.schema_migrations;")


HISTORY_MIGRATIONS = {
    "0010_hist.sql": "CREATE TABLE hist_current (id int);\n",
    "0011_first.sql": "CREATE TABLE hist_first (id int);\n",
    "0012_second.sql": "CREATE TABLE hist_second (id int);\n",
}
BAD_SHA = "f" * 64


def history_manifest(root):
    """Separate manifest: 0010 has an alias and a multi-hop history
    chain attached to it; 0011 (0012's prior) has an edge of its own."""
    edges = {
        "0010_hist.sql": [("0010_hist_hop.sql", "0010_hist_prior.sql"),
                          ("0010_hist_prior.sql", "0010_hist.sql")],
        "0011_first.sql": [("0011_first_old.sql", "0011_first.sql")],
    }
    manifest = ""
    for name in sorted(HISTORY_MIGRATIONS):
        (root / name).write_text(HISTORY_MIGRATIONS[name], encoding="utf-8")
        sha = hashlib.sha256(HISTORY_MIGRATIONS[name].encode()).hexdigest()
        manifest += (f'[[migration]]\nfile = "{name}"\ntarget = "app"\n'
                     f'sha256 = "{sha}"\n')
        if name == "0010_hist.sql":
            manifest += (f'renamed_from = [{{ file = "0010_hist_old.sql", '
                         f'sha256 = "{sha}" }}]\n')
        for old, new in edges.get(name, []):
            manifest += ("[[migration.source_rename_history]]\n"
                         f'parent = "{"a" * 40}"\ncommit = "{"b" * 40}"\n'
                         f'old_path = "migrations/{old}"\n'
                         f'new_path = "migrations/{new}"\n'
                         f'old_sha256 = "{"c" * 64}"\nnew_sha256 = "{"d" * 64}"\n')
    path = root / "history-manifest.toml"
    path.write_text(manifest, encoding="utf-8")
    return path


def history_sha(name):
    return hashlib.sha256(HISTORY_MIGRATIONS[name].encode()).hexdigest()


def all_rows(env):
    return scalar(env, "SELECT coalesce(string_agg(file || ':' || sha256, ',' "
                       "ORDER BY file), '') FROM public.schema_migrations;")


def run_history_cases(fixture, manifest, test_env):
    def apply(name, record_only=False):
        saved = fixture.manifest
        fixture.manifest = manifest
        try:
            return fixture.apply(name, record_only=record_only)
        finally:
            fixture.manifest = saved

    def seed(*rows):
        run_psql(test_env, "".join(
            "INSERT INTO public.schema_migrations (file, sha256, applied_by) "
            f"VALUES ('{file}', '{sha}', 'seed');\n" for file, sha in rows))

    def clear():
        run_psql(test_env, "DELETE FROM public.schema_migrations "
                           "WHERE file >= '0010';")

    CONFLICT = "recorded history conflicts with the manifest"

    def refused(name, table, rows, record_only=False, diagnostic=CONFLICT):
        seed(*rows)
        before = all_rows(test_env)
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            code = apply(name, record_only=record_only)
        assert code == 1, (name, rows)
        # The refusal must come from the intended guard, not any failure.
        assert diagnostic in stderr.getvalue(), (name, rows, stderr.getvalue())
        assert all_rows(test_env) == before, "refusal changed recorded rows"
        assert scalar(test_env, f"SELECT to_regclass('public.{table}') IS NULL;") == "t"
        clear()

    base = all_rows(test_env)
    good = history_sha("0010_hist.sql")

    # Different-byte historical row under a source-history name.
    refused("0010_hist.sql", "hist_current", [("0010_hist_prior.sql", BAD_SHA)])
    print("apply-migration-postgres: passed history-different-bytes-refused")

    # A good current row must not hide a conflicting historical row:
    # the deny check runs before "already recorded" (which is exit 0).
    refused("0010_hist.sql", "hist_current",
            [("0010_hist.sql", good), ("0010_hist_prior.sql", BAD_SHA)])
    print("apply-migration-postgres: passed good-current-bad-history-refused")

    # record-only takes the same guard.
    refused("0010_hist.sql", "hist_current",
            [("0010_hist_prior.sql", BAD_SHA)], record_only=True)
    refused("0010_hist.sql", "hist_current",
            [("0010_hist.sql", good), ("0010_hist_prior.sql", BAD_SHA)],
            record_only=True)
    print("apply-migration-postgres: passed history-record-only-refused")

    # Current name plus alias both recorded: more than one accepted row.
    refused("0010_hist.sql", "hist_current",
            [("0010_hist.sql", good), ("0010_hist_old.sql", good)])
    print("apply-migration-postgres: passed current-and-alias-duplicate-refused")

    # Multi-hop: an intermediate path that is no alias is still denied.
    refused("0010_hist.sql", "hist_current", [("0010_hist_hop.sql", BAD_SHA)])

    # Right bytes under a history name are still not an identity.
    refused("0010_hist.sql", "hist_current", [("0010_hist_prior.sql", good)])

    # A good prior cannot hide conflicting prior history, and history
    # rows never satisfy the prior.
    first = history_sha("0011_first.sql")
    # 0010 is seeded as a good unrelated prior in both negative cases so
    # a missing prior cannot mask the history guard, which runs first.
    prior_0010 = ("0010_hist.sql", good)
    refused("0012_second.sql", "hist_second",
            [prior_0010, ("0011_first.sql", first),
             ("0011_first_old.sql", BAD_SHA)])
    refused("0012_second.sql", "hist_second",
            [prior_0010, ("0011_first_old.sql", first)])
    print("apply-migration-postgres: passed prior-not-supplied-by-history")
    refused("0012_second.sql", "hist_second",
            [("0010_hist.sql", good), ("0010_hist_old.sql", good),
             ("0011_first.sql", first)])
    print("apply-migration-postgres: passed duplicate-prior-refused")

    assert all_rows(test_env) == base
    # Positive controls: with clean rows the same applies succeed, and
    # an alias row alone is accepted.
    assert apply("0010_hist.sql") == 0
    assert apply("0011_first.sql") == 0
    assert apply("0012_second.sql") == 0
    assert scalar(test_env, "SELECT to_regclass('public.hist_second') IS NOT NULL;") == "t"
    clear()
    run_psql(test_env, "DROP TABLE hist_current, hist_first, hist_second;")
    seed(("0010_hist_old.sql", good))
    assert apply("0010_hist.sql") == 0, "alias-recorded identity is an already-recorded no-op"
    assert all_rows(test_env).endswith(f"0010_hist_old.sql:{good}")
    clear()
    print("apply-migration-postgres: passed history-positive-controls")


def run_concurrent_apply(root, env):
    from threading import Barrier

    name = "0020_concurrent.sql"
    body = "SELECT pg_sleep(0.25);\nCREATE TABLE concurrent_probe (id int);\n"
    (root / name).write_text(body, encoding="utf-8")
    sha = hashlib.sha256(body.encode()).hexdigest()
    manifest = root / "concurrent.toml"
    manifest.write_text(f'[[migration]]\nfile = "{name}"\ntarget = "app"\nsha256 = "{sha}"\n')
    sql, *_ = apply_migration.compose(root / name, manifest, "concurrency-fixture",
                                      expect_database=TEST_DB)
    start = Barrier(2, timeout=10)

    def apply(_index):
        start.wait()
        try:
            apply_migration.psql(env, sql, single_transaction=True)
            return "applied"
        except apply_migration._AlreadyRecorded as recorded:
            assert recorded.same
            return "same"

    with ThreadPoolExecutor(max_workers=2) as pool:
        assert sorted(pool.map(apply, range(2))) == ["applied", "same"]
    assert scalar(env, "SELECT count(*) FROM public.schema_migrations "
                       f"WHERE file = '{name}' AND sha256 = '{sha}';") == "1"
    assert scalar(env, "SELECT to_regclass('public.concurrent_probe') IS NOT NULL;") == "t"
    print("apply-migration-postgres: passed concurrent-apply-exactly-once")


def main():
    if (os.environ.get("GITHUB_ACTIONS") != "true"
            or os.environ.get("APPLY_MIGRATION_TEST_DATABASE_URL") != TEST_URL):
        raise RuntimeError("requires the exact disposable PostgreSQL CI service")
    env = {k: v for k, v in os.environ.items() if k in ("PATH", "HOME", "LANG", "LC_ALL")}
    env.update({
        "PGHOST": "localhost", "PGPORT": "5432", "PGUSER": "postgres",
        "PGPASSWORD": "ci-throwaway", "PGDATABASE": "nntune_ci",
        "PGSSLMODE": "disable", "PGCONNECT_TIMEOUT": "5",
    })
    # No IF NOT EXISTS: an existing database must never become our test target.
    run_psql(env, f"CREATE DATABASE {TEST_DB};")
    test_env = {**env, "PGDATABASE": TEST_DB}
    try:
        with tempfile.TemporaryDirectory() as tmp:
            fixture = Fixture(pathlib.Path(tmp))

            # Wrong expected database: the guarded DDL step must leave
            # no tracking table behind in the connected database.
            assert fixture.apply("0002_alpha.sql", expect_database=OTHER_DB) == 1
            assert scalar(test_env, "SELECT to_regclass('public.schema_migrations') IS NULL;") == "t"
            assert scalar(test_env, "SELECT to_regclass('public.alpha') IS NULL;") == "t"
            print("apply-migration-postgres: passed wrong-database-ddl")

            # Out of order: 0003 refuses until 0002 is recorded.
            assert fixture.apply("0003_beta.sql") == 1
            assert scalar(test_env, "SELECT to_regclass('public.beta') IS NULL;") == "t"
            assert recorded_files(test_env) == ""
            print("apply-migration-postgres: passed out-of-order-refused")

            # In order: both apply, and the lock probe recorded from
            # inside 0003's body proves the advisory lock was held
            # while the body ran, in the same transaction.
            assert fixture.apply("0002_alpha.sql") == 0
            assert fixture.apply("0003_beta.sql") == 0
            assert recorded_files(test_env) == "0002_alpha.sql,0003_beta.sql"
            assert scalar(test_env, "SELECT held FROM lock_probe;") == "t"
            print("apply-migration-postgres: passed in-order-and-lock-held")

            # Already recorded is a no-op, not a failure.
            assert fixture.apply("0002_alpha.sql") == 0
            assert recorded_files(test_env) == "0002_alpha.sql,0003_beta.sql"
            print("apply-migration-postgres: passed already-recorded-noop")

            # Mid-migration failure: neither the schema change nor the
            # tracking row survives (the --single-transaction claim).
            assert fixture.apply("0004_broken.sql") == 1
            assert scalar(test_env, "SELECT to_regclass('public.should_not_exist') IS NULL;") == "t"
            assert recorded_files(test_env) == "0002_alpha.sql,0003_beta.sql"
            print("apply-migration-postgres: passed mid-migration-failure-atomic")

            # --record-only against the wrong database records nothing:
            # drive compose()+psql() directly so the in-transaction
            # current_database() check (not main's URL precheck) is
            # what refuses.
            sql, *_ = apply_migration.compose(
                fixture.root / "0004_broken.sql", fixture.manifest, "apply-fixture",
                record_only=True, expect_database=OTHER_DB)
            try:
                apply_migration.psql(test_env, sql, single_transaction=True)
            except apply_migration.ApplyError as exc:
                assert "does not match --expect-database" in str(exc), exc
            else:
                raise AssertionError("record-only against wrong database was accepted")
            assert recorded_files(test_env) == "0002_alpha.sql,0003_beta.sql"
            print("apply-migration-postgres: passed record-only-wrong-database")

            # Record-only happy path for a file applied by hand.
            run_psql(test_env, MIGRATIONS["0005_own_txn.sql"])
            assert fixture.apply("0005_own_txn.sql", record_only=True) == 1, \
                "0005 must refuse while 0004 is unrecorded"
            assert fixture.apply("0004_broken.sql", record_only=True) == 0
            assert fixture.apply("0005_own_txn.sql", record_only=True) == 0
            assert recorded_files(test_env) == (
                "0002_alpha.sql,0003_beta.sql,0004_broken.sql,0005_own_txn.sql")
            print("apply-migration-postgres: passed record-only-in-order")

            # Privilege pinning: a stray non-owner write grant is
            # revoked by the next DDL execution; read grants survive.
            run_psql(test_env, "GRANT INSERT, SELECT ON public.schema_migrations TO PUBLIC;")
            apply_migration.psql(
                test_env, apply_migration.ddl_sql(TEST_DB), single_transaction=True)
            grants = scalar(test_env, """
                SELECT string_agg(a.privilege_type, ',' ORDER BY a.privilege_type)
                FROM pg_class c CROSS JOIN aclexplode(c.relacl) a
                WHERE c.oid = to_regclass('public.schema_migrations')
                  AND a.grantee = 0;""")
            assert grants == "SELECT", f"expected only SELECT for PUBLIC, got {grants!r}"
            print("apply-migration-postgres: passed write-privileges-pinned")

            # Column-level pinning: column privileges live in
            # pg_attribute.attacl, invisible to the relacl pass. A role
            # holding ONLY column INSERT can forge a tracking row
            # (applied_at defaults) until the next DDL run revokes it;
            # column SELECT must survive. Roles are cluster-global, so
            # the scenario drops its role again in the finally.
            run_psql(test_env, "CREATE ROLE apply_column_sneak;")
            try:
                run_psql(test_env, """
                    GRANT INSERT (file, sha256, applied_by)
                        ON public.schema_migrations TO apply_column_sneak;
                    GRANT SELECT (file)
                        ON public.schema_migrations TO apply_column_sneak;
                    GRANT UPDATE (applied_by)
                        ON public.schema_migrations TO PUBLIC;""")
                forged = ("SET ROLE apply_column_sneak;\n"
                          "INSERT INTO public.schema_migrations "
                          "(file, sha256, applied_by) VALUES "
                          f"('0006_forged.sql', '{'f' * 64}', 'sneak');")
                # Pre-DDL the forged insert succeeds, so the post-DDL
                # failure below cannot pass vacuously.
                run_psql(test_env, forged)
                run_psql(test_env, "DELETE FROM public.schema_migrations "
                                   "WHERE file = '0006_forged.sql';")
                apply_migration.psql(
                    test_env, apply_migration.ddl_sql(TEST_DB),
                    single_transaction=True)
                write_grants = scalar(test_env, """
                    SELECT count(*) FROM pg_class c
                    JOIN pg_attribute t ON t.attrelid = c.oid
                    CROSS JOIN aclexplode(t.attacl) a
                    WHERE c.oid = to_regclass('public.schema_migrations')
                      AND a.privilege_type IN ('INSERT', 'UPDATE', 'REFERENCES')
                      AND a.grantee <> c.relowner;""")
                assert write_grants == "0", \
                    f"expected no non-owner column write grants, got {write_grants!r}"
                sneak_grants = scalar(test_env, """
                    SELECT string_agg(DISTINCT a.privilege_type, ',')
                    FROM pg_attribute t CROSS JOIN aclexplode(t.attacl) a
                    WHERE t.attrelid = to_regclass('public.schema_migrations')
                      AND a.grantee = (SELECT oid FROM pg_roles
                                       WHERE rolname = 'apply_column_sneak');""")
                assert sneak_grants == "SELECT", \
                    f"expected only SELECT for the sneak role, got {sneak_grants!r}"
                assert_psql_fails(test_env, forged)
                assert recorded_files(test_env) == (
                    "0002_alpha.sql,0003_beta.sql,0004_broken.sql,0005_own_txn.sql")
            finally:
                run_psql(test_env, "DROP OWNED BY apply_column_sneak;\n"
                                   "DROP ROLE apply_column_sneak;")
            print("apply-migration-postgres: passed column-write-privileges-pinned")

            run_history_cases(fixture, history_manifest(fixture.root), test_env)
            run_concurrent_apply(fixture.root, test_env)

        import apply_migration_runtime_cases
        apply_migration_runtime_cases.run(env, test_env)
        run_owner_invitation_case(test_env)
    finally:
        run_psql(env, f"DROP DATABASE {TEST_DB};")


if __name__ == "__main__":
    main()
