from contextlib import contextmanager
import hashlib
import os
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import apply_migration as migrator
import migrations_gate
from test_apply_migration_postgres import run_psql


ROOT = Path(__file__).resolve().parents[2]
API_SQL = ROOT / "workers/api/src"
INGEST_SQL = ROOT / "workers/ingest/src"
FIXTURE = ROOT / "workers/api/tests/fixtures/ingest_session_migration.sql"
ROLES = ("upload_fixture_runtime", "upload_fixture_reader", "upload_fixture_writer")
NO_TABLES = """
    SELECT to_regclass('public.ingest_session_reservations') IS NULL
       AND to_regclass('public.ingest_session_cleanup_intents') IS NULL;
"""
SEED = """
    INSERT INTO public.users (id, email, created_at)
    VALUES ('upload-owner', 'upload-owner@example.invalid', 11);
    INSERT INTO public.storage_environments VALUES ('10000000-0000-4000-8000-000000000001');
    INSERT INTO public.storage_library_namespaces VALUES (
        '20000000-0000-4000-8000-000000000001', '10000000-0000-4000-8000-000000000001',
        'upload-owner');
    INSERT INTO public.storage_object_intents VALUES (
        '40000000-0000-4000-8000-000000000001', '50000000-0000-4000-8000-000000000001',
        '10000000-0000-4000-8000-000000000001', '20000000-0000-4000-8000-000000000001',
        '60000000-0000-4000-8000-000000000001', 64, 128, decode(repeat('ab', 48), 'hex'));
"""
OLD_ROWS = """
    SELECT to_jsonb(u), to_jsonb(l)
    FROM public.users u JOIN public.storage_library_namespaces l ON l.owner_id = u.id
    WHERE u.id = 'upload-owner';
"""
DEFAULT_ACL = """
    ALTER DEFAULT PRIVILEGES IN SCHEMA public
        GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO upload_fixture_runtime;
    ALTER DEFAULT PRIVILEGES IN SCHEMA public
        GRANT SELECT ON TABLES TO upload_fixture_reader, PUBLIC;
    GRANT SELECT ON public.users, public.storage_library_namespaces
        TO upload_fixture_runtime, upload_fixture_reader;
"""
STATEMENTS = (
    ("reserve", "uuid, uuid, text, text, bytea, uuid", "uuid"),
    ("status", "uuid, uuid, text, uuid", "TABLE (state text, expires_at timestamptz)"),
    ("acquire_write_lease", "uuid, uuid, text, uuid, bytea, uuid, bigint, bigint, uuid", "uuid"),
    ("advance_checkpoint", "uuid, uuid, text, uuid, bytea, uuid, bigint, bigint, bigint, uuid", "bigint"),
    ("terminate", "uuid, uuid, text, uuid, text, bytea, uuid, bigint, bigint, uuid", "text"),
    ("claim_cleanup", "text, text, text, text",
     "TABLE (session_id text, kind text, delivery_claim_id text, delay_seconds int)"),
    ("ack_cleanup_enqueue", "text, text, text, text, text, text", "timestamptz"),
)


def require_disposable_runner():
    if os.environ.get("GITHUB_ACTIONS") != "true" or os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted":
        raise SystemExit("requires the disposable GitHub-hosted PostgreSQL service")


@contextmanager
def scratch_database(env, name):
    require_disposable_runner()
    run_psql(env, f"CREATE DATABASE {name} TEMPLATE template0;")
    try:
        yield {**env, "PGDATABASE": name}
    finally:
        run_psql(env, f"DROP DATABASE {name};")


class ScratchDatabaseTests(unittest.TestCase):
    def test_only_a_github_hosted_runner_reaches_psql(self):
        hosted = {"GITHUB_ACTIONS": "true", "RUNNER_ENVIRONMENT": "github-hosted"}
        for runner, calls in (
            ({}, 0),
            ({"GITHUB_ACTIONS": "true"}, 0),
            ({"RUNNER_ENVIRONMENT": "github-hosted"}, 0),
            (hosted | {"RUNNER_ENVIRONMENT": "self-hosted"}, 0),
            (hosted, 2),
        ):
            with self.subTest(runner=runner), TemporaryDirectory() as tmp, \
                    patch.dict(os.environ, runner, clear=True):
                psql, log = Path(tmp, "psql"), Path(tmp, "psql.log")
                psql.write_text('#!/bin/sh\necho call >> "$0.log"\n')
                psql.chmod(0o700)
                log.touch()
                try:
                    with scratch_database({"PATH": tmp}, "guard_fixture") as db:
                        self.assertEqual(db["PGDATABASE"], "guard_fixture")
                except SystemExit:
                    self.assertEqual(calls, 0)
                self.assertEqual(log.read_text().count("call"), calls)


class UploadMigrationTests(unittest.TestCase):
    def apply(self, env, filename, manifest):
        sql, *_ = migrator.compose(
            manifest.parent / filename, manifest, "upload-fixture",
            expect_database=env["PGDATABASE"],
        )
        migrator.psql(env, sql, single_transaction=True)

    def check_scoped_calls(self, env):
        for role in ROLES[:2]:
            self.assertTrue(run_psql(env, f"SET ROLE {role};\n" + OLD_ROWS))
        wrappers = []
        for name, args, result in STATEMENTS:
            query = (API_SQL / f"ingest_session_{name}.sql").read_text()
            returns = result if result.startswith("TABLE") else f"SETOF {result}"
            wrappers.append(f"CREATE FUNCTION pg_temp.{name}({args}) RETURNS {returns} "
                            f"LANGUAGE sql AS $query${query}$query$;")
        reconcile = (INGEST_SQL / "cleanup_dispatch/postgres/reconcile.sql").read_text()
        wrappers.append(
            "CREATE FUNCTION pg_temp.reconcile(text, text, text, text, text, text, text, text) "
            "RETURNS TABLE (media_key text, upload_id text, deadline bigint) "
            f"LANGUAGE sql AS $query${reconcile}$query$;"
        )
        lock = (INGEST_SQL / "multipart/session_upload_lock.sql").read_text()
        wrappers.append(
            "CREATE FUNCTION pg_temp.lock_upload(text, text, text, text, bytea, text, bigint, bigint, "
            "text, text, text, text, bigint, bytea) "
            "RETURNS TABLE (claimed boolean, upload_id text, deadline bigint) "
            f"LANGUAGE sql AS $query${lock}$query$;"
        )
        grants = FIXTURE.with_name("ingest_session_writer_grants.sql").read_text()
        run_psql(env, FIXTURE.read_text().replace("-- upload writer grants", grants)
                 .replace("-- worker statements", "\n".join(wrappers)))

    def test_fresh_app_and_populated_upgrade(self):
        manifest = ROOT / "migrations/manifest.toml"
        entries = migrator.load_manifest(manifest)
        app_files = [entry["file"] for entry in entries if entry["target"] == "app"]
        filename = "0062_ingest_sessions.sql"
        earlier = app_files[:app_files.index(filename)]
        contents = (manifest.parent / filename).read_bytes()
        self.assertEqual(contents, (API_SQL / "ingest_session_schema.sql").read_bytes())
        checksum = hashlib.sha256(contents).hexdigest()
        self.assertEqual(migrations_gate.check_manifest(ROOT), 0)
        receipt = f"FROM public.schema_migrations WHERE file = '{filename}'"

        for mode in ("fresh", "upgrade"):
            with self.subTest(mode=mode), scratch_database(ENV, f"nntune_upload_{mode}") as db:
                migrator.psql(db, migrator.ddl_sql(db["PGDATABASE"]), single_transaction=True)
                for prior in earlier[:-1]:
                    self.apply(db, prior, manifest)
                with self.assertRaisesRegex(migrator.ApplyError, "earlier same-target migration"):
                    self.apply(db, filename, manifest)
                self.assertEqual(run_psql(db, NO_TABLES), "t")
                self.apply(db, earlier[-1], manifest)
                run_psql(db, DEFAULT_ACL)
                if mode == "upgrade":
                    run_psql(db, SEED)
                    before = run_psql(db, OLD_ROWS)
                    self.assertTrue(before)
                    run_psql(db, "ALTER TABLE public.schema_migrations ADD CONSTRAINT "
                             f"fixture_refuse_receipt CHECK (file <> '{filename}');")
                    with self.assertRaisesRegex(migrator.ApplyError, "psql failed"):
                        self.apply(db, filename, manifest)
                    self.assertEqual(run_psql(db, NO_TABLES), "t")
                    self.assertEqual(run_psql(db, f"SELECT count(*) {receipt};"), "0")
                    self.assertEqual(run_psql(db, OLD_ROWS), before)
                    run_psql(db, "ALTER TABLE public.schema_migrations "
                             "DROP CONSTRAINT fixture_refuse_receipt;")
                self.apply(db, filename, manifest)
                self.assertEqual(run_psql(db, f"SELECT sha256 {receipt};"), checksum)
                if mode == "upgrade":
                    self.assertEqual(run_psql(db, OLD_ROWS), before)
                else:
                    run_psql(db, SEED)
                self.check_scoped_calls(db)
                with self.assertRaises(migrator._AlreadyRecorded) as replay:
                    self.apply(db, filename, manifest)
                self.assertTrue(replay.exception.same)
                self.assertEqual(run_psql(db, f"SELECT sha256 {receipt};"), checksum)
                print(f"upload session migration: {mode} passed", flush=True)


if __name__ == "__main__":
    require_disposable_runner()
    ENV = {
        "PATH": os.environ["PATH"], "PGHOSTADDR": "127.0.0.1", "PGPORT": "5432",
        "PGDATABASE": "nntune_ci", "PGUSER": "postgres", "PGPASSWORD": "ci-throwaway",
        "PGSSLMODE": "disable", "PGCONNECT_TIMEOUT": "5",
    }
    run_psql(ENV, "BEGIN;" + "".join(f"CREATE ROLE {role};" for role in ROLES) + "COMMIT;")
    try:
        result = unittest.main(exit=False, verbosity=2).result
    finally:
        run_psql(ENV, "DROP ROLE " + ", ".join(ROLES) + ";")
    raise SystemExit(not result.wasSuccessful())
