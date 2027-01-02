import subprocess
import tempfile
import unittest
from pathlib import Path

import migration_rollback_safe as safe


def reasons(sql: str) -> list[str]:
    return [reason for reason, _ in safe.violations(sql)]


class ViolationTests(unittest.TestCase):
    def test_additive_changes_are_allowed(self):
        self.assertEqual(reasons("""
            CREATE TABLE plays (id uuid PRIMARY KEY, at timestamptz NOT NULL DEFAULT now());
            ALTER TABLE users ADD COLUMN nickname text;
            ALTER TABLE users ADD COLUMN tier text NOT NULL DEFAULT 'free', ADD COLUMN seq bigint GENERATED ALWAYS AS IDENTITY;
            ALTER TABLE users ADD CONSTRAINT users_tier CHECK (tier IS NOT NULL);
            ALTER TABLE users ALTER COLUMN tier DROP NOT NULL;
            ALTER TABLE users DROP CONSTRAINT users_tier;
            ALTER TABLE users RENAME CONSTRAINT a TO b;
            CREATE INDEX plays_at ON plays (at);
            ALTER TABLE users ADD COLUMN note text CHECK (note <> 'not null');
            -- DROP TABLE commented_out;
        """), [])

    def test_destructive_changes_are_refused(self):
        cases = {
            "DROP TABLE IF EXISTS public.old_things;": "DROP TABLE",
            "ALTER TABLE users DROP COLUMN legacy;": "DROP COLUMN",
            "ALTER TABLE users DROP legacy;": "DROP COLUMN",
            "ALTER TABLE users RENAME TO members;": "ALTER TABLE ... RENAME",
            "ALTER TABLE users RENAME COLUMN a TO b;": "ALTER TABLE ... RENAME",
            "ALTER TABLE users ALTER COLUMN a SET NOT NULL;": "SET NOT NULL",
            "ALTER TABLE users ALTER COLUMN a TYPE INT;": "ALTER COLUMN TYPE",
            "ALTER TABLE users ADD COLUMN a text NOT NULL;": "ADD COLUMN NOT NULL without DEFAULT",
            "DROP VIEW IF EXISTS public.mb_search_track;": "DROP VIEW",
            "DROP MATERIALIZED VIEW public.mb_search_track;": "DROP VIEW",
            "ALTER MATERIALIZED VIEW public.mb_search_track RENAME TO old_track;": "ALTER VIEW ... RENAME",
            "DROP FUNCTION IF EXISTS public.mb_refresh_search();": "DROP FUNCTION",
            "ALTER FUNCTION public.mb_refresh_search() RENAME TO old_refresh;": "ALTER FUNCTION ... RENAME",
            "ALTER FUNCTION public.mb_refresh_search RENAME TO old_refresh;": "ALTER FUNCTION ... RENAME",
            "DROP TYPE IF EXISTS public.plan_tier;": "DROP TYPE",
            "ALTER TYPE public.plan_tier RENAME VALUE 'plus' TO 'pro';": "ALTER TYPE ... RENAME",
        }
        for sql, reason in cases.items():
            with self.subTest(sql=sql):
                self.assertEqual(reasons(sql), [reason])

    def test_drop_names_the_object(self):
        self.assertEqual(safe.violations("ALTER TABLE users DROP COLUMN IF EXISTS legacy_flag;"),
                         [("DROP COLUMN", "legacy_flag")])
        self.assertEqual(safe.violations("DROP TABLE old_things;"), [("DROP TABLE", "old_things")])

    def test_drop_table_names_every_table_in_the_list(self):
        self.assertEqual(safe.violations("DROP TABLE IF EXISTS public.old_things, \"public\".tracks CASCADE;"),
                         [("DROP TABLE", "old_things"), ("DROP TABLE", "tracks")])
        self.assertEqual(
            safe.violations('DROP FUNCTION IF EXISTS public.fn_one(int, text), "public".fn_two(bigint) CASCADE;'),
            [("DROP FUNCTION", "fn_one"), ("DROP FUNCTION", "fn_two")],
        )

    def test_ddl_inside_a_do_block_is_still_refused(self):
        rename = """DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM information_schema.columns WHERE column_name = 'mbid') THEN
        ALTER TABLE public.tracks RENAME COLUMN mbid TO recording_id;
    END IF;
END $$;"""
        self.assertEqual(reasons(rename), ["ALTER TABLE ... RENAME"])
        drop = "DO $$ BEGIN DROP TABLE IF EXISTS public.tracks; ALTER TABLE users DROP COLUMN legacy; END $$;"
        self.assertEqual(safe.violations(drop), [("DROP TABLE", "tracks"), ("DROP COLUMN", "legacy")])
        self.assertEqual(safe.violations("DO $$ BEGIN EXECUTE 'DROP VIEW library'; END $$;"),
                         [("DROP VIEW", "library")])

    def test_ddl_inside_a_do_block_with_a_quoted_language_is_refused(self):
        sql = 'DO LANGUAGE "plpgsql" $$ BEGIN DROP TABLE public.retired; END $$;'
        self.assertEqual(safe.violations(sql), [("DROP TABLE", "retired")])

    def test_function_body_checks_ddl_and_ignores_literal_text(self):
        sql = """CREATE FUNCTION retire() RETURNS void LANGUAGE plpgsql AS $fn$
        BEGIN
            RAISE NOTICE 'Example: DROP VIEW library;';
            DROP VIEW retired;
        END
        $fn$;"""
        self.assertEqual(safe.violations(sql), [("DROP VIEW", "retired")])


class RepositoryTests(unittest.TestCase):
    def run_git(self, root: Path, *args: str) -> None:
        subprocess.run(["git", "-C", str(root), *args], check=True, capture_output=True)

    def repo(self, code: str, migration: str) -> Path:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.run_git(root, "init", "-q", "-b", "main")
        self.run_git(root, "config", "user.email", "ci@example.invalid")
        self.run_git(root, "config", "user.name", "ci")
        (root / "workers/api").mkdir(parents=True)
        (root / "migrations").mkdir()
        (root / "workers/api/lib.rs").write_text(code)
        self.run_git(root, "add", ".")
        self.run_git(root, "commit", "-q", "-m", "base")
        (root / "migrations/0002_change.sql").write_text(migration)
        self.run_git(root, "add", ".")
        self.run_git(root, "commit", "-q", "-m", "change")
        return root

    def test_drop_of_a_name_the_base_still_uses_is_refused(self):
        root = self.repo("SELECT legacy_flag FROM users", "ALTER TABLE users DROP COLUMN legacy_flag;")
        self.assertEqual(len(safe.check(root, "HEAD~1")), 1)

    def test_drop_text_in_literals_and_comments_is_allowed_even_for_a_live_view(self):
        root = self.repo("SELECT id FROM library", """
            COMMENT ON VIEW public.library IS 'Example: DROP VIEW library;';
            SELECT $doc$DROP VIEW library;$doc$;
            SELECT E'It\\'s an example: DROP VIEW library;';
            /* outer /* nested */ DROP VIEW library; */
            DO $$ BEGIN
                RAISE NOTICE 'Example: DROP VIEW library;';
                /* outer /* nested */ DROP VIEW library; */
            END $$;
        """)
        self.assertEqual(safe.check(root, "HEAD~1"), [])

    def test_drop_of_a_name_the_base_no_longer_uses_is_allowed(self):
        root = self.repo("SELECT id FROM users", "ALTER TABLE users DROP COLUMN legacy_flag;")
        self.assertEqual(safe.check(root, "HEAD~1"), [])

    def test_drop_of_a_name_the_base_uses_is_refused_in_any_list_position(self):
        root = self.repo("SELECT id FROM tracks", "DROP TABLE IF EXISTS old_things, tracks;")
        self.assertEqual(len(safe.check(root, "HEAD~1")), 1)

    def test_rename_is_always_refused(self):
        root = self.repo("SELECT id FROM users", "ALTER TABLE users RENAME COLUMN a TO b;")
        self.assertEqual(len(safe.check(root, "HEAD~1")), 1)

    def test_conditional_rename_is_refused(self):
        root = self.repo("SELECT id FROM users", """DO $$ BEGIN
            IF EXISTS (SELECT 1 FROM users) THEN ALTER TABLE users RENAME COLUMN a TO b; END IF;
        END $$;""")
        self.assertEqual(len(safe.check(root, "HEAD~1")), 1)

    def test_a_changed_or_renamed_pending_migration_is_checked_too(self):
        for name in ("0002_change.sql", "0003_renamed.sql"):
            with self.subTest(name=name):
                root = self.repo("SELECT label FROM users", "ALTER TABLE users ADD COLUMN label text;\n" * 20)
                (root / "migrations/0002_change.sql").rename(root / "migrations" / name)
                with (root / "migrations" / name).open("a") as migration:
                    migration.write("ALTER TABLE users ALTER COLUMN label SET NOT NULL;\n")
                self.run_git(root, "add", "-A")
                self.run_git(root, "commit", "-q", "-m", "edit")
                self.assertEqual(safe.check(root, "HEAD~1"), [f"migrations/{name}: SET NOT NULL"])

    def test_a_failed_search_is_not_an_unused_name(self):
        root = self.repo("SELECT id FROM users", "SELECT 1;")
        self.assertFalse(safe.used_at_base(root, "HEAD~1", "legacy_flag"))
        with self.assertRaises(subprocess.CalledProcessError):
            safe.used_at_base(root, "missing", "legacy_flag")


if __name__ == "__main__":
    unittest.main()
