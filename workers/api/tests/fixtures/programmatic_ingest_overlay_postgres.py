"""Exercise the protected overlay CLI on the existing disposable Worker fixture DB."""

import contextlib
import io
import os
from pathlib import Path
import shutil
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(ROOT / ".github/scripts"))

import staging_apply
import staging_programmatic_ingest_schema as overlay
from staging_programmatic_ingest_schema import BASELINE, SOURCES, TABLE, compose, migrator

DATABASE = "nntunev2_staging"
URL = f"postgresql://postgres:ci-throwaway@127.0.0.1:5432/{DATABASE}"
WRITER = "nntune_ingest_session_writer"
OUTSIDER = "programmatic_overlay_outsider"
CHECKSUMS = "public.ingest_session_part_checksums"
MANIFEST = "migrations/manifest.toml"


class ProgrammaticOverlay(unittest.TestCase):
    database_oid = overlay.ISOLATED_DATABASE_OID

    def dispatch(self, summary, *, trusted=ROOT, data=ROOT, mode="single", connects=True,
                 dedicated_url=URL):
        errors = io.StringIO()
        env = {staging_apply.SECRET_ENV: URL, staging_apply.PROGRAMMATIC_SECRET_ENV: dedicated_url,
               "GITHUB_STEP_SUMMARY": str(summary)}
        with patch.dict(os.environ, env, clear=True), contextlib.redirect_stderr(errors), \
                patch.object(overlay, "ISOLATED_DATABASE_OID", self.database_oid), \
                patch.object(migrator, "connection_env", return_value=self.db) as connect:
            code = staging_apply.main([
                "apply", "--file", "programmatic-ingest", "--mode", mode, "--expect-database", DATABASE,
                "--trusted-root", str(trusted), "--data-root", str(data), "--applied-by", "fixture",
            ])
        if connects:
            connect.assert_called_once_with(URL + "?sslmode=verify-full")
        else:
            connect.assert_not_called()
        return code, errors.getvalue()

    def sql(self, statement):
        return migrator.psql(self.db, statement).strip()

    def refuse(self, summary, message, **arguments):
        code, error = self.dispatch(summary, **arguments)
        self.assertEqual(code, 1, error)
        self.assertIn(message, error)

    def test_refuses_unreviewed_sql_roles_and_existing_state(self):
        self.assertEqual(os.environ.get("GITHUB_ACTIONS"), "true")
        self.assertEqual(os.environ.get("RUNNER_ENVIRONMENT"), "github-hosted")
        self.assertEqual(os.environ.get("DATABASE_URL"),
                         "postgresql://postgres:ci-throwaway@localhost:5432/nntune_ci")
        self.db = migrator.connection_env(URL)
        with tempfile.TemporaryDirectory() as temporary:
            scratch = Path(temporary)
            summary = scratch / "summary.md"
            data = scratch / "data"
            for name in (*SOURCES, MANIFEST):
                candidate = data / name
                candidate.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(ROOT / name, candidate)
            with (data / SOURCES[-1]).open("a", encoding="utf-8") as source:
                source.write("\n-- Changed staging fixture source.\n")

            self.refuse(summary, "differs from protected main", data=data, connects=False)
            self.refuse(summary, "single protected staging apply", mode="all-pending", connects=False)
            self.refuse(summary, "staging migrator secret is missing", dedicated_url="", connects=False)
            self.refuse(summary, "connected database does not match")
            self.assertEqual(self.sql(f"SELECT to_regclass('{TABLE}') IS NULL"), "t")
            self.database_oid = int(self.sql("""
                SELECT oid FROM pg_catalog.pg_database WHERE datname = pg_catalog.current_database();
            """))
            self.refuse(summary, "earlier same-target migration")
            baseline = next(entry for entry in migrator.load_manifest(ROOT / MANIFEST)
                            if entry["file"] == BASELINE)
            self.sql(f"INSERT INTO public.schema_migrations VALUES ('{BASELINE}', '{baseline['sha256']}')")
            # The private-trial identity probe uses the same disposable ledger.
            self.addCleanup(self.sql, f"DELETE FROM public.schema_migrations "
                            f"WHERE file = '{BASELINE}' AND sha256 = '{baseline['sha256']}'")
            for change, reset in (
                (f"ALTER ROLE {WRITER} INHERIT", f"ALTER ROLE {WRITER} NOINHERIT"),
                (f"ALTER ROLE {WRITER} SUPERUSER", f"ALTER ROLE {WRITER} NOSUPERUSER"),
                (f"GRANT CREATE ON SCHEMA public TO {WRITER}", f"REVOKE CREATE ON SCHEMA public FROM {WRITER}"),
                (f"GRANT pg_read_all_data TO {WRITER} WITH INHERIT TRUE", f"REVOKE pg_read_all_data FROM {WRITER}"),
            ):
                with self.subTest(change=change):
                    self.sql(change)
                    try:
                        self.refuse(summary, "psql failed")
                        self.assertEqual(self.sql(f"SELECT to_regclass('{TABLE}') IS NULL"), "t")
                    finally:
                        self.sql(reset)

            self.sql(f"CREATE TABLE {CHECKSUMS} (partial_fixture integer)")
            self.refuse(summary, "psql failed")
            self.assertEqual(self.sql(f"SELECT to_regclass('{TABLE}') IS NULL"), "t")
            self.sql(f"DROP TABLE {CHECKSUMS}")

            self.sql(f"CREATE ROLE {OUTSIDER} NOLOGIN")
            self.sql(f"ALTER DEFAULT PRIVILEGES GRANT ALL ON TABLES TO PUBLIC, {OUTSIDER}")
            try:
                self.assertEqual(self.dispatch(summary), (0, ""))
            finally:
                self.sql(f"ALTER DEFAULT PRIVILEGES REVOKE ALL ON TABLES FROM PUBLIC, {OUTSIDER}")
            _, digest = compose(ROOT, ROOT, database=DATABASE)
            self.assertIn(f"Programmatic ingest schema installed on `{DATABASE}`.", summary.read_text())
            self.assertIn(digest, summary.read_text())
            for table in (CHECKSUMS, TABLE):
                self.assertEqual(self.sql(f"""
                    SELECT NOT has_any_column_privilege('{OUTSIDER}', '{table}', 'SELECT,INSERT,UPDATE')
                       AND NOT has_table_privilege('{OUTSIDER}', '{table}', 'DELETE,TRUNCATE');
                """), "t")
            self.assertEqual(self.sql(f"""
                SELECT has_column_privilege('{WRITER}', c.oid, 'session_id', 'SELECT')
                   AND has_column_privilege('{WRITER}', c.oid, 'kind', 'SELECT')
                   AND NOT has_column_privilege('{WRITER}', c.oid, 'due_at', 'SELECT')
                   AND NOT has_any_column_privilege('{WRITER}', c.oid, 'UPDATE')
                FROM pg_catalog.pg_class c WHERE c.oid = 'public.ingest_session_cleanup_intents'::regclass;
            """), "t")

            self.assertEqual(self.dispatch(summary), (0, ""))
            self.assertIn("Programmatic ingest schema already installed", summary.read_text())
            _, changed = compose(data, data, database=DATABASE)
            self.assertNotEqual(digest, changed)
            self.refuse(summary, "psql failed", trusted=data, data=data)
            self.assertEqual(
                self.sql(f"SELECT obj_description('{TABLE}'::regclass, 'pg_class')"),
                f"programmatic-ingest {digest}",
            )


if __name__ == "__main__":
    unittest.main()
