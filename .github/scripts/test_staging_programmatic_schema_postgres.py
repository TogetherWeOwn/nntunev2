import os
from pathlib import Path
import unittest

import apply_migration as migrator
import staging_programmatic_ingest_schema as programmatic
from staging_trial_schema import BASELINE, install
from test_apply_migration_postgres import run_psql
from test_ingest_session_migration_postgres import SEED, scratch_database


ROOT = Path(__file__).resolve().parents[2]
MANIFEST = ROOT / "migrations/manifest.toml"
DATABASE = programmatic.PRODUCTION_DATABASE
READER, WRITER = "nntune_ingest_session_auth_production", "nntune_ingest_session_writer_production"
FULFILMENT = "nntune_fulfilment_ingest_production"
TABLES = "'public.ingest_session_part_checksums'::regclass, 'public.ingest_session_completion_claims'::regclass"
SHAPE = f"""
    SELECT jsonb_build_object(
        'columns', (SELECT jsonb_agg(jsonb_build_array(a.attrelid::regclass::text, a.attname,
                        format_type(a.atttypid, a.atttypmod), a.attcollation::regcollation::text, a.attnotnull,
                        pg_get_expr(d.adbin, d.adrelid), a.attacl::text) ORDER BY a.attrelid, a.attnum)
                    FROM pg_attribute a LEFT JOIN pg_attrdef d ON (d.adrelid, d.adnum) = (a.attrelid, a.attnum)
                    WHERE a.attrelid IN ({TABLES}) AND a.attnum > 0 AND NOT a.attisdropped),
        'constraints', (SELECT jsonb_agg(jsonb_build_array(conname, pg_get_constraintdef(oid))
                                         ORDER BY conname) FROM pg_constraint WHERE conrelid IN ({TABLES})),
        'tables', (SELECT jsonb_agg(jsonb_build_array(oid::regclass::text, relacl::text) ORDER BY oid)
                   FROM pg_class WHERE oid IN ({TABLES})));
"""
ROWS = """
    SELECT jsonb_build_object(
        'users', (SELECT jsonb_agg(to_jsonb(u) ORDER BY u.id) FROM public.users u),
        'libraries', (SELECT jsonb_agg(to_jsonb(l) ORDER BY l.id) FROM public.storage_library_namespaces l),
        'migrations', (SELECT jsonb_agg(to_jsonb(m) ORDER BY m.file) FROM public.schema_migrations m),
        'reservations', (SELECT jsonb_agg(to_jsonb(r) ORDER BY r.id) FROM public.ingest_session_reservations r),
        'parts', (SELECT jsonb_agg(to_jsonb(p) - 'etag' ORDER BY p.session_id, p.part_number)
                  FROM public.ingest_session_part_checksums p),
        'claims', (SELECT jsonb_agg(to_jsonb(c) ORDER BY c.session_id) FROM public.ingest_session_completion_claims c));
"""
POPULATE = SEED + """
    INSERT INTO public.users (id, email, created_at) VALUES ('bystander', 'bystander@example.invalid', 12);
    INSERT INTO public.ingest_session_reservations
        (id, library_id, principal_id, idempotency_key, fingerprint, absolute_deadline, idle_deadline)
    VALUES ('40000000-0000-4000-8000-000000000001', '20000000-0000-4000-8000-000000000001', 'upload-owner',
            'mf-0123456789abcdef0123456789abcdef-1', decode(repeat('11', 32), 'hex'),
            now() + interval '24 hours', now() + interval '60 minutes');
    INSERT INTO public.ingest_session_part_checksums VALUES
        ('40000000-0000-4000-8000-000000000001', 1, decode(repeat('22', 32), 'hex')),
        ('40000000-0000-4000-8000-000000000001', 2, decode(repeat('33', 32), 'hex'));
    INSERT INTO public.ingest_session_completion_claims (session_id, request_sha256, map_id)
    VALUES ('40000000-0000-4000-8000-000000000001', decode(repeat('44', 32), 'hex'),
            '70000000-0000-4000-8000-000000000001');
"""
RECEIPT = "SELECT obj_description('public.ingest_session_completion_claims'::regclass, 'pg_class');"
HAS_ETAG = "SELECT count(*) FROM pg_attribute WHERE attrelid = 'public.ingest_session_part_checksums'::regclass " \
       "AND attname = 'etag' AND NOT attisdropped;"


def pre_etag_bundle():
    """The last pre-etag bundle's effect: these sources without the etag column and its grant, then its receipt."""
    part, completion, grants = (migrator.transaction_body((ROOT / name).read_text())
                                for name in programmatic.SOURCES[1:])
    lines = part.splitlines(keepends=True)
    at = next(i for i, line in enumerate(lines) if line.lstrip().startswith("etag TEXT"))
    part = "".join(lines[:at - 1] + lines[at + 1:])
    grants = grants.replace("GRANT SELECT, INSERT, UPDATE (etag) ON public.ingest_session_part_checksums",
                            "GRANT SELECT, INSERT ON public.ingest_session_part_checksums")
    body = programmatic.ROLE.sub(lambda role: role.group(0) + "_production", part + completion + grants)
    return f"BEGIN;\n{body}\nCOMMENT ON TABLE public.ingest_session_completion_claims IS " \
           f"'programmatic-ingest {programmatic.PRE_ETAG[-1]}';\nCOMMIT;\n"


class ProgrammaticSchemaTests(unittest.TestCase):
    def baseline(self, db):
        migrator.psql(db, migrator.ddl_sql(DATABASE), single_transaction=True)
        for entry in migrator.load_manifest(MANIFEST):
            if entry["target"] != "app":
                continue
            sql, *_ = migrator.compose(MANIFEST.parent / entry["file"], MANIFEST, "fixture", expect_database=DATABASE)
            migrator.psql(db, sql, single_transaction=True)
            if entry["file"] == BASELINE:
                return int(run_psql(db, f"SELECT oid FROM pg_database WHERE datname = '{DATABASE}';"))
        self.fail("the programmatic ingest baseline was not applied")

    def apply(self, db, oid):
        sql, digest = programmatic.compose(ROOT, ROOT, database=DATABASE, production_oid=oid)
        return install(db, sql), digest

    def refused(self, db, oid):
        before = (run_psql(db, SHAPE), run_psql(db, ROWS), run_psql(db, RECEIPT))
        with self.assertRaises(migrator.ApplyError):
            self.apply(db, oid)
        self.assertEqual((run_psql(db, SHAPE), run_psql(db, ROWS), run_psql(db, RECEIPT)), before)

    def test_fresh_install_and_pre_etag_upgrade_end_in_one_shape(self):
        with scratch_database(ENV, DATABASE) as db:
            outcome, digest = self.apply(db, self.baseline(db))
            self.assertEqual(outcome, "installed")
            fresh = run_psql(db, SHAPE)
        self.assertIn("etag", fresh)

        with scratch_database(ENV, DATABASE) as db:
            oid = self.baseline(db)
            run_psql(db, pre_etag_bundle() + POPULATE)
            old_shape, rows = run_psql(db, SHAPE), run_psql(db, ROWS)
            self.assertEqual(run_psql(db, HAS_ETAG), "0")

            # A failure inside the upgrade leaves the pre-etag schema, its receipt and every row as they were.
            run_psql(db, """
                CREATE FUNCTION public.fail_upgrade() RETURNS event_trigger LANGUAGE plpgsql AS $$
                BEGIN RAISE EXCEPTION 'fixture refused the upgrade'; END $$;
                CREATE EVENT TRIGGER fail_upgrade ON ddl_command_start WHEN TAG IN ('ALTER TABLE')
                    EXECUTE FUNCTION public.fail_upgrade();
            """)
            self.refused(db, oid)
            run_psql(db, "DROP EVENT TRIGGER fail_upgrade; DROP FUNCTION public.fail_upgrade();")

            # The retry upgrades in place, and repeating it changes nothing.
            self.assertEqual(self.apply(db, oid), ("installed", digest))
            self.assertEqual(run_psql(db, RECEIPT), f"programmatic-ingest {digest}")
            self.assertEqual((run_psql(db, SHAPE), run_psql(db, ROWS)), (fresh, rows))
            self.assertEqual(self.apply(db, oid), ("already installed", digest))
            self.assertEqual((run_psql(db, SHAPE), run_psql(db, ROWS)), (fresh, rows))

            # The writer records a stored part's etag; inserts that name only the old columns still work.
            self.assertEqual(run_psql(db, f"""
                SET ROLE {WRITER};
                UPDATE public.ingest_session_part_checksums SET etag = '"fixture-etag"' WHERE part_number = 1;
                INSERT INTO public.ingest_session_part_checksums (session_id, part_number, ciphertext_sha256)
                VALUES ('40000000-0000-4000-8000-000000000001', 3, decode(repeat('55', 32), 'hex'));
                RESET ROLE;
                SELECT count(etag) FROM public.ingest_session_part_checksums;
            """), "1")
            run_psql(db, "DELETE FROM public.ingest_session_part_checksums WHERE part_number = 3;")

            # Rolled back by hand, the database is the pre-etag schema again, and the upgrade applies once more.
            run_psql(db, f"""BEGIN;
                REVOKE UPDATE (etag) ON public.ingest_session_part_checksums FROM {WRITER};
                ALTER TABLE public.ingest_session_part_checksums DROP COLUMN etag;
                COMMENT ON TABLE public.ingest_session_completion_claims IS
                    'programmatic-ingest {programmatic.PRE_ETAG[0]}';
                COMMIT;""")
            self.assertEqual((run_psql(db, SHAPE), run_psql(db, ROWS)), (old_shape, rows))
            self.assertEqual(self.apply(db, oid), ("installed", digest))
            self.assertEqual((run_psql(db, SHAPE), run_psql(db, ROWS)), (fresh, rows))

            # Only a known pre-etag receipt is upgraded.
            run_psql(db, "COMMENT ON TABLE public.ingest_session_completion_claims IS 'programmatic-ingest other';")
            self.refused(db, oid)

    def test_app_migration_0109_first_then_the_overlay_upgrade(self):
        with scratch_database(ENV, DATABASE) as db:
            self.apply(db, self.baseline(db))
            fresh = run_psql(db, SHAPE)
        with scratch_database(ENV, DATABASE) as db:
            oid = self.baseline(db)
            run_psql(db, pre_etag_bundle() + POPULATE)
            rows = run_psql(db, ROWS)
            receipt = (MANIFEST.parent / "0109_ingest_part_receipt.sql").read_text()
            run_psql(db, receipt + receipt)
            self.assertEqual(run_psql(db, HAS_ETAG), "1")
            self.assertEqual(self.apply(db, oid)[0], "installed")
            self.assertEqual((run_psql(db, SHAPE), run_psql(db, ROWS)), (fresh, rows))

    def test_0109_lets_the_fulfilment_writer_record_a_receipt_before_the_grants_step(self):
        run_psql(ENV, f"CREATE ROLE {FULFILMENT} LOGIN NOINHERIT;")
        try:
            with scratch_database(ENV, DATABASE) as db:
                self.baseline(db)
                run_psql(db, pre_etag_bundle() + POPULATE)
                run_psql(db, f"GRANT SELECT, INSERT ON public.ingest_session_part_checksums TO {FULFILMENT};")
                run_psql(db, (MANIFEST.parent / "0109_ingest_part_receipt.sql").read_text())
                self.assertEqual(run_psql(db, f"""
                    SET ROLE {FULFILMENT};
                    UPDATE public.ingest_session_part_checksums SET etag = '"fixture-etag"' WHERE part_number = 1;
                    SELECT count(etag) FROM public.ingest_session_part_checksums;
                """), "1")
        finally:
            run_psql(ENV, f"DROP ROLE {FULFILMENT};")


if __name__ == "__main__":
    if os.environ.get("GITHUB_ACTIONS") != "true" or os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted":
        raise SystemExit("requires the disposable GitHub-hosted PostgreSQL service")
    ENV = {
        "PATH": os.environ["PATH"], "PGHOSTADDR": "127.0.0.1", "PGPORT": os.environ.get("PGPORT", "5432"),
        "PGDATABASE": "nntune_ci", "PGUSER": "postgres", "PGPASSWORD": "ci-throwaway",
        "PGSSLMODE": "disable", "PGCONNECT_TIMEOUT": "5",
    }
    roles = (READER, WRITER)
    run_psql(ENV, "BEGIN;" + "".join(f"CREATE ROLE {role} LOGIN NOINHERIT;" for role in roles) + "COMMIT;")
    try:
        result = unittest.TextTestRunner(verbosity=2).run(
            unittest.defaultTestLoader.loadTestsFromTestCase(ProgrammaticSchemaTests))
    finally:
        run_psql(ENV, "DROP ROLE " + ", ".join(roles) + ";")
    raise SystemExit(not result.wasSuccessful())
