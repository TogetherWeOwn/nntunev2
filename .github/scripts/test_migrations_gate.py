from collections.abc import Callable, Iterable, Sequence
import hashlib
import os
import pathlib
import shutil
import subprocess
import tempfile
import unittest


import migration_rollback_safe
import migration_sql_lint


REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
GATE_SCRIPT = ".github/scripts/migrations_gate.py"


class MigrationsGateTestCase(unittest.TestCase):
    def setUp(self):
        self.temp_dir = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.temp_dir.name)
        self.migrations = self.root / "migrations"
        self.migrations.mkdir()

    def tearDown(self):
        self.temp_dir.cleanup()

    def write_migration(self, name: str, content: str = "-- migration\n") -> pathlib.Path:
        path = self.migrations / name
        path.write_text(content, encoding="utf-8")
        return path

    def write_manifest(self, entries: Iterable[tuple[str, str, str]]) -> None:
        lines = []
        for filename, target, checksum in entries:
            lines.extend(
                [
                    "[[migration]]",
                    f'file = "{filename}"',
                    f'target = "{target}"',
                    f'sha256 = "{checksum}"',
                    "",
                ]
            )
        (self.migrations / "manifest.toml").write_text(
            "\n".join(lines), encoding="utf-8"
        )

    def manifest_entry(self, filename: str, target: str = "app") -> tuple[str, str, str]:
        content = (self.migrations / filename).read_bytes()
        return filename, target, hashlib.sha256(content).hexdigest()

    def run_gate(self, *args: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["python3", GATE_SCRIPT, "--root", str(self.root), *args],
            cwd=REPO_ROOT,
            text=True,
            capture_output=True,
            check=False,
        )

    def assert_violation(self, result: subprocess.CompletedProcess[str], code: str, filename: str) -> None:
        self.assertEqual(1, result.returncode, result.stdout + result.stderr)
        lines = result.stdout.splitlines()
        self.assertEqual(1, len(lines), result.stdout)
        self.assertTrue(
            lines[0].startswith(f"migrations-gate: {code}: {filename}: "),
            result.stdout,
        )

    def git(self, *args: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["git", *args],
            cwd=self.root,
            check=True,
            text=True,
            capture_output=True,
        )

    def init_git_base(self):
        self.git("init", "-q")
        self.git("config", "user.email", "migration-gate-test@example.invalid")
        self.git("config", "user.name", "Migration Gate Test")
        self.git("add", "migrations")
        self.git("commit", "-qm", "base migrations")
        return self.git("rev-parse", "HEAD").stdout.strip()


class TestMigrationViolations(MigrationsGateTestCase):
    def test_unlisted_sql_file_is_reported(self):
        self.write_migration("0001_first.sql")
        self.write_migration("0002_unlisted.sql")
        self.write_manifest([self.manifest_entry("0001_first.sql")])

        result = self.run_gate()

        self.assert_violation(result, "unlisted", "0002_unlisted.sql")
        self.assertIn(
            "migrations-gate: unlisted: 0002_unlisted.sql: "
            "SQL migration is missing from the manifest",
            result.stdout,
        )

    def test_missing_manifest_file_is_reported(self):
        self.write_manifest([("0001_missing.sql", "app", "0" * 64)])

        result = self.run_gate()

        self.assert_violation(result, "missing-file", "0001_missing.sql")
        self.assertIn(
            "migrations-gate: missing-file: 0001_missing.sql: "
            "manifest entry has no matching SQL file",
            result.stdout,
        )

    def test_new_app_table_needs_a_runtime_grant(self):
        self.write_migration("0084_settings.sql", "CREATE TABLE public.settings (id INT);\n")
        self.write_migration("0085_mirror.sql", "CREATE TABLE public.mirror_only (id INT);\n")
        self.write_manifest([
            self.manifest_entry("0084_settings.sql"),
            self.manifest_entry("0085_mirror.sql", target="mirror"),
        ])

        self.assert_violation(self.run_gate(), "runtime-grant", "0084_settings.sql")

        self.write_migration(
            "0086_settings_grant.sql",
            "GRANT SELECT, INSERT ON public.settings TO nntune_launch_runtime;\n",
        )
        self.write_manifest([
            self.manifest_entry("0084_settings.sql"),
            self.manifest_entry("0085_mirror.sql", target="mirror"),
            self.manifest_entry("0086_settings_grant.sql"),
        ])
        result = self.run_gate()
        self.assertEqual(0, result.returncode, result.stdout + result.stderr)

    def test_duplicate_number_is_reported(self):
        self.write_migration("0001_first.sql")
        self.write_migration("0001_second.sql")
        self.write_manifest(
            [
                self.manifest_entry("0001_first.sql"),
                self.manifest_entry("0001_second.sql"),
            ]
        )

        self.assert_violation(
            self.run_gate(), "duplicate-number", "0001_second.sql"
        )

    def test_duplicate_entry_is_reported_once(self):
        self.write_migration("0001_first.sql")
        entry = self.manifest_entry("0001_first.sql")
        self.write_manifest([entry, entry])

        result = self.run_gate()

        self.assert_violation(result, "duplicate-entry", "0001_first.sql")
        self.assertIn("migration is listed more than once", result.stdout)

    def test_unshaped_filename_is_out_of_order_not_missing(self):
        self.write_migration("notes.sql")
        self.write_manifest([self.manifest_entry("notes.sql")])

        result = self.run_gate()

        self.assert_violation(result, "out-of-order", "notes.sql")
        self.assertIn(
            "filename must start with a four-digit number", result.stdout
        )

    def test_manifest_order_must_increase_by_four_digit_prefix(self):
        self.write_migration("0001_first.sql")
        self.write_migration("0002_second.sql")
        self.write_manifest(
            [
                self.manifest_entry("0002_second.sql"),
                self.manifest_entry("0001_first.sql"),
            ]
        )

        self.assert_violation(self.run_gate(), "out-of-order", "0001_first.sql")

    def test_sha256_mismatch_is_reported(self):
        self.write_migration("0001_first.sql")
        self.write_manifest([("0001_first.sql", "app", "0" * 64)])

        result = self.run_gate()

        self.assert_violation(result, "checksum", "0001_first.sql")
        self.assertIn(
            "migrations-gate: checksum: 0001_first.sql: "
            "sha256 does not match the migration contents",
            result.stdout,
        )

    def test_symlinked_migration_is_reported(self):
        target = self.write_migration("0001_first.sql")
        self.write_manifest([self.manifest_entry("0001_first.sql")])
        (self.migrations / "0002_second.sql").symlink_to(target)

        result = self.run_gate()

        self.assert_violation(result, "symlink", "0002_second.sql")
        self.assertIn(
            "migrations-gate: symlink: 0002_second.sql: "
            "migration files must not be symlinks",
            result.stdout,
        )


class TestMigrationDrift(MigrationsGateTestCase):
    def test_edit_to_base_migration_is_reported(self):
        self.write_migration("0001_first.sql", "SELECT 1;\n")
        self.write_manifest([self.manifest_entry("0001_first.sql")])
        base_ref = self.init_git_base()

        self.write_migration("0001_first.sql", "SELECT 2;\n")
        self.write_manifest([self.manifest_entry("0001_first.sql")])

        self.assert_violation(
            self.run_gate("--base-ref", base_ref), "applied-edited", "0001_first.sql"
        )

    def test_deleted_base_migration_is_reported(self):
        self.write_migration("0001_first.sql")
        self.write_manifest([self.manifest_entry("0001_first.sql")])
        base_ref = self.init_git_base()

        (self.migrations / "0001_first.sql").unlink()
        self.write_manifest([])

        self.assert_violation(
            self.run_gate("--base-ref", base_ref), "applied-removed", "0001_first.sql"
        )

    def test_correctly_numbered_new_migration_passes(self):
        self.write_migration("0001_first.sql")
        self.write_manifest([self.manifest_entry("0001_first.sql")])
        base_ref = self.init_git_base()

        self.write_migration("0002_second.sql")
        self.write_manifest(
            [
                self.manifest_entry("0001_first.sql"),
                self.manifest_entry("0002_second.sql"),
            ]
        )

        result = self.run_gate("--base-ref", base_ref)
        self.assertEqual(0, result.returncode, result.stdout + result.stderr)


class TestMigrationGateContract(MigrationsGateTestCase):
    def assert_cli_error(self, result):
        output = result.stdout + result.stderr
        self.assertEqual(2, result.returncode, output)
        self.assertNotIn("can't open file", output)

    def test_malformed_manifest_is_a_parse_error(self):
        (self.migrations / "manifest.toml").write_text(
            "[[migration]\nfile =\n", encoding="utf-8"
        )

        result = self.run_gate()

        self.assert_cli_error(result)

    def test_nested_manifest_path_is_a_usage_error(self):
        self.write_manifest([("sub/0001_x.sql", "app", "0" * 64)])

        result = self.run_gate()

        output = result.stdout + result.stderr
        self.assertEqual(2, result.returncode, output)
        self.assertEqual("", result.stdout, output)
        self.assertIn("migrations/manifest.toml", result.stderr, output)
        self.assertIn("file must be a migration filename", result.stderr, output)
        self.assertNotIn("Traceback", output)


class TestMigrationSqlLint(MigrationsGateTestCase):
    PLANTED_SQUAWK_CASES = {
        "adding-required-field": "ALTER TABLE public.users ADD COLUMN required_tag TEXT NOT NULL;\n",
        "adding-not-nullable-field": "ALTER TABLE public.users ALTER COLUMN email SET NOT NULL;\n",
        "adding-foreign-key-constraint": (
            "ALTER TABLE public.sessions ADD CONSTRAINT fk_sessions_user "
            "FOREIGN KEY (user_id) REFERENCES public.users (id);\n"
        ),
        "adding-serial-primary-key-field": "ALTER TABLE public.users ADD COLUMN seq SERIAL PRIMARY KEY;\n",
        "ban-concurrent-index-creation-in-transaction": (
            "BEGIN;\nCREATE INDEX CONCURRENTLY idx_u ON public.users (email);\nCOMMIT;\n"
        ),
        "ban-drop-database": "DROP DATABASE nntunev2;\n",
        "ban-truncate-cascade": "TRUNCATE TABLE public.users CASCADE;\n",
        "ban-uncommitted-transaction": "BEGIN;\nCREATE TABLE public.tmp_box (id BIGINT PRIMARY KEY);\n",
        "changing-column-type": "ALTER TABLE public.users ALTER COLUMN email TYPE VARCHAR(255);\n",
        "constraint-missing-not-valid": (
            "ALTER TABLE public.users ADD CONSTRAINT chk_email CHECK (email <> '');\n"
        ),
        "require-concurrent-index-deletion": "DROP INDEX public.idx_users_old;\n",
        "require-concurrent-reindex": "REINDEX TABLE public.users;\n",
        "transaction-nesting": "BEGIN;\nCREATE TABLE public.nested_box (id BIGINT PRIMARY KEY);\nCOMMIT;\n",
        "unused-ignore": (
            "-- squawk-ignore nonexistent-rule-name\n"
            "CREATE TABLE public.clean_box (id BIGINT PRIMARY KEY);\n"
        ),
    }

    def test_every_kept_squawk_rule_refuses_its_planted_case_under_five_seconds(self):
        import time
        for rule, sql in self.PLANTED_SQUAWK_CASES.items():
            with self.subTest(rule=rule):
                self.write_migration("0999_planted.sql", sql)
                start = time.monotonic()
                problems = migration_sql_lint.run_squawk(["migrations/0999_planted.sql"], self.root)
                elapsed = time.monotonic() - start
                self.assertLess(elapsed, 5.0, f"{rule} took {elapsed:.2f}s")
                self.assertTrue(
                    any(code == rule for code, _, _ in problems),
                    f"expected {rule} in {problems}",
                )

    def test_large_table_index_without_concurrently_is_refused(self):
        self.write_migration("0001_users.sql", "CREATE TABLE public.users (id TEXT PRIMARY KEY, email TEXT);\n")
        self.write_migration(
            "0002_bad_index.sql",
            "SET search_path = public, pg_catalog;\nCREATE INDEX idx_users_email ON public.users (email);\n",
        )
        self.write_manifest([
            self.manifest_entry("0001_users.sql", "app"),
            self.manifest_entry("0002_bad_index.sql", "app"),
        ])
        problems = migration_sql_lint.check_large_table_indexes(["migrations/0002_bad_index.sql"], self.root)
        self.assertEqual(len(problems), 1, problems)
        self.assertEqual(problems[0][0], "large-table-index-not-concurrent")

        self.write_migration(
            "0032_bad_concurrent_in_tx.sql",
            "SET search_path = public, pg_catalog;\nCREATE INDEX CONCURRENTLY idx_users_email ON public.users (email);\n",
        )
        self.write_migration(
            "0033_bad_drop_concurrent.sql",
            "SET search_path = public, pg_catalog;\nDROP INDEX CONCURRENTLY public.idx_users_email;\n",
        )
        self.write_migration(
            "0034_good_prebuilt.sql",
            "SET search_path = public, pg_catalog;\n"
            "-- concurrent-index-prebuilt: idx_users_email\n"
            "CREATE INDEX IF NOT EXISTS idx_users_email ON public.users (email);\n",
        )
        self.write_migration(
            "0035_quoted_large.sql",
            'SET search_path = public, pg_catalog;\nCREATE INDEX idx_u_q ON public."users" (email);\n',
        )
        self.write_manifest([
            self.manifest_entry("0001_users.sql", "app"),
            self.manifest_entry("0002_bad_index.sql", "app"),
            self.manifest_entry("0032_bad_concurrent_in_tx.sql", "app"),
            self.manifest_entry("0033_bad_drop_concurrent.sql", "app"),
            self.manifest_entry("0034_good_prebuilt.sql", "app"),
            self.manifest_entry("0035_quoted_large.sql", "app"),
        ])
        self.assertTrue(any(c == "ban-concurrent-index-creation-in-transaction" for c, _, _ in migration_sql_lint.check_large_table_indexes(["migrations/0032_bad_concurrent_in_tx.sql"], self.root)))
        self.assertTrue(any(c == "ban-concurrent-index-creation-in-transaction" for c, _, _ in migration_sql_lint.check_large_table_indexes(["migrations/0033_bad_drop_concurrent.sql"], self.root)))
        self.assertEqual(migration_sql_lint.check_large_table_indexes(["migrations/0034_good_prebuilt.sql"], self.root), [])
        self.assertEqual(migration_sql_lint.run_squawk(["migrations/0034_good_prebuilt.sql"], self.root), [])
        self.assertTrue(any(c == "large-table-index-not-concurrent" for c, _, _ in migration_sql_lint.check_large_table_indexes(["migrations/0035_quoted_large.sql"], self.root)))

        # Volatile default (including nested after commas) / GENERATED STORED / IDENTITY on large tables refused.
        self.write_migration(
            "0036_volatile_app.sql",
            "SET search_path = public, pg_catalog;\n"
            "ALTER TABLE public.users ADD COLUMN trace_id UUID NOT NULL DEFAULT gen_random_uuid();\n"
            "ALTER TABLE public.users ADD COLUMN id_v7 UUID NOT NULL DEFAULT uuidv7();\n"
            "ALTER TABLE public.users ADD COLUMN nested_key TEXT NOT NULL DEFAULT concat('evt_', gen_random_uuid());\n"
            "ALTER TABLE public.users ADD COLUMN email_len INT GENERATED ALWAYS AS (length(email)) STORED;\n",
        )
        self.write_migration(
            "0037_volatile_mirror.sql",
            "SET search_path = public, pg_catalog;\n"
            "ALTER TABLE public.mb_release ADD COLUMN token TEXT NOT NULL DEFAULT concat('mb_', gen_random_uuid());\n",
        )
        self.write_migration(
            "0038_safe_defaults.sql",
            "SET search_path = public, pg_catalog;\n"
            "ALTER TABLE public.users ADD COLUMN active BOOLEAN NOT NULL DEFAULT true;\n"
            "ALTER TABLE public.users ADD COLUMN literal_txt TEXT NOT NULL DEFAULT 'gen_random_uuid()';\n"
            "ALTER TABLE public.users ADD COLUMN seen_at TIMESTAMPTZ NOT NULL DEFAULT now();\n"
            "ALTER TABLE public.app_settings ADD COLUMN row_id UUID NOT NULL DEFAULT gen_random_uuid();\n"
            "ALTER TABLE public.mb_genre ADD COLUMN row_id UUID NOT NULL DEFAULT gen_random_uuid();\n",
        )
        self.write_migration(
            "0039_bad_drop_idx.sql",
            "SET search_path = public, pg_catalog;\n"
            "-- squawk-ignore require-concurrent-index-deletion\n"
            "DROP INDEX IF EXISTS public.idx_users_email;\n",
        )
        self.write_migration(
            "0040_good_predropped_idx.sql",
            "SET search_path = public, pg_catalog;\n"
            "-- concurrent-index-predropped: idx_users_email\n"
            "-- squawk-ignore require-concurrent-index-deletion\n"
            "DROP INDEX IF EXISTS public.idx_users_email;\n",
        )
        self.write_manifest([
            self.manifest_entry("0001_users.sql", "app"),
            self.manifest_entry("0002_bad_index.sql", "app"),
            self.manifest_entry("0032_bad_concurrent_in_tx.sql", "app"),
            self.manifest_entry("0033_bad_drop_concurrent.sql", "app"),
            self.manifest_entry("0034_good_prebuilt.sql", "app"),
            self.manifest_entry("0035_quoted_large.sql", "app"),
            self.manifest_entry("0036_volatile_app.sql", "app"),
            self.manifest_entry("0037_volatile_mirror.sql", "mirror"),
            self.manifest_entry("0038_safe_defaults.sql", "app"),
            self.manifest_entry("0039_bad_drop_idx.sql", "app"),
            self.manifest_entry("0040_good_predropped_idx.sql", "app"),
        ])
        app_vol = migration_sql_lint.check_large_table_indexes(["migrations/0036_volatile_app.sql"], self.root)
        self.assertEqual(len(app_vol), 4, app_vol)
        self.assertTrue(all(c == "large-table-volatile-default" for c, _, _ in app_vol))
        mirror_vol = migration_sql_lint.check_large_table_indexes(["migrations/0037_volatile_mirror.sql"], self.root)
        self.assertEqual(len(mirror_vol), 1, mirror_vol)
        self.assertEqual(mirror_vol[0][0], "large-table-volatile-default")
        self.assertEqual(migration_sql_lint.check_large_table_indexes(["migrations/0038_safe_defaults.sql"], self.root), [])
        bad_drop = migration_sql_lint.check_large_table_indexes(["migrations/0039_bad_drop_idx.sql"], self.root)
        self.assertEqual(len(bad_drop), 1, bad_drop)
        self.assertEqual(bad_drop[0][0], "drop-index-not-predropped")
        self.assertEqual(migration_sql_lint.check_large_table_indexes(["migrations/0040_good_predropped_idx.sql"], self.root), [])
        self.assertEqual(migration_sql_lint.run_squawk(["migrations/0040_good_predropped_idx.sql"], self.root), [])

        # Quote-preserving normalization keeps string literal whitespace distinct.
        self.assertNotEqual(
            migration_sql_lint.normalize_sql("SELECT 'a  b' AS label"),
            migration_sql_lint.normalize_sql("SELECT 'a b' AS label"),
        )
        self.assertEqual(
            migration_sql_lint.normalize_sql("SELECT   'a  b'   AS   label"),
            migration_sql_lint.normalize_sql("SELECT 'a  b' AS label"),
        )

        extracted = migration_sql_lint.extract_ddl_objects(
            "CREATE UNLOGGED TABLE public.private_library_admissions (id BIGINT);\n"
            "CREATE UNIQUE INDEX idx_pla ON public.private_library_admissions (id);\n"
            "CREATE INDEX ON public.private_library_admissions (id);\n"
        )
        self.assertIn(("table", "private_library_admissions"), extracted)
        self.assertIn(("index", "idx_pla"), extracted)
        self.assertNotIn(("index", "on"), extracted)

    def test_last_20_good_migrations_pass_all_rules(self):
        import time
        registered = sorted(migration_sql_lint.load_manifest_targets(REPO_ROOT))
        # 0106 blocks writes to catalogue_s3_sources and reached main before this lint did.
        merged_blocker = "migrations/0106_catalogue_source_job_index.sql"
        self.assertEqual(
            [code for code, _, _ in migration_sql_lint.check_large_table_indexes([merged_blocker], REPO_ROOT)],
            ["large-table-index-not-concurrent"],
        )
        # Fix the sample at the last migration before the known blocker so the fixture
        # keeps testing the same SQL as the manifest grows.
        cutoff = registered.index(merged_blocker)
        last_20 = registered[:cutoff][-20:]
        self.assertEqual(len(last_20), 20)
        start = time.monotonic()
        squawk_problems = migration_sql_lint.run_squawk(last_20, REPO_ROOT)
        index_problems = migration_sql_lint.check_large_table_indexes(last_20, REPO_ROOT)
        rollback_problems = [
            (rel, migration_rollback_safe.violations((REPO_ROOT / rel).read_text(encoding="utf-8")))
            for rel in last_20
            if migration_rollback_safe.violations((REPO_ROOT / rel).read_text(encoding="utf-8"))
        ]
        elapsed = time.monotonic() - start
        self.assertLess(elapsed, 5.0, f"last 20 took {elapsed:.2f}s")
        self.assertEqual(squawk_problems, [])
        self.assertEqual(index_problems, [])
        self.assertEqual(rollback_problems, [])

    def test_index_rules_ignore_ddl_in_sql_literals_and_comments(self):
        migration = self.write_migration(
            "0001_comments.sql",
            "COMMENT ON TABLE public.library IS 'Document CREATE INDEX CONCURRENTLY here';\n"
            "COMMENT ON TABLE public.library IS $doc$DROP INDEX CONCURRENTLY here$doc$;\n"
            "/* outer /* nested */ CREATE INDEX CONCURRENTLY ignored */\n",
        )
        self.assertEqual(migration_sql_lint.check_large_table_indexes([f"migrations/{migration.name}"], self.root), [])

    def test_index_rules_reject_concurrent_ddl_executed_in_a_do_block(self):
        migration = self.write_migration(
            "0001_do.sql",
            "DO $$ BEGIN EXECUTE 'CREATE INDEX CONCURRENTLY by_id ON public.library (id)'; END $$;",
        )
        findings = migration_sql_lint.check_large_table_indexes([f"migrations/{migration.name}"], self.root)
        self.assertEqual([code for code, _, _ in findings], ["ban-concurrent-index-creation-in-transaction"])

    def test_index_rules_reject_concurrent_ddl_in_an_escape_string_do_block(self):
        migration = self.write_migration(
            "0001_do.sql",
            r"DO E'BEGIN PERFORM \'hi\'; CREATE INDEX CONCURRENTLY by_id ON public.retired (id); END';",
        )
        findings = migration_sql_lint.check_large_table_indexes([f"migrations/{migration.name}"], self.root)
        self.assertEqual([code for code, _, _ in findings], ["ban-concurrent-index-creation-in-transaction"])

    def test_migration_already_on_main_is_not_linted_again_on_a_stacked_branch(self):
        header = "SET search_path = public, pg_catalog;\n"
        self.write_migration("0001_users.sql", "CREATE TABLE public.users (id TEXT PRIMARY KEY, email TEXT);\n")
        self.write_manifest([self.manifest_entry("0001_users.sql")])
        stack_base = self.init_git_base()
        self.git("branch", "stacked")
        self.write_migration("0002_on_main.sql", header + "CREATE INDEX users_email_idx ON public.users (email);\n")
        merged = [self.manifest_entry("0001_users.sql"), self.manifest_entry("0002_on_main.sql")]
        self.write_manifest(merged)
        self.git("add", "migrations")
        self.git("commit", "-qm", "blocking index lands on main")
        self.git("update-ref", "refs/remotes/origin/main", "HEAD")

        self.assert_violation(
            self.run_gate("--base-ref", stack_base), "large-table-index-not-concurrent", "migrations/0002_on_main.sql"
        )

        self.git("checkout", "-q", "stacked")
        self.git("merge", "-q", "--no-ff", "-m", "bring main in", "refs/remotes/origin/main")
        result = self.run_gate("--base-ref", stack_base)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

        self.write_migration("0003_own.sql", header + "CREATE INDEX users_id_idx ON public.users (id);\n")
        self.write_manifest([*merged, self.manifest_entry("0003_own.sql")])
        self.assert_violation(
            self.run_gate("--base-ref", stack_base), "large-table-index-not-concurrent", "migrations/0003_own.sql"
        )

    def test_staged_commit_enforces_all_custom_rules_and_only_checks_staged_changes(self):
        import os
        import shutil
        import time
        shutil.copy2(REPO_ROOT / ".squawk.toml", self.root / ".squawk.toml")
        scripts_dst = self.root / ".github/scripts"
        scripts_dst.mkdir(parents=True)
        for name in ("migration_sql_lint.py", "migration_rollback_safe.py", "json_boundary.py", "sql_lex.py"):
            shutil.copy2(REPO_ROOT / ".github/scripts" / name, scripts_dst / name)
        hooks_dir = self.root / ".githooks"
        hooks_dir.mkdir()
        hook = hooks_dir / "pre-commit"
        hook.write_text(
            "#!/usr/bin/env bash\nset -euo pipefail\n"
            "python3 .github/scripts/migration_sql_lint.py --staged\n",
            encoding="utf-8",
        )
        os.chmod(hook, 0o755)

        schema_dir = self.root / "workers/api/src"
        schema_dir.mkdir(parents=True)
        (schema_dir / "lib.rs").write_text('const Q: &str = "SELECT email FROM users";\n', encoding="utf-8")
        (schema_dir / "private_library_schema.sql").write_text(
            "CREATE TABLE public.private_library_admissions (\n"
            "    invite_id BIGINT NOT NULL,\n"
            "    recipient_id TEXT NOT NULL,\n"
            "    track_id UUID NOT NULL,\n"
            "    accepted_seq BIGINT NOT NULL CHECK (accepted_seq > 0),\n"
            "    label TEXT NOT NULL DEFAULT 'a  b',\n"
            "    PRIMARY KEY (invite_id, track_id)\n"
            ");\n"
            "CREATE INDEX ON public.private_library_admissions (track_id);\n"
            "CREATE INDEX ON public.private_library_admissions (recipient_id);\n",
            encoding="utf-8",
        )
        # Historical bad migration in HEAD must not block unrelated or clean commits.
        self.write_migration(
            "0001_legacy.sql",
            "CREATE TABLE public.users (id TEXT PRIMARY KEY, email TEXT);\n"
            "ALTER TABLE public.users ALTER COLUMN email SET NOT NULL;\n",
        )
        self.write_manifest([self.manifest_entry("0001_legacy.sql", "app")])
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.email", "ci@example.invalid")
        self.git("config", "user.name", "CI")
        self.git("config", "commit.gpgsign", "false")
        self.git("add", "-A")
        self.git("commit", "-q", "--no-verify", "-m", "base")
        base_sha = self.git("rev-parse", "HEAD").stdout.strip()
        self.git("config", "core.hooksPath", ".githooks")
        self.git("checkout", "-q", "-b", "feat/schema-final-effect")

        def commit(msg: str) -> tuple[subprocess.CompletedProcess[str], float]:
            t0 = time.monotonic()
            res = subprocess.run(
                ["git", "commit", "-m", msg],
                cwd=self.root, text=True, capture_output=True, check=False,
            )
            return res, time.monotonic() - t0

        def ci_gate(ref: str) -> subprocess.CompletedProcess[str]:
            return self.run_gate("--base-ref", ref)

        # Unstaged bad migration must not block an unrelated staged commit.
        self.write_migration("0009_unstaged.sql", "DROP DATABASE nntunev2;\n")
        (schema_dir / "note.txt").write_text("ok\n", encoding="utf-8")
        self.git("add", "workers/api/src/note.txt")
        res_clean, dt_clean = commit("unrelated")
        self.assertEqual(res_clean.returncode, 0, res_clean.stdout + res_clean.stderr)
        self.assertLess(dt_clean, 5.0)
        (self.migrations / "0009_unstaged.sql").unlink()

        # Re-review repro: CHECK (accepted_seq > 0) -> (> 10), unrelated ADD COLUMN must fail commit + CI.
        base_schema = (schema_dir / "private_library_schema.sql").read_text(encoding="utf-8")
        chk_edited = base_schema.replace("CHECK (accepted_seq > 0)", "CHECK (accepted_seq > 10)")
        (schema_dir / "private_library_schema.sql").write_text(chk_edited, encoding="utf-8")
        self.git("add", "workers/api/src/private_library_schema.sql")

        # Negative 1: unrelated ADD COLUMN leaves CHECK (accepted_seq > 0) unchanged.
        self.write_migration(
            "0002_check_fix.sql",
            "SET search_path = public, pg_catalog;\n"
            "ALTER TABLE public.private_library_admissions ADD COLUMN reviewer_x TEXT;\n",
        )
        self.write_manifest([
            self.manifest_entry("0001_legacy.sql", "app"),
            self.manifest_entry("0002_check_fix.sql", "app"),
        ])
        self.git("add", "migrations/0002_check_fix.sql", "migrations/manifest.toml")
        res_chk_unrel, _ = commit("unrelated alter on check change")
        self.assertNotEqual(res_chk_unrel.returncode, 0)
        self.assertIn("unapplied-sql-file", res_chk_unrel.stderr)
        self.assertIn("accepted_seq > 10", res_chk_unrel.stderr)
        self.assertNotEqual(ci_gate(base_sha).returncode, 0)

        # Negative 2: no-op CREATE TABLE IF NOT EXISTS on pre-existing table is refused.
        self.write_migration("0002_check_fix.sql", "SET search_path = public, pg_catalog;\n" + chk_edited.replace("CREATE TABLE ", "CREATE TABLE IF NOT EXISTS "))
        self.write_manifest([
            self.manifest_entry("0001_legacy.sql", "app"),
            self.manifest_entry("0002_check_fix.sql", "app"),
        ])
        self.git("add", "migrations/0002_check_fix.sql", "migrations/manifest.toml")
        res_noop_tbl, _ = commit("noop create table if not exists")
        self.assertNotEqual(res_noop_tbl.returncode, 0)
        self.assertIn("no-op", res_noop_tbl.stderr)
        self.assertNotEqual(ci_gate(base_sha).returncode, 0)

        # Negative 3: adding CHECK (> 10) without dropping old CHECK (> 0) is refused.
        self.write_migration(
            "0002_check_fix.sql",
            "SET search_path = public, pg_catalog;\n"
            "ALTER TABLE public.private_library_admissions ADD CONSTRAINT pla_seq_gt10 CHECK (accepted_seq > 10) NOT VALID;\n",
        )
        self.write_manifest([
            self.manifest_entry("0001_legacy.sql", "app"),
            self.manifest_entry("0002_check_fix.sql", "app"),
        ])
        self.git("add", "migrations/0002_check_fix.sql", "migrations/manifest.toml")
        res_keep_old, _ = commit("keep old check")
        self.assertNotEqual(res_keep_old.returncode, 0)
        self.assertIn("accepted_seq > 0", res_keep_old.stderr)

        # Positive: drop old CHECK + add CHECK (> 10) NOT VALID (+ validate in 0003) passes commit + CI.
        self.write_migration(
            "0002_check_fix.sql",
            "SET search_path = public, pg_catalog;\n"
            "ALTER TABLE public.private_library_admissions "
            "DROP CONSTRAINT IF EXISTS private_library_admissions_accepted_seq_check;\n"
            "ALTER TABLE public.private_library_admissions "
            "ADD CONSTRAINT private_library_admissions_accepted_seq_check CHECK (accepted_seq > 10) NOT VALID;\n",
        )
        self.write_migration(
            "0003_check_validate.sql",
            "SET search_path = public, pg_catalog;\n"
            "ALTER TABLE public.private_library_admissions "
            "VALIDATE CONSTRAINT private_library_admissions_accepted_seq_check;\n",
        )
        self.write_manifest([
            self.manifest_entry("0001_legacy.sql", "app"),
            self.manifest_entry("0002_check_fix.sql", "app"),
            self.manifest_entry("0003_check_validate.sql", "app"),
        ])
        self.git("add", "migrations/0002_check_fix.sql", "migrations/0003_check_validate.sql", "migrations/manifest.toml")
        res_chk_ok, _ = commit("matching check change")
        self.assertEqual(res_chk_ok.returncode, 0, res_chk_ok.stdout + res_chk_ok.stderr)
        self.assertEqual(ci_gate(base_sha).returncode, 0)

        # Wrong column type, wrong literal whitespace default, and no-op ADD COLUMN IF NOT EXISTS refused.
        col_edited = chk_edited.replace(
            "    label TEXT NOT NULL DEFAULT 'a  b',\n",
            "    label TEXT NOT NULL DEFAULT 'a b',\n    review_count BIGINT NOT NULL DEFAULT 0,\n",
        )
        (schema_dir / "private_library_schema.sql").write_text(col_edited, encoding="utf-8")
        self.git("add", "workers/api/src/private_library_schema.sql")
        self.write_migration(
            "0004_cols.sql",
            "SET search_path = public, pg_catalog;\n"
            "ALTER TABLE public.private_library_admissions ADD COLUMN review_count TEXT NOT NULL DEFAULT '0';\n"
            "ALTER TABLE public.private_library_admissions ADD COLUMN IF NOT EXISTS label TEXT NOT NULL DEFAULT 'a b';\n",
        )
        self.write_manifest([
            self.manifest_entry("0001_legacy.sql", "app"),
            self.manifest_entry("0002_check_fix.sql", "app"),
            self.manifest_entry("0003_check_validate.sql", "app"),
            self.manifest_entry("0004_cols.sql", "app"),
        ])
        self.git("add", "migrations/0004_cols.sql", "migrations/manifest.toml")
        res_bad_col, _ = commit("wrong column type and noop add column")
        self.assertNotEqual(res_bad_col.returncode, 0)
        self.assertIn("review_count", res_bad_col.stderr)
        self.assertIn("label", res_bad_col.stderr)
        self.assertNotEqual(ci_gate(base_sha).returncode, 0)

        # Matching BIGINT (via INT8 alias) and ALTER COLUMN label SET DEFAULT 'a b' passes commit + CI.
        self.write_migration(
            "0004_cols.sql",
            "SET search_path = public, pg_catalog;\n"
            "ALTER TABLE public.private_library_admissions ADD COLUMN review_count INT8 NOT NULL DEFAULT 0;\n"
            "ALTER TABLE public.private_library_admissions ALTER COLUMN label SET DEFAULT 'a b';\n",
        )
        self.write_manifest([
            self.manifest_entry("0001_legacy.sql", "app"),
            self.manifest_entry("0002_check_fix.sql", "app"),
            self.manifest_entry("0003_check_validate.sql", "app"),
            self.manifest_entry("0004_cols.sql", "app"),
        ])
        self.git("add", "migrations/0004_cols.sql", "migrations/manifest.toml")
        res_col_ok, _ = commit("matching column type and literal whitespace default")
        self.assertEqual(res_col_ok.returncode, 0, res_col_ok.stdout + res_col_ok.stderr)
        self.assertEqual(ci_gate(base_sha).returncode, 0)

        # Index replacement: (recipient_id) -> (recipient_id, track_id).
        idx_edited = col_edited.replace(
            "CREATE INDEX ON public.private_library_admissions (recipient_id);",
            "CREATE INDEX ON public.private_library_admissions (recipient_id, track_id);",
        )
        (schema_dir / "private_library_schema.sql").write_text(idx_edited, encoding="utf-8")
        self.git("add", "workers/api/src/private_library_schema.sql")

        # Negative: no-op CREATE INDEX IF NOT EXISTS reusing pre-existing index name is refused.
        self.write_migration(
            "0005_idx.sql",
            "SET search_path = public, pg_catalog;\n"
            "CREATE INDEX IF NOT EXISTS private_library_admissions_recipient_id_idx "
            "ON public.private_library_admissions (recipient_id, track_id);\n",
        )
        self.write_manifest([
            self.manifest_entry("0001_legacy.sql", "app"),
            self.manifest_entry("0002_check_fix.sql", "app"),
            self.manifest_entry("0003_check_validate.sql", "app"),
            self.manifest_entry("0004_cols.sql", "app"),
            self.manifest_entry("0005_idx.sql", "app"),
        ])
        self.git("add", "migrations/0005_idx.sql", "migrations/manifest.toml")
        res_noop_idx, _ = commit("noop create index if not exists")
        self.assertNotEqual(res_noop_idx.returncode, 0)
        self.assertIn("no-op", res_noop_idx.stderr)
        self.assertNotEqual(ci_gate(base_sha).returncode, 0)

        # Negative: index removal paired with unrelated index creation is refused.
        self.write_migration(
            "0005_idx.sql",
            "SET search_path = public, pg_catalog;\n"
            "CREATE INDEX IF NOT EXISTS pla_unrelated_idx "
            "ON public.private_library_admissions (invite_id);\n",
        )
        self.write_manifest([
            self.manifest_entry("0001_legacy.sql", "app"),
            self.manifest_entry("0002_check_fix.sql", "app"),
            self.manifest_entry("0003_check_validate.sql", "app"),
            self.manifest_entry("0004_cols.sql", "app"),
            self.manifest_entry("0005_idx.sql", "app"),
        ])
        self.git("add", "migrations/0005_idx.sql", "migrations/manifest.toml")
        res_unrel_idx, _ = commit("unrelated replacement index")
        self.assertNotEqual(res_unrel_idx.returncode, 0)
        self.assertIn("was not dropped", res_unrel_idx.stderr)

        # Positive: safe predropped DROP INDEX IF EXISTS + new CREATE INDEX IF NOT EXISTS passes commit + CI.
        self.write_migration(
            "0005_idx.sql",
            "SET search_path = public, pg_catalog;\n"
            "-- concurrent-index-predropped: private_library_admissions_recipient_id_idx\n"
            "-- squawk-ignore require-concurrent-index-deletion\n"
            "DROP INDEX IF EXISTS public.private_library_admissions_recipient_id_idx;\n"
            "CREATE INDEX IF NOT EXISTS pla_recipient_track_idx "
            "ON public.private_library_admissions (recipient_id, track_id);\n",
        )
        self.write_manifest([
            self.manifest_entry("0001_legacy.sql", "app"),
            self.manifest_entry("0002_check_fix.sql", "app"),
            self.manifest_entry("0003_check_validate.sql", "app"),
            self.manifest_entry("0004_cols.sql", "app"),
            self.manifest_entry("0005_idx.sql", "app"),
        ])
        self.git("add", "migrations/0005_idx.sql", "migrations/manifest.toml")
        res_idx_ok, dt_applied = commit("safe index replacement")
        self.assertEqual(res_idx_ok.returncode, 0, res_idx_ok.stdout + res_idx_ok.stderr)
        self.assertEqual(ci_gate(base_sha).returncode, 0)
        self.assertLess(dt_applied, 5.0)

        # Migration-first split commit + amend + later-edit-makes-stale on feature branch.
        self.write_migration(
            "0006_split_col.sql",
            "SET search_path = public, pg_catalog;\n"
            "ALTER TABLE public.private_library_admissions ADD COLUMN split_note TEXT;\n",
        )
        self.write_manifest([
            self.manifest_entry("0001_legacy.sql", "app"),
            self.manifest_entry("0002_check_fix.sql", "app"),
            self.manifest_entry("0003_check_validate.sql", "app"),
            self.manifest_entry("0004_cols.sql", "app"),
            self.manifest_entry("0005_idx.sql", "app"),
            self.manifest_entry("0006_split_col.sql", "app"),
        ])
        self.git("add", "migrations/0006_split_col.sql", "migrations/manifest.toml")
        res_split_m, _ = commit("migration first")
        self.assertEqual(res_split_m.returncode, 0, res_split_m.stdout + res_split_m.stderr)

        split_schema = idx_edited.replace(
            "    review_count BIGINT NOT NULL DEFAULT 0,\n",
            "    review_count BIGINT NOT NULL DEFAULT 0,\n    split_note TEXT,\n",
        )
        (schema_dir / "private_library_schema.sql").write_text(split_schema, encoding="utf-8")
        self.git("add", "workers/api/src/private_library_schema.sql")
        res_split_s, _ = commit("matching schema second")
        self.assertEqual(res_split_s.returncode, 0, res_split_s.stdout + res_split_s.stderr)
        self.assertEqual(ci_gate(base_sha).returncode, 0)

        # Later edit to schema via --amend makes 0006 stale -> refused at commit and CI.
        stale_amend = split_schema.replace("    split_note TEXT,\n", "    split_note BIGINT,\n")
        (schema_dir / "private_library_schema.sql").write_text(stale_amend, encoding="utf-8")
        self.git("add", "workers/api/src/private_library_schema.sql")
        res_amend_bad = subprocess.run(
            ["git", "commit", "--amend", "--no-edit"],
            cwd=self.root, text=True, capture_output=True, check=False,
        )
        self.assertNotEqual(res_amend_bad.returncode, 0)
        self.assertIn("split_note", res_amend_bad.stderr)
        self.assertNotEqual(ci_gate(base_sha).returncode, 0)
        self.git("checkout", "HEAD", "--", "workers/api/src/private_library_schema.sql")

        # Prebuilt concurrent index on a large app table passes; blocking index & live-read drop fail.
        self.write_migration(
            "0007_prebuilt_users.sql",
            "SET search_path = public, pg_catalog;\n"
            "-- concurrent-index-prebuilt: idx_users_email_prebuilt\n"
            "CREATE INDEX IF NOT EXISTS idx_users_email_prebuilt ON public.users (email);\n",
        )
        self.write_manifest([
            self.manifest_entry("0001_legacy.sql", "app"),
            self.manifest_entry("0002_check_fix.sql", "app"),
            self.manifest_entry("0003_check_validate.sql", "app"),
            self.manifest_entry("0004_cols.sql", "app"),
            self.manifest_entry("0005_idx.sql", "app"),
            self.manifest_entry("0006_split_col.sql", "app"),
            self.manifest_entry("0007_prebuilt_users.sql", "app"),
        ])
        self.git("add", "migrations/0007_prebuilt_users.sql", "migrations/manifest.toml")
        res_prebuilt, _ = commit("prebuilt large table index")
        self.assertEqual(res_prebuilt.returncode, 0, res_prebuilt.stdout + res_prebuilt.stderr)
        self.assertEqual(ci_gate(base_sha).returncode, 0)

        self.write_migration(
            "0008_lock.sql",
            "SET search_path = public, pg_catalog;\nCREATE INDEX idx_u_email ON public.users (email);\n",
        )
        self.write_manifest([
            self.manifest_entry("0001_legacy.sql", "app"),
            self.manifest_entry("0002_check_fix.sql", "app"),
            self.manifest_entry("0003_check_validate.sql", "app"),
            self.manifest_entry("0004_cols.sql", "app"),
            self.manifest_entry("0005_idx.sql", "app"),
            self.manifest_entry("0006_split_col.sql", "app"),
            self.manifest_entry("0007_prebuilt_users.sql", "app"),
            self.manifest_entry("0008_lock.sql", "app"),
        ])
        self.git("add", "migrations/0008_lock.sql", "migrations/manifest.toml")
        res_idx, dt_idx = commit("blocking index")
        self.assertNotEqual(res_idx.returncode, 0)
        self.assertIn("large-table-index-not-concurrent", res_idx.stderr)
        self.assertLess(dt_idx, 5.0)

        self.write_migration(
            "0008_lock.sql",
            "SET search_path = public, pg_catalog;\nALTER TABLE public.users DROP COLUMN email;\n",
        )
        self.write_manifest([
            self.manifest_entry("0001_legacy.sql", "app"),
            self.manifest_entry("0002_check_fix.sql", "app"),
            self.manifest_entry("0003_check_validate.sql", "app"),
            self.manifest_entry("0004_cols.sql", "app"),
            self.manifest_entry("0005_idx.sql", "app"),
            self.manifest_entry("0006_split_col.sql", "app"),
            self.manifest_entry("0007_prebuilt_users.sql", "app"),
            self.manifest_entry("0008_lock.sql", "app"),
        ])
        self.git("add", "migrations/0008_lock.sql", "migrations/manifest.toml")
        res_rb, dt_rb = commit("break prod read")
        self.assertNotEqual(res_rb.returncode, 0)
        self.assertIn("production-read-incompatible", res_rb.stderr)
        self.assertLess(dt_rb, 5.0)

        # Deleting a watched schema SQL file is refused at commit and CI.
        base_del = self.git("rev-parse", "HEAD").stdout.strip()
        self.git("reset", "--hard", "HEAD")
        (schema_dir / "private_library_schema.sql").unlink()
        self.git("add", "-u", "workers/api/src/private_library_schema.sql")
        res_del, _ = commit("delete watched schema sql")
        self.assertNotEqual(res_del.returncode, 0)
        self.assertIn("watched schema SQL file was deleted", res_del.stderr)
        self.assertNotEqual(ci_gate(base_del).returncode, 0)


LIBRARY = "workers/api/src/private_library_schema.sql"
SESSIONS = "workers/api/src/ingest_session_schema.sql"
ADMISSIONS = "ALTER TABLE public.private_library_admissions"
RESERVATIONS = "ALTER TABLE public.ingest_session_reservations"
SEQ_CHECK = "private_library_admissions_accepted_seq_check"
SEQ_EDIT = (LIBRARY, "CHECK (accepted_seq > 0)", "CHECK (accepted_seq > 10)")
DROP_SEQ = f"{ADMISSIONS} DROP CONSTRAINT {SEQ_CHECK};\n"
ADD_SEQ = f"{ADMISSIONS} ADD CONSTRAINT {SEQ_CHECK} CHECK (accepted_seq > 10) NOT VALID;\n"
ADD_SEQ_BESIDE = f"{ADMISSIONS} ADD CONSTRAINT seq_above_ten CHECK (accepted_seq > 10) NOT VALID;\n"
IDLE_EDIT = (SESSIONS, "CHECK (idle_deadline <= absolute_deadline)", "CHECK (idle_deadline < absolute_deadline)")
ADD_IDLE = f"{RESERVATIONS} ADD CONSTRAINT idle_first CHECK (idle_deadline < absolute_deadline) NOT VALID;\n"
TERMINAL_EDIT = (
    SESSIONS, "CHECK ((terminal_reason IS NULL) = (terminal_at IS NULL))",
    "CHECK (terminal_reason IS NULL OR terminal_at IS NOT NULL)",
)
ADD_TERMINAL = (
    f"{RESERVATIONS} ADD CONSTRAINT terminal_dated CHECK (terminal_reason IS NULL OR terminal_at IS NOT NULL) NOT VALID;\n"
)
UNIQUE_KEY = "UNIQUE (library_id, principal_id, idempotency_key)"
UNIQUE_EDIT = (SESSIONS, UNIQUE_KEY, UNIQUE_KEY.replace("UNIQUE", "UNIQUE NULLS NOT DISTINCT"))
ADD_UNIQUE = f"{RESERVATIONS} ADD CONSTRAINT one_key {UNIQUE_EDIT[2]};\n"
UNIQUE_NAME = "ingest_session_reservations_library_id_principal_id_idempot_key"
TRACK_FK = "REFERENCES public.tracks (id) ON DELETE RESTRICT"
DEFER_EDIT = (LIBRARY, TRACK_FK, f"{TRACK_FK} DEFERRABLE")
TRACK_FK_NAME = "private_library_admissions_track_id_fkey"
PRODUCTION_ONLY = "IF current_database() <> 'nntunev2_production' THEN RETURN; END IF;\n"


def do_block(body: str) -> str:
    return f"DO $change$\nBEGIN\n{body}END\n$change$;\n"


# Each verdict below was read back from PostgreSQL 18 after applying the same SQL.
ConstraintCase = tuple[tuple[str, str, str], str]


CONSTRAINT_LEFT_WRONG: dict[str, ConstraintCase] = {
    "unrelated column": (SEQ_EDIT, f"{ADMISSIONS} ADD COLUMN reviewer_x TEXT;\n"),
    "new rule beside the old one": (SEQ_EDIT, ADD_SEQ_BESIDE),
    "misspelled name": (
        SEQ_EDIT, f"{ADMISSIONS} DROP CONSTRAINT IF EXISTS private_library_admissions_seq_check;\n" + ADD_SEQ_BESIDE),
    "CHECK on two columns named after the one it is written on": (
        IDLE_EDIT, f"{RESERVATIONS} DROP CONSTRAINT IF EXISTS ingest_session_reservations_idle_deadline_check;\n" + ADD_IDLE),
    "numbered CHECK off by one": (
        TERMINAL_EDIT, f"{RESERVATIONS} DROP CONSTRAINT ingest_session_reservations_check;\n" + ADD_TERMINAL),
    "unshortened UNIQUE name": (
        UNIQUE_EDIT,
        f"{RESERVATIONS} DROP CONSTRAINT IF EXISTS ingest_session_reservations_library_id_principal_id_idempotency_key_key;\n"
        + ADD_UNIQUE),
    "drop inside a string": (
        SEQ_EDIT, f"COMMENT ON TABLE public.private_library_admissions IS '{DROP_SEQ.strip()}';\n" + ADD_SEQ_BESIDE),
    "drop under a condition": (SEQ_EDIT, do_block(f"IF false THEN\n{DROP_SEQ}END IF;\n") + ADD_SEQ_BESIDE),
    "drop skipped in production": (
        SEQ_EDIT, do_block(PRODUCTION_ONLY.replace("<>", "=") + DROP_SEQ + ADD_SEQ)),
    "drop rolled back by a handler": (
        SEQ_EDIT,
        do_block(f"BEGIN\n{DROP_SEQ}PERFORM 1/0;\nEXCEPTION WHEN others THEN\nNULL;\nEND;\n") + ADD_SEQ_BESIDE),
    "rule renamed, then its old name dropped": (
        SEQ_EDIT,
        f"{ADMISSIONS} RENAME CONSTRAINT {SEQ_CHECK} TO kept;\n"
        f"{ADMISSIONS} DROP CONSTRAINT IF EXISTS {SEQ_CHECK};\n" + ADD_SEQ_BESIDE),
    "old rule added back": (
        SEQ_EDIT, DROP_SEQ + ADD_SEQ + f"{ADMISSIONS} ADD CONSTRAINT again CHECK (accepted_seq > 0) NOT VALID;\n"),
    "new rule not enforced": (SEQ_EDIT, DROP_SEQ + ADD_SEQ.replace("NOT VALID", "NOT ENFORCED")),
    "another rule dropped as well": (
        TERMINAL_EDIT,
        f"{RESERVATIONS} DROP CONSTRAINT ingest_session_reservations_check1, "
        "DROP CONSTRAINT ingest_session_reservations_check;\n" + ADD_TERMINAL),
    "foreign key option, unrelated column": (DEFER_EDIT, f"{ADMISSIONS} ADD COLUMN reviewer_x TEXT;\n"),
    "foreign key replaced without its option": (
        DEFER_EDIT,
        f"{ADMISSIONS} DROP CONSTRAINT {TRACK_FK_NAME};\n"
        f"{ADMISSIONS} ADD CONSTRAINT {TRACK_FK_NAME} FOREIGN KEY (track_id) {TRACK_FK} NOT VALID;\n"),
    "name in the file, unrelated column": (
        (LIBRARY, "CHECK (accepted_seq > 0)", "CONSTRAINT seq_positive CHECK (accepted_seq > 0)"),
        f"{ADMISSIONS} ADD COLUMN reviewer_x TEXT;\n"),
}
CONSTRAINT_REPLACED: dict[str, ConstraintCase] = {
    "drop and add": (SEQ_EDIT, DROP_SEQ + ADD_SEQ),
    "production-only block": (SEQ_EDIT, do_block(PRODUCTION_ONLY + DROP_SEQ + ADD_SEQ)),
    "CHECK on two columns": (
        IDLE_EDIT, f"{RESERVATIONS} DROP CONSTRAINT ingest_session_reservations_check;\n" + ADD_IDLE),
    "numbered CHECK": (
        TERMINAL_EDIT, f"{RESERVATIONS} DROP CONSTRAINT ingest_session_reservations_check1;\n" + ADD_TERMINAL),
    "shortened UNIQUE name": (UNIQUE_EDIT, f"{RESERVATIONS} DROP CONSTRAINT {UNIQUE_NAME};\n" + ADD_UNIQUE),
    "foreign key altered in place": (DEFER_EDIT, f"{ADMISSIONS} ALTER CONSTRAINT {TRACK_FK_NAME} DEFERRABLE;\n"),
    "constraint renamed": (
        (LIBRARY, "CHECK (accepted_seq > 0)", "CONSTRAINT seq_positive CHECK (accepted_seq > 0)"),
        f"{ADMISSIONS} RENAME CONSTRAINT {SEQ_CHECK} TO seq_positive;\n"),
}


class TestSourceRecordDatabase(unittest.TestCase):
    def test_only_the_operator_installed_source_record_is_exempt(self):
        watched = migration_sql_lint.is_watched_non_migration_sql
        self.assertFalse(watched("workers/api/source_record.sql"))
        self.assertTrue(watched("workers/api/source_record.sql.extra.sql"))
        self.assertTrue(watched("workers/api/other/source_record.sql"))
        self.assertTrue(watched("workers/api/requests.sql"))


class TestConstraintEffects(MigrationsGateTestCase):
    """Edits to the real schema files, judged as the commit hook and as CI judge them."""

    def setUp(self):
        super().setUp()
        (self.root / ".squawk.toml").write_bytes((REPO_ROOT / ".squawk.toml").read_bytes())
        for name in (LIBRARY, SESSIONS):
            (self.root / name).parent.mkdir(parents=True, exist_ok=True)
            (self.root / name).write_bytes((REPO_ROOT / name).read_bytes())
        self.write_migration("0001_base.sql")
        self.init_git_base()
        self.git("add", "-A")
        self.git("commit", "-qm", "schema files")

    def findings(self, edit: tuple[str, str, str], migration: str) -> list[list[str]]:
        name, old, new = edit
        text = (REPO_ROOT / name).read_text(encoding="utf-8")
        self.assertIn(old, text)
        (self.root / name).write_text(text.replace(old, new, 1), encoding="utf-8")
        self.write_migration("0002_change.sql", "SET search_path = public, pg_catalog;\n" + migration)
        ci = migration_sql_lint.check_working_tree(self.root, "HEAD")
        self.git("add", "-A")
        hook = migration_sql_lint.check_staged(self.root)
        self.git("reset", "-q", "--hard")
        return [
            [message for code, path, message in problems if (code, path) == ("unapplied-sql-file", name)]
            for problems in (hook, ci)
        ]

    def test_migration_that_leaves_the_wrong_constraint_is_refused(self):
        for case, (edit, migration) in CONSTRAINT_LEFT_WRONG.items():
            with self.subTest(case=case):
                hook, ci = self.findings(edit, migration)
                self.assertTrue(hook, "the commit hook accepted it")
                self.assertTrue(ci, "CI accepted it")

    def test_migration_that_replaces_the_constraint_passes(self):
        for case, (edit, migration) in CONSTRAINT_REPLACED.items():
            with self.subTest(case=case):
                self.assertEqual(self.findings(edit, migration), [[], []])

    def test_refusal_names_the_constraint_to_drop(self):
        edit, migration = CONSTRAINT_LEFT_WRONG["unshortened UNIQUE name"]
        for messages in self.findings(edit, migration):
            self.assertIn(f"was not dropped (named {UNIQUE_NAME})", messages[0])
            self.assertIn("drops nothing", messages[0])


# Statements that lock or rewrite a table in use, with the rule that refuses each.
CHECK_KEY = "ALTER TABLE public.catalogue_s3_sources ADD CONSTRAINT keyed CHECK (track_id IS NOT NULL)"
LOCKING_DDL = {
    CHECK_KEY: "constraint-missing-not-valid",
    "ALTER TABLE public.sessions ADD CONSTRAINT owned FOREIGN KEY (user_id) REFERENCES public.users (id)":
        "adding-foreign-key-constraint",
    "ALTER TABLE public.users ADD COLUMN key UUID DEFAULT gen_random_uuid()": "large-table-volatile-default",
    "ALTER TABLE public.users ADD CONSTRAINT mailed CHECK (email <> 'it''s')": "constraint-missing-not-valid",
    "CREATE INDEX by_email ON public.users (email)": "large-table-index-not-concurrent",
    "DROP INDEX public.by_name": "drop-index-not-predropped",
}
HARMLESS_DDL = "ALTER TABLE public.small ADD COLUMN note TEXT;\nDROP INDEX IF EXISTS public.gone;\n"
HARMLESS_ACKS = "-- concurrent-index-predropped: gone\n"
IGNORE_DROP = "-- squawk-ignore require-concurrent-index-deletion\n"


def quoted(sql: str) -> str:
    return "'" + sql.replace("'", "''") + "'"


# Ways to run a statement that PostgreSQL treats alike.
WRAPPERS: dict[str, Callable[[str], str]] = {
    "plain": lambda ddl: f"{ddl};\n",
    "block": lambda ddl: do_block(f"{ddl};\n"),
    "production-only block": lambda ddl: do_block(f"{PRODUCTION_ONLY}{ddl};\n"),
    "condition": lambda ddl: do_block(f"IF NOT EXISTS (SELECT 1 FROM public.library) THEN\n{ddl};\nEND IF;\n"),
    "EXECUTE of a string": lambda ddl: do_block(f"EXECUTE {quoted(ddl)};\n"),
    "EXECUTE of a dollar-quoted string": lambda ddl: do_block(f"EXECUTE $ddl${ddl}$ddl$;\n"),
    "quoted block": lambda ddl: f"DO {quoted(f'BEGIN {ddl}; END')};\n",
    "after harmless statements": lambda ddl: HARMLESS_ACKS + do_block(
        HARMLESS_DDL.replace("DROP", IGNORE_DROP + "DROP") + f"{ddl};\n"),
}


class TestLocksInsideDoBlocks(MigrationsGateTestCase):
    """A DO block takes the same locks as the statements in it, so it gets the same verdict."""

    def setUp(self):
        super().setUp()
        self.write_migration("0001_base.sql", "".join(
            f"CREATE TABLE public.{table} (id TEXT PRIMARY KEY);\n"
            for table in ("catalogue_s3_sources", "library", "sessions", "users")))
        self.init_git_base()

    def findings(self, migrations: Sequence[str]) -> list[list[tuple[str, str]]]:
        """Lint every migration in one run and return the (rule, message) pairs of each."""
        names = [f"{number:04}_change.sql" for number in range(2, 2 + len(migrations))]
        for name, sql in zip(names, migrations):
            self.write_migration(name, sql)
        self.git("add", "-A")
        ci = migration_sql_lint.check_working_tree(self.root, "HEAD")
        self.assertEqual(ci, migration_sql_lint.check_staged(self.root))
        return [
            [(code, message) for code, path, message in ci if path == f"migrations/{name}"] for name in names
        ]

    def test_locking_statement_is_refused_however_it_is_run(self):
        cases = [(ddl, how) for ddl in LOCKING_DDL for how in WRAPPERS]
        found = self.findings([WRAPPERS[how](ddl) for ddl, how in cases])
        for (ddl, how), problems in zip(cases, found):
            with self.subTest(ddl=ddl, how=how):
                self.assertIn(LOCKING_DDL[ddl], {code for code, _ in problems})

    def test_statement_without_a_lock_passes_however_it_is_run(self):
        cases = [(ddl, how) for how in WRAPPERS for ddl in (
            f"{CHECK_KEY} NOT VALID",
            "ALTER TABLE public.users ADD COLUMN seen TIMESTAMPTZ DEFAULT now()",
            "CREATE TABLE public.fresh (id UUID PRIMARY KEY DEFAULT gen_random_uuid(), CHECK (id IS NOT NULL))",
        )]
        found = self.findings([WRAPPERS[how](ddl) for ddl, how in cases])
        for (ddl, how), problems in zip(cases, found):
            with self.subTest(ddl=ddl, how=how):
                self.assertEqual(problems, [])

    def test_rules_follow_the_block_and_its_comments(self):
        cases = {
            "table made in the block": PRODUCTION_ONLY + CHECK_KEY.replace("ALTER", "CREATE TABLE public.fresh (id TEXT);\nALTER")
            .replace("catalogue_s3_sources", "fresh") + ";\n",
            "skipped in production": PRODUCTION_ONLY.replace("<>", "=") + CHECK_KEY + ";\n",
            "ignored by name": f"-- squawk-ignore constraint-missing-not-valid\n{CHECK_KEY};\n",
            "in a string and a comment": f"RAISE NOTICE '%', $q${CHECK_KEY}$q$;\n-- {CHECK_KEY};\n",
        }
        for case, problems in zip(cases, self.findings([do_block(body) for body in cases.values()])):
            with self.subTest(case=case):
                self.assertEqual(problems, [])

    def test_refusal_gives_the_line_in_the_file(self):
        before = "SET search_path = public, pg_catalog;\n/* two\nlines */\n"
        after = f"DO $$ BEGIN\nPERFORM 1; END -- done$$; {CHECK_KEY};\n"
        [problems] = self.findings([before + do_block(f"{PRODUCTION_ONLY}-- note\n{CHECK_KEY};\n") + after])
        self.assertEqual([message.split(":")[0] for _, message in problems], ["line 8", "line 12"])


class TestRuntimeQueryEdits(MigrationsGateTestCase):
    """A deploy ships query files inside the Worker, so only files that define schema need a migration."""

    def test_only_schema_files_need_a_migration(self):
        self.write_migration("0001_base.sql")
        watched: dict[str, str] = {}
        for path in sorted(REPO_ROOT.glob("workers/*/src/**/*.sql")):
            name = path.relative_to(REPO_ROOT).as_posix()
            if migration_sql_lint.is_watched_non_migration_sql(name):
                watched[name] = path.read_text(encoding="utf-8")
        self.assertIn("workers/api/src/library_page.sql", watched)
        for name, text in watched.items():
            (self.root / name).parent.mkdir(parents=True, exist_ok=True)
            (self.root / name).write_text(text, encoding="utf-8")
        self.init_git_base()
        self.git("add", "-A")
        self.git("commit", "-qm", "SQL files")
        for name, text in watched.items():
            (self.root / name).write_text(f"{text}\n;UPDATE public.users SET email = email;\n", encoding="utf-8")
        self.git("add", "-A")
        for problems in (migration_sql_lint.check_working_tree(self.root, "HEAD"), migration_sql_lint.check_staged(self.root)):
            self.assertEqual({path for _, path, _ in problems}, migration_sql_lint.WATCHED_SCHEMA_SQL)

    def test_watched_schema_deletion_requires_migrations_to_drop_its_objects(self):
        schema = self.root / LIBRARY
        schema.parent.mkdir(parents=True)
        create = "CREATE TABLE public.retired (id uuid PRIMARY KEY);\n"
        schema.write_text(create, encoding="utf-8")
        self.write_migration("0001_base.sql", create)
        self.init_git_base()
        self.git("add", "-A")
        self.git("commit", "-qm", "record schema")
        schema.unlink()
        self.git("add", "-A")

        def findings():
            return (migration_sql_lint.check_working_tree(self.root, "HEAD"), migration_sql_lint.check_staged(self.root))

        for problems in findings():
            self.assertEqual([(code, path) for code, path, _ in problems], [("unapplied-sql-file", LIBRARY)])
        self.write_migration("0002_retire.sql", "SET search_path = public, pg_catalog;\nSELECT 1;\n")
        self.git("add", "-A")
        for problems in findings():
            self.assertEqual([(code, path) for code, path, _ in problems], [("unapplied-sql-file", LIBRARY)])
        self.write_migration("0002_retire.sql", "SET search_path = public, pg_catalog;\nSELECT $é$; DROP TABLE public.retired; $é$;\n")
        self.git("add", "-A")
        for problems in findings():
            self.assertEqual([(code, path) for code, path, _ in problems], [("unapplied-sql-file", LIBRARY)])
        self.write_migration("0002_retire.sql", "SET search_path = public, pg_catalog;\nDROP TABLE public.retired;\n")
        self.git("add", "-A")
        for problems in findings():
            self.assertEqual(problems, [])

    def test_sql_that_another_tool_runs_needs_no_migration(self):
        self.write_migration("0001_base.sql")
        self.init_git_base()
        product = "workers/api/src/new_schema.sql"
        for name in (product, "scripts/new_grants.sql", "scripts/rollback/drop_view.sql", "containers/mb-import/new.sql"):
            (self.root / name).parent.mkdir(parents=True, exist_ok=True)
            (self.root / name).write_text("CREATE TABLE public.fresh (id TEXT PRIMARY KEY);\n", encoding="utf-8")
        self.git("add", "-A")
        for problems in (migration_sql_lint.check_working_tree(self.root, "HEAD"), migration_sql_lint.check_staged(self.root)):
            self.assertEqual([path for _, path, _ in problems], [product])

    def test_changed_limit_in_a_query_passes_the_gate(self):
        name = "workers/api/src/library_page.sql"
        text = (REPO_ROOT / name).read_text(encoding="utf-8")
        self.assertIn("LIMIT $2", text)
        (self.root / name).parent.mkdir(parents=True)
        (self.root / name).write_text(text, encoding="utf-8")
        self.write_migration("0001_base.sql")
        self.write_manifest([self.manifest_entry("0001_base.sql")])
        self.init_git_base()
        self.git("add", "-A")
        self.git("commit", "-qm", "query file")
        (self.root / name).write_text(text.replace("LIMIT $2", "LIMIT 7"), encoding="utf-8")
        result = self.run_gate("--base-ref", "HEAD")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


class TestGitFailureIsNotApproval(MigrationsGateTestCase):
    """The lint refuses each change below, and must still refuse it when one of its Git calls fails."""

    INDEX = "SET search_path = public, pg_catalog;\nCREATE INDEX by_email ON public.users (email);\n"

    def setUp(self):
        super().setUp()
        bin_dir = tempfile.TemporaryDirectory()
        self.addCleanup(bin_dir.cleanup)
        self.bin = pathlib.Path(bin_dir.name)
        (self.bin / "git").write_text(
            '#!/bin/sh\ncase " $* " in $FAILING_CALL) echo "fatal: injected failure" >&2; exit 128;; esac\n'
            f'exec "{shutil.which("git")}" "$@"\n',
            encoding="utf-8",
        )
        (self.bin / "git").chmod(0o755)
        self.write(".squawk.toml", (REPO_ROOT / ".squawk.toml").read_text(encoding="utf-8"))
        self.write("workers/api/src/lib.rs", 'const Q: &str = "SELECT email FROM users";\n')
        self.write_migration("0001_users.sql", "CREATE TABLE public.users (id TEXT PRIMARY KEY, email TEXT);\n")
        self.init_git_base()
        self.git("branch", "-m", "feature")
        self.commit()

    def write(self, name: str, text: str) -> None:
        (self.root / name).parent.mkdir(parents=True, exist_ok=True)
        (self.root / name).write_text(text, encoding="utf-8")

    def commit(self, *, on_main=True):
        self.git("add", "-A")
        self.git("commit", "-qm", "change")
        if on_main:
            self.git("update-ref", "refs/remotes/origin/main", "HEAD")

    def edit_schema(self):
        name, old, new = SEQ_EDIT
        text = (REPO_ROOT / name).read_text(encoding="utf-8")
        self.write(name, text)
        self.commit()
        self.write(name, text.replace(old, new, 1))

    def assert_refused(self, rule: str, args: Sequence[str], *failing_calls: str) -> None:
        for call in ("", *failing_calls):
            with self.subTest(failing_call=call):
                result = subprocess.run(
                    ["python3", ".github/scripts/migration_sql_lint.py", "--root", str(self.root), *args],
                    cwd=REPO_ROOT, text=True, capture_output=True, check=False,
                    env={**os.environ, "PATH": f"{self.bin}{os.pathsep}{os.environ['PATH']}", "FAILING_CALL": call},
                )
                self.assertEqual(1, result.returncode, result.stdout + result.stderr)
                self.assertIn("fatal: injected failure" if call else rule, result.stderr)
                self.assertNotIn("Traceback", result.stderr)

    def test_ci_listing_changed_files(self):
        self.edit_schema()
        self.commit(on_main=False)
        self.assert_refused("unapplied-sql-file", ("--base-ref", "HEAD~1"), "* diff --no-renames *")

    def test_ci_listing_untracked_files(self):
        self.write("workers/api/src/new.sql", "CREATE TABLE public.fresh (id BIGINT);\n")
        self.assert_refused("unapplied-sql-file", ("--base-ref", "HEAD"), "* ls-files *")

    def test_reading_a_schema_file_at_the_base(self):
        self.edit_schema()
        self.write(LIBRARY, "-- moved\n")
        self.assert_refused("unapplied-sql-file", ("--base-ref", "HEAD"), "* show *")

    def test_asking_whether_the_commit_is_on_main(self):
        self.write_migration("0002_index.sql", self.INDEX)
        self.commit()
        self.assert_refused(
            "large-table-index-not-concurrent", ("--base-ref", "HEAD~1"), "* merge-base --is-ancestor *"
        )

    def test_hook_reading_the_staged_migrations(self):
        self.write_migration("0002_index.sql", "CREATE TABLE IF NOT EXISTS public.users (id TEXT);\n" + self.INDEX)
        self.git("add", "-A")
        self.assert_refused(
            "large-table-index-not-concurrent", ("--staged",), "* cat-file blob *", "* ls-tree -r --name-only *"
        )

    def test_hook_asking_what_production_still_uses(self):
        self.write_migration("0002_drop.sql", "ALTER TABLE public.users DROP COLUMN email;\n")
        self.git("add", "-A")
        self.assert_refused(
            "production-read-incompatible", ("--staged",), "* rev-parse * HEAD^{commit} *", "* grep *"
        )

    def test_hook_finding_where_the_branch_began(self):
        self.edit_schema()
        self.write_migration("0002_seq.sql", DROP_SEQ + ADD_SEQ)
        self.commit(on_main=False)
        self.write_migration("0002_seq.sql", ADD_SEQ)
        self.git("add", "-A")
        self.assert_refused(
            "unapplied-sql-file", ("--staged",),
            "* rev-parse * origin/main^{commit} *", "* merge-base [0-9a-f]*", "* rev-list *",
        )

    def test_first_commit_of_an_orphan_branch_is_not_a_git_failure(self):
        self.git("checkout", "-q", "--orphan", "fresh")
        result = subprocess.run(
            ["python3", ".github/scripts/migration_sql_lint.py", "--root", str(self.root), "--staged"],
            cwd=REPO_ROOT, text=True, capture_output=True, check=False,
        )
        self.assertEqual((0, ""), (result.returncode, result.stderr))


if __name__ == "__main__":
    unittest.main()
