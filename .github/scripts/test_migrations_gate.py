import hashlib
import pathlib
import shutil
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

    def edit(self, before, after, target="app"):
        """Run the gate on an edit of a migration that is on the base already."""
        header = "SET search_path = public, pg_catalog;\n"
        with self.subTest(before=before, after=after, target=target):
            for path in (self.root / ".git", self.migrations):
                shutil.rmtree(path, ignore_errors=True)
            self.migrations.mkdir()
            self.write_migration("0001_first.sql", header + before)
            self.write_manifest([self.manifest_entry("0001_first.sql")])
            base_ref = self.init_git_base()
            self.write_migration("0001_first.sql", header + after)
            self.write_manifest([self.manifest_entry("0001_first.sql", target)])
            yield self.run_gate("--base-ref", base_ref)

    def test_a_refused_drop_can_be_postponed_when_everything_else_stays(self):
        add = "ALTER TABLE users ADD COLUMN reader_key text;\n"
        keep = "ALTER TABLE users ALTER COLUMN legacy DROP NOT NULL;\n"
        for before, after in (
            ("ALTER TABLE users DROP COLUMN legacy;", keep),
            (add + "ALTER TABLE users DROP COLUMN legacy;", add + keep),
            ("ALTER TABLE users ADD COLUMN reader_key numeric(9, 2), DROP COLUMN legacy;",
             "ALTER TABLE users ADD COLUMN reader_key numeric(9, 2), ALTER COLUMN legacy DROP NOT NULL;"),
            ("alter table if exists only public.users drop if exists legacy cascade;",
             "ALTER TABLE IF EXISTS ONLY public.users ALTER COLUMN legacy DROP NOT NULL; -- postponed"),
            ('ALTER TABLE users DROP COLUMN "Legacy", DROP COLUMN other;',
             'ALTER TABLE users ALTER COLUMN "Legacy" DROP NOT NULL, DROP COLUMN other;'),
            (add + "DROP TABLE IF EXISTS old_users CASCADE;", add),
        ):
            for result in self.edit(before, after):
                self.assertEqual(0, result.returncode, result.stdout + result.stderr)
                self.assertIn("::warning::0001_first.sql: a drop is postponed", result.stdout)

    def test_a_postponed_drop_takes_nothing_else_with_it(self):
        add = "ALTER TABLE users ADD COLUMN reader_key text;\n"
        drop = "ALTER TABLE users DROP COLUMN legacy;\n"
        keep = "ALTER TABLE users ALTER COLUMN legacy DROP NOT NULL;\n"
        backfill = "UPDATE users SET reader_key = 'a b';\n"
        for before, after in (
            (add + drop, ""),
            (add + drop, keep),
            ("ALTER TABLE users ADD COLUMN reader_key text, DROP COLUMN legacy;", ""),
            ("ALTER TABLE users ADD COLUMN reader_key text, DROP COLUMN legacy;", keep),
            (add + drop, add),  # The new code leaves the column out, so NOT NULL would refuse its rows.
            (add + drop, add + "ALTER TABLE users ALTER COLUMN other DROP NOT NULL;"),
            (add + backfill + drop, add + keep),
            (add + backfill + drop, add + backfill.replace("a b", "a  b") + keep),
            (add + backfill + drop, add + backfill.replace("a b", "A B") + keep),
            (add + backfill + drop, backfill + add + keep),
            (add + drop, add.replace("text", "int") + keep),
            (drop, keep + backfill),
            (add, "-- a new comment\n" + add),
            ("ALTER TABLE users DROP CONSTRAINT legacy;", "ALTER TABLE users ALTER COLUMN legacy DROP NOT NULL;"),
            ("ALTER TABLE users ALTER COLUMN legacy DROP DEFAULT;",
             "ALTER TABLE users ALTER COLUMN legacy ALTER COLUMN DEFAULT DROP NOT NULL;"),
            ("DO $$ BEGIN DROP TABLE a; CREATE TABLE b (id int); END $$;", ""),
            ("INSERT INTO notes VALUES ('a; DROP TABLE b; c');", "INSERT INTO notes VALUES ('a;  c');"),
            ("DROP VIEW a;", ""),
        ):
            for result in self.edit(before, after):
                self.assert_violation(result, "applied-edited", "0001_first.sql")
        for result in self.edit(drop, keep, target="mirror"):
            self.assertEqual(1, result.returncode, result.stdout + result.stderr)
            self.assertIn("applied-edited: 0001_first.sql: manifest target", result.stdout)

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

if __name__ == "__main__":
    unittest.main()
