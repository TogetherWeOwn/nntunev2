"""Break the Worker's SQL or withhold a grant, and see the login check name the statement."""

import contextlib
import unittest
from pathlib import Path
from unittest import mock

import check_runtime_privileges as login

COUNT_PLAYLISTS = '"SELECT count(*) FROM public.member_playlists WHERE user_id = $1"'
COUNT_TRACKS = '"SELECT count(*) FROM public.member_playlist_tracks WHERE playlist_id = $1"'
LEASES = "playback_leases, playback_lease_slots"
read_text = Path.read_text


class LoginCheck(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app, cls.mirror = cls.enterClassContext(login.databases())

    @contextlib.contextmanager
    def edited(self, file, old, new):
        """Read one source file with an edit, and give the line of the edited statement."""
        path = login.SRC / file
        source = read_text(path)
        self.assertEqual(source.count(old), 1)

        def read(self, *args, **kwargs):
            return source.replace(old, new) if self == path else read_text(self, *args, **kwargs)

        with mock.patch.object(Path, "read_text", read):
            yield source[: source.index(old)].count("\n") + 1

    def assert_named(self, file, old, new, error):
        with self.edited(file, old, new) as line:
            failures, _ = login.check(self.app, self.mirror)
        self.assertEqual(len(failures), 1, failures)
        self.assertTrue(failures[0].startswith(f"workers/api/src/{file}:{line}: not checked, because"), failures[0])
        self.assertIn(error, failures[0])

    def test_only_a_verb_by_itself_is_not_a_statement(self):
        for text in ("DELETE", "insert", " Delete\n", "SELECTED 1", "update_failed"):
            self.assertIsNone(login.STATEMENT.match(text), text)
        for text in ("SELECT 1", "SELECT\n1", "SELECT/* a */ 1", "SELECT--a\n1", "SELECT(1)", "SELECT*FROM t",
                     "SELECT'a'", "SELECT$1", "SELECT-1", "-- a\nSELECT 1", "/* a\nb */ SELECT 1",
                     "with a AS (SELECT 1) SELECT 1"):
            self.assertIsNotNone(login.STATEMENT.match(text), text)

    def test_a_comment_right_after_the_verb_is_read_and_planned(self):
        text = COUNT_PLAYLISTS.replace("SELECT ", "SELECT/* total */ ")
        with self.edited("member_playlists.rs", COUNT_PLAYLISTS, text) as line:
            self.assertIn(("member_playlists.rs", line, text.strip('"')), list(login.statements()))
            self.assertEqual(login.check(self.app, self.mirror)[0], [])

    def test_a_wrong_column_after_a_comment_is_named(self):
        for query in (COUNT_PLAYLISTS, COUNT_TRACKS):
            self.assert_named("member_playlists.rs", query,
                              query.replace("SELECT count(*)", "SELECT/* total */ count(bad_column)"),
                              'column "bad_column" does not exist')

    def test_a_wrong_column_is_named(self):
        self.assert_named("member_playlists.rs", COUNT_TRACKS, COUNT_TRACKS.replace("count(*)", "count(bad_column)"),
                          'column "bad_column" does not exist')

    def test_a_syntax_error_is_named(self):
        self.assert_named("member_playlists.rs", COUNT_TRACKS, COUNT_TRACKS.replace("FROM", "FORM"),
                          'syntax error at or near "public"')

    def test_an_edit_ends_the_exception_even_when_the_error_stays_the_same(self):
        self.assert_named("handlers.rs", "WHERE {} LIMIT 128 FOR UPDATE", "WHERE {} LIMTI 128 FOR UPDATE",
                          'syntax error at or near "{"')

    def test_another_error_ends_the_exception(self):
        expected = [("another error", why, names) for _, why, names in login.UNPLANNED]
        with mock.patch.object(login, "UNPLANNED", expected):
            failures, _ = login.check(self.app, self.mirror)
        self.assertEqual(len(failures), sum(len(names.split()) for _, _, names in expected))

    def test_the_playback_writes_need_insert(self):
        login.psql(self.app, "-c", f"REVOKE INSERT ON {LEASES} FROM {login.ROLE}")
        self.addCleanup(login.psql, self.app, "-c", f"GRANT INSERT ON {LEASES} TO {login.ROLE}")
        failures, _ = login.check(self.app, self.mirror)
        writes = [line for file, line, sql in login.statements() if file == "playback.rs" and sql.startswith("INSERT")]
        self.assertEqual(len(writes), 3)
        self.assertEqual([failure.split(": ")[0] for failure in failures],
                         [f"workers/api/src/playback.rs:{line}" for line in writes])
        for failure in failures:
            self.assertIn("has no privilege for table playback_lease", failure)


if __name__ == "__main__":
    unittest.main()
