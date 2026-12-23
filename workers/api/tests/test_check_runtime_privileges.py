"""Break the Worker's SQL or withhold a grant, and see the login check name the statement."""

import unittest
from pathlib import Path
from unittest import mock

import check_runtime_privileges as login

COUNT_TRACKS = '"SELECT count(*) FROM public.member_playlist_tracks WHERE playlist_id = $1"'
LEASES = "playback_leases, playback_lease_slots"
read_text = Path.read_text


class LoginCheck(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app, cls.mirror = cls.enterClassContext(login.databases())

    def broken(self, file, old, new):
        """The problems after one edit to a source file, and where the edited statement is."""
        path = login.SRC / file
        source = read_text(path)
        self.assertEqual(source.count(old), 1)

        def read(self, *args, **kwargs):
            return source.replace(old, new) if self == path else read_text(self, *args, **kwargs)

        with mock.patch.object(Path, "read_text", read):
            failures, _ = login.check(self.app, self.mirror)
        return failures, f"workers/api/src/{file}:{source[: source.index(old)].count(chr(10)) + 1}: "

    def assert_named(self, file, old, new, error):
        failures, place = self.broken(file, old, new)
        self.assertEqual(len(failures), 1, failures)
        self.assertTrue(failures[0].startswith(place + "not checked, because"), failures[0])
        self.assertIn(error, failures[0])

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
