import hashlib
import pathlib
import subprocess
import tempfile
import unittest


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

    def write_migration(self, name, content="-- migration\n"):
        path = self.migrations / name
        path.write_text(content, encoding="utf-8")
        return path

    def write_manifest(self, entries):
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

    def manifest_entry(self, filename, target="app"):
        content = (self.migrations / filename).read_bytes()
        return filename, target, hashlib.sha256(content).hexdigest()

    def run_gate(self, *args):
        return subprocess.run(
            ["python3", GATE_SCRIPT, "--root", str(self.root), *args],
            cwd=REPO_ROOT,
            text=True,
            capture_output=True,
            check=False,
        )

    def assert_violation(self, result, code, filename):
        self.assertEqual(1, result.returncode, result.stdout + result.stderr)
        lines = result.stdout.splitlines()
        self.assertEqual(1, len(lines), result.stdout)
        self.assertTrue(
            lines[0].startswith(f"migrations-gate: {code}: {filename}: "),
            result.stdout,
        )

    def git(self, *args):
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

    def _import_linter(self):
        import sys
        scripts_dir = str(REPO_ROOT / ".github/scripts")
        if scripts_dir not in sys.path:
            sys.path.insert(0, scripts_dir)
        import migration_sql_lint as sql_lint
        import migration_rollback_safe as rollback_safe
        return sql_lint, rollback_safe

    def test_every_kept_squawk_rule_refuses_its_planted_case_under_five_seconds(self):
        import time
        sql_lint, _ = self._import_linter()
        for rule, sql in self.PLANTED_SQUAWK_CASES.items():
            with self.subTest(rule=rule):
                self.write_migration("0999_planted.sql", sql)
                start = time.monotonic()
                problems = sql_lint.run_squawk(["migrations/0999_planted.sql"], self.root)
                elapsed = time.monotonic() - start
                self.assertLess(elapsed, 5.0, f"{rule} took {elapsed:.2f}s")
                self.assertTrue(
                    any(code == rule for code, _, _ in problems),
                    f"expected {rule} in {problems}",
                )

    def test_large_table_index_without_concurrently_is_refused(self):
        sql_lint, _ = self._import_linter()
        self.write_migration("0001_users.sql", "CREATE TABLE public.users (id TEXT PRIMARY KEY, email TEXT);\n")
        self.write_migration(
            "0002_bad_index.sql",
            "SET search_path = public, pg_catalog;\nCREATE INDEX idx_users_email ON public.users (email);\n",
        )
        self.write_manifest([
            self.manifest_entry("0001_users.sql", "app"),
            self.manifest_entry("0002_bad_index.sql", "app"),
        ])
        problems = sql_lint.check_large_table_indexes(["migrations/0002_bad_index.sql"], self.root)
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
        self.assertTrue(any(c == "ban-concurrent-index-creation-in-transaction" for c, _, _ in sql_lint.check_large_table_indexes(["migrations/0032_bad_concurrent_in_tx.sql"], self.root)))
        self.assertTrue(any(c == "ban-concurrent-index-creation-in-transaction" for c, _, _ in sql_lint.check_large_table_indexes(["migrations/0033_bad_drop_concurrent.sql"], self.root)))
        self.assertEqual(sql_lint.check_large_table_indexes(["migrations/0034_good_prebuilt.sql"], self.root), [])
        self.assertEqual(sql_lint.run_squawk(["migrations/0034_good_prebuilt.sql"], self.root), [])
        self.assertTrue(any(c == "large-table-index-not-concurrent" for c, _, _ in sql_lint.check_large_table_indexes(["migrations/0035_quoted_large.sql"], self.root)))

        # Volatile default / GENERATED STORED / IDENTITY on large app and large mirror tables are refused.
        self.write_migration(
            "0036_volatile_app.sql",
            "SET search_path = public, pg_catalog;\n"
            "ALTER TABLE public.users ADD COLUMN trace_id UUID NOT NULL DEFAULT gen_random_uuid();\n"
            "ALTER TABLE public.users ADD COLUMN id_v7 UUID NOT NULL DEFAULT uuidv7();\n"
            "ALTER TABLE public.users ADD COLUMN email_len INT GENERATED ALWAYS AS (length(email)) STORED;\n",
        )
        self.write_migration(
            "0037_volatile_mirror.sql",
            "SET search_path = public, pg_catalog;\n"
            "ALTER TABLE public.mb_release ADD COLUMN token UUID NOT NULL DEFAULT gen_random_uuid();\n",
        )
        self.write_migration(
            "0038_safe_defaults.sql",
            "SET search_path = public, pg_catalog;\n"
            "ALTER TABLE public.users ADD COLUMN active BOOLEAN NOT NULL DEFAULT true;\n"
            "ALTER TABLE public.app_settings ADD COLUMN row_id UUID NOT NULL DEFAULT gen_random_uuid();\n"
            "ALTER TABLE public.mb_genre ADD COLUMN row_id UUID NOT NULL DEFAULT gen_random_uuid();\n",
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
        ])
        app_vol = sql_lint.check_large_table_indexes(["migrations/0036_volatile_app.sql"], self.root)
        self.assertEqual(len(app_vol), 3, app_vol)
        self.assertTrue(all(c == "large-table-volatile-default" for c, _, _ in app_vol))
        mirror_vol = sql_lint.check_large_table_indexes(["migrations/0037_volatile_mirror.sql"], self.root)
        self.assertEqual(len(mirror_vol), 1, mirror_vol)
        self.assertEqual(mirror_vol[0][0], "large-table-volatile-default")
        self.assertEqual(sql_lint.check_large_table_indexes(["migrations/0038_safe_defaults.sql"], self.root), [])

        # Quote-preserving normalization keeps string literal whitespace distinct.
        self.assertNotEqual(
            sql_lint.normalize_sql("SELECT 'a  b' AS label"),
            sql_lint.normalize_sql("SELECT 'a b' AS label"),
        )
        self.assertEqual(
            sql_lint.normalize_sql("SELECT   'a  b'   AS   label"),
            sql_lint.normalize_sql("SELECT 'a  b' AS label"),
        )

        extracted = sql_lint.extract_ddl_objects(
            "CREATE UNLOGGED TABLE public.private_library_admissions (id BIGINT);\n"
            "CREATE UNIQUE INDEX idx_pla ON public.private_library_admissions (id);\n"
            "CREATE INDEX ON public.private_library_admissions (id);\n"
        )
        self.assertIn(("table", "private_library_admissions"), extracted)
        self.assertIn(("index", "idx_pla"), extracted)
        self.assertNotIn(("index", "on"), extracted)

    def test_last_20_good_migrations_pass_all_rules(self):
        import time
        import tomllib
        sql_lint, rollback_safe = self._import_linter()
        manifest = tomllib.loads((REPO_ROOT / "migrations/manifest.toml").read_text(encoding="utf-8"))
        last_20 = [f"migrations/{entry['file']}" for entry in manifest["migration"][-20:]]
        self.assertEqual(len(last_20), 20)
        start = time.monotonic()
        squawk_problems = sql_lint.run_squawk(last_20, REPO_ROOT)
        index_problems = sql_lint.check_large_table_indexes(last_20, REPO_ROOT)
        rollback_problems = [
            (rel, rollback_safe.violations((REPO_ROOT / rel).read_text(encoding="utf-8")))
            for rel in last_20
            if rollback_safe.violations((REPO_ROOT / rel).read_text(encoding="utf-8"))
        ]
        elapsed = time.monotonic() - start
        self.assertLess(elapsed, 5.0, f"last 20 took {elapsed:.2f}s")
        self.assertEqual(squawk_problems, [])
        self.assertEqual(index_problems, [])
        self.assertEqual(rollback_problems, [])

    def test_staged_commit_enforces_all_custom_rules_and_only_checks_staged_changes(self):
        import os
        import shutil
        import time
        shutil.copy2(REPO_ROOT / ".squawk.toml", self.root / ".squawk.toml")
        scripts_dst = self.root / ".github/scripts"
        scripts_dst.mkdir(parents=True)
        for name in ("migration_sql_lint.py", "migration_rollback_safe.py"):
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

        def commit(msg):
            t0 = time.monotonic()
            res = subprocess.run(
                ["git", "commit", "-m", msg],
                cwd=self.root, text=True, capture_output=True, check=False,
            )
            return res, time.monotonic() - t0

        def ci_gate(ref):
            return self.run_gate("--base-ref", ref)

        # Unstaged bad migration must not block an unrelated staged commit.
        self.write_migration("0009_unstaged.sql", "DROP DATABASE nntunev2;\n")
        (schema_dir / "note.txt").write_text("ok\n", encoding="utf-8")
        self.git("add", "workers/api/src/note.txt")
        res_clean, dt_clean = commit("unrelated")
        self.assertEqual(res_clean.returncode, 0, res_clean.stdout + res_clean.stderr)
        self.assertLess(dt_clean, 5.0)
        (self.migrations / "0009_unstaged.sql").unlink()

        # Changed index in private_library_schema.sql without matching index migration is refused.
        (schema_dir / "private_library_schema.sql").write_text(
            "CREATE TABLE public.private_library_admissions (\n"
            "    invite_id BIGINT NOT NULL,\n"
            "    recipient_id TEXT NOT NULL,\n"
            "    track_id UUID NOT NULL,\n"
            "    PRIMARY KEY (invite_id, track_id)\n"
            ");\n"
            "CREATE INDEX ON public.private_library_admissions (track_id);\n"
            "CREATE INDEX ON public.private_library_admissions (recipient_id, track_id);\n",
            encoding="utf-8",
        )
        self.git("add", "workers/api/src/private_library_schema.sql")
        res_unapplied, dt_unapplied = commit("unapplied index schema")
        self.assertNotEqual(res_unapplied.returncode, 0)
        self.assertIn("unapplied-sql-file", res_unapplied.stderr)
        self.assertIn("recipient_id, track_id", res_unapplied.stderr)
        self.assertNotEqual(ci_gate(base_sha).returncode, 0)
        self.assertLess(dt_unapplied, 5.0)

        # Negative control 1: GRANT alone must NOT satisfy the index change (commit + CI).
        self.write_migration(
            "0002_grant_only.sql",
            "SET search_path = public, pg_catalog;\n"
            "GRANT SELECT ON public.private_library_admissions TO nntune_launch_runtime;\n",
        )
        self.write_manifest([
            self.manifest_entry("0001_legacy.sql", "app"),
            self.manifest_entry("0002_grant_only.sql", "app"),
        ])
        self.git("add", "migrations/0002_grant_only.sql", "migrations/manifest.toml")
        res_grant, _ = commit("grant only")
        self.assertNotEqual(res_grant.returncode, 0)
        self.assertIn("unapplied-sql-file", res_grant.stderr)
        self.assertNotEqual(ci_gate(base_sha).returncode, 0)

        # Negative control 2: unrelated ALTER TABLE ADD COLUMN must NOT satisfy the index change.
        self.write_migration(
            "0002_grant_only.sql",
            "SET search_path = public, pg_catalog;\n"
            "ALTER TABLE public.private_library_admissions ADD COLUMN audit_note TEXT;\n",
        )
        self.write_manifest([
            self.manifest_entry("0001_legacy.sql", "app"),
            self.manifest_entry("0002_grant_only.sql", "app"),
        ])
        self.git("add", "migrations/0002_grant_only.sql", "migrations/manifest.toml")
        res_alter, _ = commit("unrelated alter")
        self.assertNotEqual(res_alter.returncode, 0)
        self.assertIn("unapplied-sql-file", res_alter.stderr)
        self.assertNotEqual(ci_gate(base_sha).returncode, 0)

        # Negative control 3: CREATE INDEX on wrong columns must NOT satisfy (recipient_id, track_id).
        self.write_migration(
            "0002_grant_only.sql",
            "SET search_path = public, pg_catalog;\n"
            "CREATE INDEX IF NOT EXISTS pla_wrong_idx ON public.private_library_admissions (invite_id);\n",
        )
        self.write_manifest([
            self.manifest_entry("0001_legacy.sql", "app"),
            self.manifest_entry("0002_grant_only.sql", "app"),
        ])
        self.git("add", "migrations/0002_grant_only.sql", "migrations/manifest.toml")
        res_wrong_idx, _ = commit("wrong index columns")
        self.assertNotEqual(res_wrong_idx.returncode, 0)
        self.assertIn("unapplied-sql-file", res_wrong_idx.stderr)
        self.assertNotEqual(ci_gate(base_sha).returncode, 0)

        # Positive control 1: matching CREATE INDEX on (recipient_id, track_id) passes commit + CI.
        self.write_migration(
            "0002_grant_only.sql",
            "SET search_path = public, pg_catalog;\n"
            "CREATE INDEX IF NOT EXISTS pla_recipient_track_idx "
            "ON public.private_library_admissions (recipient_id, track_id);\n",
        )
        self.write_manifest([
            self.manifest_entry("0001_legacy.sql", "app"),
            self.manifest_entry("0002_grant_only.sql", "app"),
        ])
        self.git("add", "migrations/0002_grant_only.sql", "migrations/manifest.toml")
        res_applied, dt_applied = commit("applied index schema")
        self.assertEqual(res_applied.returncode, 0, res_applied.stdout + res_applied.stderr)
        self.assertEqual(ci_gate(base_sha).returncode, 0)
        self.assertLess(dt_applied, 5.0)

        # Positive control 2: prebuilt concurrent index on a large app table passes commit + CI.
        base_prebuilt = self.git("rev-parse", "HEAD").stdout.strip()
        self.write_migration(
            "0003_prebuilt_users.sql",
            "SET search_path = public, pg_catalog;\n"
            "-- concurrent-index-prebuilt: idx_users_email_prebuilt\n"
            "CREATE INDEX IF NOT EXISTS idx_users_email_prebuilt ON public.users (email);\n",
        )
        self.write_manifest([
            self.manifest_entry("0001_legacy.sql", "app"),
            self.manifest_entry("0002_grant_only.sql", "app"),
            self.manifest_entry("0003_prebuilt_users.sql", "app"),
        ])
        self.git("add", "migrations/0003_prebuilt_users.sql", "migrations/manifest.toml")
        res_prebuilt, _ = commit("prebuilt large table index")
        self.assertEqual(res_prebuilt.returncode, 0, res_prebuilt.stdout + res_prebuilt.stderr)
        self.assertEqual(ci_gate(base_prebuilt).returncode, 0)

        # Large-table non-CONCURRENT index without prebuilt ack is refused at commit.
        self.write_migration(
            "0004_lock.sql",
            "SET search_path = public, pg_catalog;\nCREATE INDEX idx_u_email ON public.users (email);\n",
        )
        self.write_manifest([
            self.manifest_entry("0001_legacy.sql", "app"),
            self.manifest_entry("0002_grant_only.sql", "app"),
            self.manifest_entry("0003_prebuilt_users.sql", "app"),
            self.manifest_entry("0004_lock.sql", "app"),
        ])
        self.git("add", "migrations/0004_lock.sql", "migrations/manifest.toml")
        res_idx, dt_idx = commit("blocking index")
        self.assertNotEqual(res_idx.returncode, 0)
        self.assertIn("large-table-index-not-concurrent", res_idx.stderr)
        self.assertLess(dt_idx, 5.0)

        # Breaking production reads (dropping column live code uses) is refused at commit.
        self.write_migration(
            "0004_lock.sql",
            "SET search_path = public, pg_catalog;\nALTER TABLE public.users DROP COLUMN email;\n",
        )
        self.write_manifest([
            self.manifest_entry("0001_legacy.sql", "app"),
            self.manifest_entry("0002_grant_only.sql", "app"),
            self.manifest_entry("0003_prebuilt_users.sql", "app"),
            self.manifest_entry("0004_lock.sql", "app"),
        ])
        self.git("add", "migrations/0004_lock.sql", "migrations/manifest.toml")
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


if __name__ == "__main__":
    unittest.main()
