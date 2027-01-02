#!/usr/bin/env python3
import hashlib
import os
import pathlib
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import apply_migration
import apply_migration_runtime_cases as runtime_cases


class MirrorPinTests(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.root = pathlib.Path(self.dir.name)
        self.manifest = self.root / "manifest.toml"
        self.original = runtime_cases.REAL_MANIFEST.read_text(encoding="utf-8")
        self.manifest.write_text(self.original, encoding="utf-8")
        for name, _sha in runtime_cases.MIRROR_FILES:
            source = runtime_cases.REAL_MANIFEST.parent / name
            (self.root / name).write_bytes(source.read_bytes())

    def test_real_manifest_passes(self):
        runtime_cases.assert_frozen_mirror(self.manifest)

    def test_mirror_entry_drift_refuses(self):
        for name, sha in runtime_cases.MIRROR_FILES:
            for field, before, after in (
                    ("file", name, f"{name[:5]}renamed_mirror.sql"),
                    ("sha256", sha, "0" * 64),
                    ("target", "mirror", "app")):
                with self.subTest(file=name, field=field):
                    blocks = self.original.split("[[migration]]")
                    index = next(i for i, block in enumerate(blocks)
                                 if f'file = "{name}"' in block)
                    blocks[index] = blocks[index].replace(
                        f'{field} = "{before}"', f'{field} = "{after}"', 1)
                    self.manifest.write_text(
                        "[[migration]]".join(blocks), encoding="utf-8")
                    with self.assertRaisesRegex(AssertionError, "mirror manifest entries changed"):
                        runtime_cases.assert_frozen_mirror(self.manifest)

    def test_mirror_order_drift_refuses(self):
        blocks = self.original.split("[[migration]]")
        indices = [i for i, block in enumerate(blocks) if 'target = "mirror"' in block]
        for left, right in zip(indices, indices[1:]):
            with self.subTest(left=left, right=right):
                reordered = blocks.copy()
                reordered[left], reordered[right] = reordered[right], reordered[left]
                self.manifest.write_text(
                    "[[migration]]".join(reordered), encoding="utf-8")
                with self.assertRaisesRegex(apply_migration.ApplyError, "strictly increasing"):
                    apply_migration.load_manifest(self.manifest)

    def test_mirror_file_byte_drift_refuses(self):
        for name, _sha in runtime_cases.MIRROR_FILES:
            with self.subTest(file=name):
                path = self.root / name
                original = path.read_bytes()
                path.write_bytes(original + b"\n-- changed fixture bytes\n")
                try:
                    with self.assertRaisesRegex(AssertionError, f"{name} bytes changed"):
                        runtime_cases.assert_frozen_mirror(self.manifest)
                finally:
                    path.write_bytes(original)


class ComposeTests(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.dir.name)

    def tearDown(self):
        self.dir.cleanup()

    def fixture(self, name="0002_alpha.sql", body="CREATE TABLE t (id int);\n",
                alias=None, sha_override=None):
        (self.root / name).write_text(body, encoding="utf-8")
        sha = sha_override or hashlib.sha256(body.encode()).hexdigest()
        alias_line = ""
        if alias:
            alias_name, alias_body = alias
            alias_sha = hashlib.sha256(alias_body.encode()).hexdigest()
            alias_line = f'renamed_from = [{{ file = "{alias_name}", sha256 = "{alias_sha}" }}]\n'
        (self.root / "manifest.toml").write_text(
            f'[[migration]]\nfile = "{name}"\ntarget = "app"\n'
            f'sha256 = "{sha}"\n{alias_line}', encoding="utf-8")

    def compose(self, name="0002_alpha.sql", *, expect_database: str = "nntune_apply_test", record_only: bool = False):
        return apply_migration.compose(
            self.root / name, self.root / "manifest.toml", "operator (test)",
            expect_database=expect_database, record_only=record_only)

    def test_compose_refuses_symlinked_sql(self):
        self.fixture()
        path = self.root / "0002_alpha.sql"
        original = path.rename(self.root / "original.sql")
        path.symlink_to(original)
        with self.assertRaises(apply_migration.ApplyError):
            self.compose()

    def test_compose_refuses_sql_above_the_blob_bound(self):
        self.fixture()
        with mock.patch.object(apply_migration.migration_history, "MAX_BLOB", 1):
            with self.assertRaisesRegex(apply_migration.ApplyError, "bound exceeded"):
                self.compose()

    def test_apply_rejects_out_of_order_prerequisites(self):
        self.write_manifest([
            ("0002_alpha.sql", "app", "SELECT 2;\n", []),
            ("0001_first.sql", "app", "SELECT 1;\n", []),
        ])
        with self.assertRaisesRegex(apply_migration.ApplyError, "strictly increasing"):
            self.compose()

    def test_malformed_connection_options_raise_redacted_apply_error(self):
        base = "postgresql://u:fixture-password@localhost"
        for suffix in (":invalid/app", "/app?sslrootcert=", "/app?sslmode=require&sslmode="):
            with self.subTest(suffix=suffix):
                with self.assertRaises(apply_migration.ApplyError) as error:
                    apply_migration.connection_env(base + suffix)
                self.assertNotIn("fixture-password", str(error.exception))

    def test_runner_infrastructure_uses_catalog_namespace(self):
        self.fixture()
        ddl = apply_migration.ddl_sql("nntune_apply_test")
        for name in ("now", "aclexplode", "format", "pg_get_userbyid"):
            with self.subTest(routine=name):
                self.assertIn(f"pg_catalog.{name}(", ddl)
                self.assertNotRegex(ddl, rf"(?<![\w.]){name}\s*\(")
        for name in ("pg_class", "pg_namespace", "pg_attribute"):
            with self.subTest(catalog=name):
                self.assertIn(f"pg_catalog.{name}", ddl)
                self.assertNotRegex(ddl, rf"(?:FROM|JOIN)\s+{name}\b")
        for record_only in (False, True):
            sql, *_ = self.compose(record_only=record_only)
            for label, statement in (("A", ddl), ("B", sql)):
                with self.subTest(path=label, record_only=record_only):
                    for name in ("current_database", "pg_advisory_xact_lock"):
                        self.assertIn(f"pg_catalog.{name}(", statement)
                        self.assertNotRegex(statement, rf"(?<![\w.]){name}\s*\(")
            self.assertIn("pg_catalog.now()", sql)

    def test_runner_types_and_comparisons_use_catalog_namespace(self):
        ddl = apply_migration.ddl_sql("nntune_apply_test")
        self.assertIn("file       pg_catalog.text PRIMARY KEY", ddl)
        self.assertIn("applied_at pg_catalog.timestamptz", ddl)
        self.assertIn("grant_row pg_catalog.record", ddl)
        self.assertIn("sha256 OPERATOR(pg_catalog.~)", ddl)
        self.assertIn("a.grantee OPERATOR(pg_catalog.<>) c.relowner", ddl)
        self.assertIn("t.attnum OPERATOR(pg_catalog.>) 0", ddl)
        self.assertIn("a.privilege_type OPERATOR(pg_catalog.=) ANY", ddl)
        self.assertIn("OPERATOR(pg_catalog.||)", ddl)
        identity = [("0002_alpha.sql", "a" * 64), ("0001_old.sql", "a" * 64)]
        sql = apply_migration.guard_sql(identity, "nntune_apply_test", [identity], known=identity)
        self.assertIn("pg_catalog.current_database() OPERATOR(pg_catalog.<>)", sql)
        self.assertEqual(sql.count("sha256 OPERATOR(pg_catalog.=)"), 14)
        self.assertEqual(sql.count("file OPERATOR(pg_catalog.=)"), 18)
        self.assertIn("SELECT pg_catalog.count(*)", sql)
        self.assertNotIn(" IN (", sql)
        self.assertIn("::pg_catalog.timestamptz", apply_migration.insert_sql(
            "0002_alpha.sql", "a" * 64, "test", applied_at="2026-11-03T00:00:00Z"))

    def test_sha_mismatch_refuses(self):
        self.fixture(sha_override="0" * 64)
        with self.assertRaises(apply_migration.ApplyError):
            self.compose()

    def test_unlisted_file_refuses(self):
        self.fixture()
        (self.root / "0007_stray.sql").write_text("SELECT 1;\n")
        with self.assertRaises(apply_migration.ApplyError):
            self.compose("0007_stray.sql")

    def test_renamed_from_alias_applies_under_original_name(self):
        body = "CREATE TABLE t (id int);\n"
        self.fixture(alias=("0001_alpha_old.sql", body))
        (self.root / "0001_alpha_old.sql").write_text(body, encoding="utf-8")
        sql, filename, _, _ = self.compose("0001_alpha_old.sql")
        self.assertEqual(filename, "0001_alpha_old.sql")
        self.assertIn("VALUES (\n    '0001_alpha_old.sql',", sql)
        self.assertIn("'0002_alpha.sql'", sql)

    def test_safe_outer_envelope_preserves_original_receipt(self):
        interior = ("\nCREATE TABLE t (note text);\n"
                    "INSERT INTO t VALUES ('keep   repeated  whitespace; COMMIT;');\n"
                    "/* keep  comment  spacing */\n")
        body = "/* outer */ BEGIN;" + interior + "COMMIT; -- end\n"
        self.fixture(body=body)
        sql, _, sha, _ = self.compose()
        self.assertEqual(sha, hashlib.sha256(body.encode()).hexdigest())
        self.assertEqual(apply_migration.transaction_body(body),
                         "/* outer */ " + interior + " -- end\n")
        self.assertIn(interior, sql)
        self.assertNotIn("/* outer */ BEGIN;", sql)
        self.assertNotIn("COMMIT; -- end", sql)
        self.assertIn(f"'{sha}'", sql)
        sql, *_ = self.compose(record_only=True)
        self.assertNotIn("CREATE TABLE t", sql)

    def test_unsafe_or_unsupported_envelopes_refuse_even_record_only(self):
        bodies = (
            "COMMIT; SELECT 1;", "BEGIN; SELECT 1;", "SELECT 1; COMMIT;",
            "BEGIN; BEGIN; SELECT 1; COMMIT; COMMIT;",
            "BEGIN; SELECT 1; COMMIT; SELECT 2;",
            "BEGIN; SELECT 1; COMMIT; BEGIN; SELECT 2; COMMIT;",
            "START TRANSACTION; SELECT 1; COMMIT;",
            "BEGIN WORK; SELECT 1; COMMIT;",
            "BEGIN; SELECT 1; END;", "BEGIN; SELECT 1; ABORT;",
            "BEGIN; SELECT 1; COMMIT AND CHAIN;",
            "BEGIN; SAVEPOINT s; SELECT 1; COMMIT;",
            "BEGIN; RELEASE SAVEPOINT s; COMMIT;",
            "BEGIN; ROLLBACK TO SAVEPOINT s; COMMIT;",
            "PREPARE TRANSACTION 'x';", "COMMIT PREPARED 'x';",
            "SET TRANSACTION READ ONLY;", "SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY;",
            "SELECT 1 \\gexec", "SELECT 1; \\q", "\\i other.sql",
            "SELECT 'unterminated", 'SELECT "unterminated',
            "DO $body$ BEGIN NULL; END;", "SELECT 1; /* unterminated",
            "SELECT 1; /* nested /* comment */", "SELECT 1",
            "SET standard_conforming_strings = off; SELECT 1;",
            "RESET ALL;", "DISCARD ALL;", "COPY t FROM STDIN;\n1\n\\.\n",
            "SELECT U&'unsupported';", "SELECT 1;\x00COMMIT;",
            "BEGIN; SELECT 1; -- comment\rCOMMIT; SELECT 2;",
            "SELECT E'one'\n'continued';",
            "CREATE FUNCTION f() RETURNS int LANGUAGE SQL BEGIN ATOMIC SELECT 1; END;",
            "SELECT unquoted_é;", "SELECT \U0001f642E'unsupported';",
            "BEGIN ; SELECT 1; COMMIT;",
        )
        for body in bodies:
            for record_only in (False, True):
                with self.subTest(body=body, record_only=record_only):
                    self.fixture(body=body)
                    with self.assertRaises(apply_migration.ApplyError):
                        self.compose(record_only=record_only)

    def test_lexical_contexts_do_not_create_boundaries(self):
        bodies = (
            'BEGIN; CREATE TABLE "COMMIT;" ("BEGIN" text); COMMIT;',
            "BEGIN; SELECT 'COMMIT; BEGIN; \\q', 'it''s ROLLBACK;'; COMMIT;",
            "BEGIN; SELECT E'it\\'s COMMIT; \\\\q'; COMMIT;",
            "/* nested /* COMMIT; */ BEGIN; */ BEGIN; SELECT 1; COMMIT;",
            "BEGIN; DO $tag$ BEGIN PERFORM 'COMMIT;'; END $tag$; COMMIT;",
            "-- COMMIT;\nBEGIN /* opening */; SELECT 1; COMMIT /* closing */; -- BEGIN;",
            'SELECT "BEGIN", "COMMIT", "ROLLBACK" FROM "START TRANSACTION";',
        )
        for body in bodies:
            with self.subTest(body=body):
                self.fixture(body=body)
                self.compose()

    def test_frozen_mirror_files_compose_without_changing_bytes(self):
        root = pathlib.Path(__file__).resolve().parents[2]
        entries = apply_migration.load_manifest(root / "migrations/manifest.toml")
        for entry in entries:
            if entry["target"] != "mirror":
                continue
            path = root / "migrations" / entry["file"]
            before = path.read_bytes()
            with self.subTest(file=entry["file"]):
                _, _, sha, target = apply_migration.compose(
                    path, root / "migrations/manifest.toml", "test",
                    expect_database="nntune_apply_test")
                self.assertEqual((sha, target), (entry["sha256"], "mirror"))
                self.assertEqual(path.read_bytes(), before)

    def test_controlled_child_options_replace_hostile_caller_options(self):
        from unittest.mock import patch
        with patch.dict(os.environ, {"PGOPTIONS": "-c search_path=hostile -c standard_conforming_strings=off"}):
            child = apply_migration.connection_env("postgresql://u:p@localhost/app")
        self.assertIn("search_path=public,pg_catalog", child["PGOPTIONS"])
        self.assertNotIn("hostile", child["PGOPTIONS"])
        self.assertIn("standard_conforming_strings=on", child["PGOPTIONS"])
        self.assertIn("statement_timeout=", child["PGOPTIONS"])
        self.assertIn("lock_timeout=", child["PGOPTIONS"])
        import subprocess
        done = subprocess.CompletedProcess(["psql"], 0, stdout="", stderr="")
        with patch.object(apply_migration.subprocess, "run", return_value=done) as run:
            apply_migration.psql({"PGOPTIONS": "-c search_path=hostile"}, "SELECT 1;")
        self.assertEqual(run.call_args.kwargs["env"]["PGOPTIONS"], apply_migration.SESSION_OPTIONS)

    def test_timeout_error_is_redacted_and_requires_reconciliation(self):
        from unittest.mock import patch
        import subprocess
        with patch.object(apply_migration.subprocess, "run", side_effect=
                          subprocess.TimeoutExpired("secret-url", 120, stderr="secret-password")):
            with self.assertRaisesRegex(apply_migration.ApplyError, "reconcile") as caught:
                apply_migration.psql({}, "SELECT 1;", single_transaction=True)
        self.assertNotIn("secret", str(caught.exception))

    def test_nonzero_exit_guidance_is_useful_and_redacted(self):
        from unittest.mock import patch
        import subprocess
        private = "private-password private-db-statement private-server-address"
        result = subprocess.CompletedProcess(["psql"], 3, stdout=private, stderr=private)
        with patch.object(apply_migration.subprocess, "run", return_value=result):
            with self.assertRaises(apply_migration.ApplyError) as caught:
                apply_migration.psql({}, "SELECT 1;", single_transaction=True)
        message = str(caught.exception)
        self.assertIn("exit code 3", message)
        self.assertIn("server-side timeout", message)
        self.assertIn("redacted", message)
        self.assertIn("reconcile", message)
        self.assertNotIn("see the operator-side psql output", message)
        self.assertNotIn("private-", message)

    def test_applied_by_is_quoted(self):
        self.assertEqual(apply_migration.quote_literal("o'brien"), "'o''brien'")
        with self.assertRaises(apply_migration.ApplyError):
            apply_migration.quote_literal("bad\nvalue")

    def test_connection_env_requires_verified_tls_off_localhost(self):
        with self.assertRaises(apply_migration.ApplyError):
            apply_migration.connection_env("postgresql://u:p@db.example.test/app")
        child = apply_migration.connection_env(
            "postgresql://u:p@db.example.test/app?sslmode=verify-full")
        self.assertEqual(child["PGPASSWORD"], "p")
        self.assertNotIn("DATABASE_URL", child)
        apply_migration.connection_env("postgresql://u:p@localhost/app")

    def test_expect_database_is_required_and_plain(self):
        self.fixture()
        with self.assertRaises(TypeError):
            apply_migration.compose(
                self.root / "0002_alpha.sql", self.root / "manifest.toml", "op")
        for bad in ("", "db; DROP TABLE t", "db-name", "db name"):
            with self.assertRaises(apply_migration.ApplyError):
                self.compose(expect_database=bad)

    def test_guard_requires_earlier_same_target_entries(self):
        bodies = {
            "0001_mirror_first.sql": ("mirror", "CREATE TABLE m1 (id int);\n"),
            "0002_alpha.sql": ("app", "CREATE TABLE a (id int);\n"),
            "0003_beta.sql": ("app", "CREATE TABLE b (id int);\n"),
        }
        manifest = ""
        for name, (target, body) in bodies.items():
            (self.root / name).write_text(body, encoding="utf-8")
            sha = hashlib.sha256(body.encode()).hexdigest()
            manifest += (f'[[migration]]\nfile = "{name}"\ntarget = "{target}"\n'
                         f'sha256 = "{sha}"\n')
        (self.root / "manifest.toml").write_text(manifest, encoding="utf-8")
        sql, *_ = self.compose("0003_beta.sql")
        self.assertEqual(sql.count(apply_migration.MISSING_PRIOR), 1)
        self.assertIn("'0002_alpha.sql'", sql)
        sql, *_ = self.compose("0002_alpha.sql")
        self.assertNotIn(apply_migration.MISSING_PRIOR, sql)

    def write_manifest(self, entries):
        manifest = ""
        for name, target, body, aliases, *rest in entries:
            (self.root / name).write_text(body, encoding="utf-8")
            sha = hashlib.sha256(body.encode()).hexdigest()
            alias_toml = ", ".join(
                f'{{ file = "{a}", sha256 = "{sha}" }}' for a in aliases)
            manifest += (f'[[migration]]\nfile = "{name}"\ntarget = "{target}"\n'
                         f'sha256 = "{sha}"\n')
            if aliases:
                manifest += f"renamed_from = [{alias_toml}]\n"
            for old, new in (rest[0] if rest else []):
                manifest += ("[[migration.source_rename_history]]\n"
                             f'parent = "{"a" * 40}"\ncommit = "{"b" * 40}"\n'
                             f'old_path = "migrations/{old}"\n'
                             f'new_path = "migrations/{new}"\n'
                             f'old_sha256 = "{"c" * 64}"\nnew_sha256 = "{"d" * 64}"\n')
        (self.root / "manifest.toml").write_text(manifest, encoding="utf-8")

    def test_manifest_validation_is_strict_for_every_entry(self):
        body = "CREATE TABLE t (id int);\n"
        good = ("0001_mirror.sql", "mirror", "SELECT 1;\n", [])
        for label, bad in {
            "bad target": ("0002_alpha.sql", "web", body, []),
            "bad name": ("alpha.sql", "app", body, []),
            "duplicate name": ("0001_mirror.sql", "app", body, []),
            "alias equals current": ("0002_alpha.sql", "app", body, ["0002_alpha.sql"]),
            "alias collides with other entry": ("0002_alpha.sql", "app", body,
                                                ["0001_mirror.sql"]),
        }.items():
            with self.subTest(label):
                self.write_manifest([good, bad])
                (self.root / "0002_alpha.sql").write_text(body, encoding="utf-8")
                with self.assertRaises(apply_migration.ApplyError):
                    self.compose("0002_alpha.sql")

    def test_manifest_alias_must_be_byte_equal_and_hex(self):
        body = "CREATE TABLE t (id int);\n"
        self.write_manifest([("0002_alpha.sql", "app", body, ["0001_old.sql"])])
        text = (self.root / "manifest.toml").read_text()
        sha = hashlib.sha256(body.encode()).hexdigest()
        for label, bad_sha in (("different bytes", "0" * 64),
                               ("uppercase", sha.upper()), ("short", sha[:10])):
            with self.subTest(label):
                (self.root / "manifest.toml").write_text(
                    text.replace(f'file = "0001_old.sql", sha256 = "{sha}"',
                                 f'file = "0001_old.sql", sha256 = "{bad_sha}"'))
                with self.assertRaises(apply_migration.ApplyError):
                    self.compose("0002_alpha.sql")
        self.write_manifest([("0001_m.sql", "mirror", body, ["0001_m.sql"]),
                             ("0002_alpha.sql", "app", body, [])])
        with self.assertRaises(apply_migration.ApplyError):
            self.compose("0002_alpha.sql")

    def test_invalid_history_refuses(self):
        self.write_manifest([("0002_alpha.sql", "app", "SELECT 1;\n", [],
                              [("0001_x.sql", "../etc.sql")])])
        with self.assertRaises(apply_migration.ApplyError):
            self.compose("0002_alpha.sql")

    def deny_list(self, sql):
        deny = sql[sql.index("WHERE (file OPERATOR(pg_catalog.=)"):]
        return deny[:deny.index("\n                 AND NOT")]

    def test_main_refuses_url_database_mismatch_before_connecting(self):
        self.fixture()
        old = os.environ.get("DATABASE_URL")
        os.environ["DATABASE_URL"] = "postgresql://u:p@localhost/other_db"
        try:
            code = apply_migration.main([
                "--file", str(self.root / "0002_alpha.sql"),
                "--manifest", str(self.root / "manifest.toml"),
                "--applied-by", "operator (test)",
                "--expect-database", "nntune_apply_test",
            ])
        finally:
            if old is None:
                del os.environ["DATABASE_URL"]
            else:
                os.environ["DATABASE_URL"] = old
        self.assertEqual(code, 1)

    def test_connection_env_sslrootcert_must_be_system(self):
        base = "postgresql://u:p@db.example.test/app?sslmode=verify-full"
        child = apply_migration.connection_env(base + "&sslrootcert=system")
        self.assertEqual(child["PGSSLROOTCERT"],
                         "/etc/ssl/certs/ca-certificates.crt")
        for bad in ("&sslrootcert=/tmp/attacker-ca.pem",
                    "&sslrootcert=system&sslrootcert=system",
                    "&sslcert=/tmp/client.pem"):
            with self.assertRaises(apply_migration.ApplyError):
                apply_migration.connection_env(base + bad)


class PsqlFailureClass(unittest.TestCase):
    def test_labels_come_from_a_fixed_list_and_never_echo_the_output(self):
        host = 'db.invalid'
        head = f'psql: error: connection to server at "{host}" (192.0.2.1), port 5432 failed: '
        for tail, label in (('FATAL:  sorry, too many clients already', 'connect-too-many-connections'),
                            ('FATAL:  something unlisted', 'connect-other'),
                            ('FATAL:  too many connections for role "r"', 'connect-too-many-connections'),
                            ('FATAL:  remaining connection slots are reserved', 'connect-too-many-connections'),
                            ('Connection refused', 'connect-refused'), ('timeout expired', 'connect-timeout'),
                            ('FATAL:  password authentication failed for user "r"', 'connect-auth'),
                            ('FATAL:  the database system is starting up', 'connect-unavailable'),
                            ('SSL error: certificate verify failed', 'connect-tls')):
            with self.subTest(tail=tail):
                self.assertEqual(apply_migration.psql_failure_class(head + tail), label)
        # The head echoes the host, so a host named like a needle cannot change the class; a bad name has no head.
        sslish = 'psql: error: connection to server at "db.ssl.invalid" (192.0.2.1), port 5432 failed: '
        self.assertEqual(apply_migration.psql_failure_class(sslish + 'FATAL:  the database system is starting up'), 'connect-unavailable')
        self.assertEqual(apply_migration.psql_failure_class(
            'psql: error: could not translate host name "db.invalid" to address: Name or service not known'), 'connect-dns')
        self.assertEqual(apply_migration.psql_failure_class('psql: error: server closed the connection unexpectedly'), 'connection-lost')
        self.assertEqual(apply_migration.psql_failure_class('ERROR:  relation "x" does not exist'), 'sql-error')
        with mock.patch.object(apply_migration.subprocess, 'run', return_value=mock.Mock(
                returncode=2, stderr=head + 'Connection refused', stdout='')):
            with self.assertRaises(apply_migration.ApplyError) as caught:
                apply_migration.psql({}, 'SELECT 1')
        self.assertEqual(caught.exception.reason, 'connect-refused')
        self.assertNotIn(host, str(caught.exception))


if __name__ == "__main__":
    unittest.main()
