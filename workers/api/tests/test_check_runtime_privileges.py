"""Break the Worker's SQL or withhold a grant, and see the login check name the statement."""

import contextlib
import unittest
from pathlib import Path
from unittest import mock

import check_runtime_privileges as login

COUNT_PLAYLISTS = '"SELECT count(*) FROM public.member_playlists WHERE user_id = $1"'
COUNT_TRACKS = '"SELECT count(*) FROM public.member_playlist_entries WHERE playlist_id = $1"'
LEASES = "playback_leases, playback_lease_slots"
ARTIST = "SELECT name FROM mb_pruned.mb_artist_lookup(ARRAY[$1::text::uuid])"
ARTISTS_LIKE = "SELECT mbid FROM mb_pruned.mb_artist_like($1)"
BARCODES = ("SELECT r.title FROM mb_release_barcode b "
            "CROSS JOIN LATERAL mb_pruned.mb_release_lookup(ARRAY[b.release_mbid]) r WHERE b.barcode = $1")
read_text = Path.read_text


class LoginCheck(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app, cls.mirror = cls.enterClassContext(login.databases())

    @contextlib.contextmanager
    def edited(self, file: str, old: str, new: str):
        """Read one source file with an edit, and give the line of the edited statement."""
        path = login.SRC / file
        source = read_text(path)
        self.assertEqual(source.count(old), 1)

        def read(self, *args, **kwargs):
            return source.replace(old, new) if self == path else read_text(self, *args, **kwargs)

        with mock.patch.object(Path, "read_text", read):
            yield source[: source.index(old)].count("\n") + 1

    def refused(self, *added: str) -> tuple[dict[str, str], list[str]]:
        """Put these statements in the Worker, and give the failure each one gets, and the others."""
        with self.edited("member_playlists.rs", COUNT_PLAYLISTS, "\n".join(f'"{sql}",' for sql in added)) as line:
            failures, _ = login.check(self.app, self.mirror)
        names = [f"workers/api/src/member_playlists.rs:{line + index}: " for index in range(len(added))]
        own = {sql: "".join(failure for failure in failures if failure.startswith(name))
               for sql, name in zip(added, names, strict=True)}
        return own, [failure for failure in failures if not failure.startswith(tuple(names))]

    def change(self, url: str, sql: str, undo: str):
        login.psql(url, "-c", sql)
        self.addCleanup(login.psql, url, "-c", undo)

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

    def test_only_the_publication_writer_may_be_refused_receipts(self):
        table = "nntune_publication_receipts_v1"
        self.change(self.app, f"REVOKE SELECT ON {table} FROM {login.ROLE}",
                    f"GRANT SELECT ON {table} TO {login.ROLE}")
        read = f"SELECT claim FROM public.{table}"
        own, others = self.refused(read)
        self.assertIn(f"no privilege for table {table}", own[read])
        self.assertEqual(len(others), 1, others)
        self.assertIn("request_fulfilment/placement_gate.rs", others[0])
        self.assertIn(f"no privilege for table {table}", others[0])

    def test_duplicate_or_edited_receipt_insert_is_not_exempt(self):
        file = "request_fulfilment/placement_gate.rs"
        insert = next(sql for name, _, sql in login.statements()
                      if name == file and sql.startswith("INSERT INTO public.nntune_publication_receipts_v1"))
        for case, new, count in (("copy", f'{insert}"; const COPY: &str = "{insert}', 1),
                                 ("edit", insert + " RETURNING claim", 2)):
            with self.subTest(case), self.edited(file, insert, new):
                failures, _ = login.check(self.app, self.mirror)
                self.assertEqual(len(failures), count, failures)
                self.assertIn("no privilege for table nntune_publication_receipts_v1", failures[0])

    def test_a_grant_ends_the_exception_for_the_receipt_writer(self):
        table = "nntune_publication_receipts_v1"
        self.change(self.app, f"GRANT INSERT ON {table} TO {login.ROLE}",
                    f"REVOKE INSERT ON {table} FROM {login.ROLE}")
        failures, _ = login.check(self.app, self.mirror)
        self.assertEqual(len(failures), 1, failures)
        self.assertIn("remove it from WRITER_STATEMENTS", failures[0])

    def test_a_tuple_macro_plans_each_query_at_the_call_site(self):
        file = "catalogue.rs"
        call = "Self::Recording => entity_queries!("
        with self.edited(file, call, call) as line:
            queries = [sql for name, row, sql in login.statements() if (name, row) == (file, line)]
        self.assertEqual(len(queries), 4, queries)
        self.assertIn("FROM mb_recording WHERE", queries[0])
        self.assertIn("FROM mb_pruned.mb_recording_lookup(ARRAY[$1::text::uuid])", queries[1])
        self.assertIn("JOIN mb_recording e", queries[2])
        self.assertIn("mb_pruned.mb_recording_lookup(ARRAY[r.recording_mbid])", queries[3])

        with self.edited(file, '"ARRAY[r.recording_mbid]"', '"ARRAY[r.recording_mbid::uuid]"'):
            failures, _ = login.check(self.app, self.mirror)
        self.assertEqual(len(failures), 2, failures)
        self.assertTrue(failures[0].startswith(f"workers/api/src/{file}:{line}: "), failures)
        self.assertIn("no privilege for table mb_recording_redirect", failures[0])
        self.assertIn("remove it from ASKED_FIRST", failures[1])

    def test_only_the_read_that_asks_first_may_be_refused(self):
        guarded = 'redirect_sql!("mb_recording", "recording_mbid")'
        refused = "no privilege for table mb_recording_redirect"
        before = "const STATE_READABLE_SQL"
        for case, old, new, problems in (
            ("another read", before, f'const X: &str = "SELECT old_mbid FROM mb_recording_redirect";\n{before}', 1),
            ("a copy", before, f"const X: &str = {guarded};\n{before}", 1),
        ):
            with self.subTest(case), self.edited("catalogue.rs", old, new):
                failures, _ = login.check(self.app, self.mirror)
                self.assertEqual(len(failures), problems, failures)
                self.assertTrue(failures[0].startswith("workers/api/src/catalogue.rs:"), failures[0])
                self.assertIn(refused, failures[0])

    def test_a_grant_ends_the_exception_for_the_read_that_asks_first(self):
        login.psql(self.mirror, "-c", f"GRANT SELECT ON mb_recording_redirect TO {login.MIRROR_ROLE}")
        self.addCleanup(login.psql, self.mirror, "-c",
                        f"REVOKE SELECT ON mb_recording_redirect FROM {login.MIRROR_ROLE}")
        failures, _ = login.check(self.app, self.mirror)
        self.assertEqual(len(failures), 2, failures)
        for failure in failures:
            self.assertIn("remove it from ASKED_FIRST", failure)

    def test_the_import_lookup_needs_every_table_it_reads(self):
        lookup, = [line for file, line, sql in login.statements()
                   if file == "playlist_import.rs" and sql.startswith("WITH want ")]
        for table in ("mb_artist", "mb_release", "mb_track", "mb_recording", "mb_release_info",
                      "mb_recording_display_title"):
            with self.subTest(table):
                login.psql(self.mirror, "-c", f"REVOKE SELECT ON {table} FROM {login.MIRROR_ROLE}")
                self.addCleanup(login.psql, self.mirror, "-c", f"GRANT SELECT ON {table} TO {login.MIRROR_ROLE}")
                failures, _ = login.check(self.app, self.mirror)
                self.doCleanups()
                self.assertIn(f"workers/api/src/playlist_import.rs:{lookup}: production answers 5xx here, the API's mirror "
                              f"login has no privilege for table {table}.", "\n".join(failures))

    def test_the_playback_writes_need_insert(self):
        login.psql(self.app, "-c", f"REVOKE INSERT ON {LEASES} FROM {login.ROLE}")
        self.addCleanup(login.psql, self.app, "-c", f"GRANT INSERT ON {LEASES} TO {login.ROLE}")
        failures, _ = login.check(self.app, self.mirror)
        writes = [line for file, line, sql in login.statements() if file == "playback.rs" and sql.startswith("INSERT")]
        self.assertEqual(len(writes), 4)
        self.assertEqual([failure.split(": ")[0] for failure in failures],
                         [f"workers/api/src/playback.rs:{line}" for line in writes])
        for failure in failures:
            self.assertIn("has no privilege for table playback_lease", failure)

    def test_the_mirror_clears_nothing_outside_its_own_schemas(self):
        self.change(self.mirror, "CREATE SCHEMA only_here; CREATE TABLE only_here.t (); CREATE TABLE both_have (); "
                    "CREATE FUNCTION only_here.f() RETURNS int LANGUAGE sql RETURN 1; "
                    f"GRANT SELECT ON only_here.t, both_have TO {login.MIRROR_ROLE}",
                    "DROP SCHEMA only_here CASCADE; DROP TABLE both_have")
        self.change(self.app, "CREATE TABLE both_have ()", "DROP TABLE both_have")
        wrong = {
            "SELECT count(*) FROM only_here.t": "mirror login has no privilege for schema only_here",
            "SELECT count(*) FROM only_here.f()": "mirror login has no privilege for schema only_here",
            f"{ARTIST}, only_here.t": "mirror login has no privilege for schema only_here",
            f"{ARTIST}, only_here.f()": "mirror login has no privilege for schema only_here",
            "SELECT count(*) FROM mb_prunned.mb_artist": 'relation "mb_prunned.mb_artist" does not exist',
            ARTIST.replace("mb_pruned", "mb_prunned"): 'schema "mb_prunned" does not exist',
            f"{ARTIST}, nowhere.t": 'relation "nowhere.t" does not exist',
            f"{ARTIST}, nowhere.f()": 'schema "nowhere" does not exist',
            f"{ARTIST}, public.member_playlists": 'relation "public.member_playlists" does not exist',
            "SELECT count(*) FROM both_have": f"{login.ROLE} has no privilege for table both_have",
            ARTIST.replace("_lookup", "_lokup"): "function mb_pruned.mb_artist_lokup(uuid[]) does not exist",
            ARTIST.replace("name", "bad_column"): 'column "bad_column" does not exist',
        }
        own, others = self.refused(ARTIST, ARTISTS_LIKE, BARCODES, *wrong)
        self.assertEqual(others, [])
        self.assertEqual([own.pop(sql) for sql in (ARTIST, ARTISTS_LIKE, BARCODES)], ["", "", ""])
        for sql, error in wrong.items():
            self.assertIn(error, own[sql])

        # Once the login may use the schema, the statement plans there. So the access itself is the failure.
        login.psql(self.mirror, "-c", f"GRANT USAGE ON SCHEMA only_here TO {login.MIRROR_ROLE}")
        own, others = self.refused(f"{ARTIST}, only_here.t")
        self.assertEqual(list(own.values()), [""])
        self.assertEqual(len(others), 1, others)
        self.assertIn("mirror login can use schema only_here", others[0])

    def test_a_packed_statement_needs_the_schema_and_its_tables(self):
        self.change(self.mirror, f"REVOKE USAGE ON SCHEMA mb_pruned FROM {login.MIRROR_ROLE}", login.PACKED_GRANTS[0])
        own, others = self.refused(ARTIST)
        self.assertIn("mirror login has no privilege for schema mb_pruned", own[ARTIST])
        lookups = [failure for failure in others if failure.startswith("containers/mb-import/prune-mirror.sql: ")]
        self.assertEqual(len(lookups), len(login.LOOKUPS), others)
        self.doCleanups()
        self.change(self.mirror, f"REVOKE SELECT ON mb_pruned.mb_artist_pages FROM {login.MIRROR_ROLE}",
                    login.PACKED_GRANTS[1])
        self.assertIn("mirror login has no privilege for table mb_artist_pages", self.refused(ARTIST)[0][ARTIST])

    def test_a_table_that_only_a_lookup_opens_is_named(self):
        self.change(self.mirror, f"REVOKE SELECT ON mb_pruned.mb_title_trigrams FROM {login.MIRROR_ROLE}",
                    login.PACKED_GRANTS[1])
        own, others = self.refused(ARTISTS_LIKE)
        self.assertEqual(own[ARTISTS_LIKE], "", "planning now sees this, so the lookups may not be needed")
        self.assertEqual([failure.split("mb_pruned.")[1].split("(")[0] for failure in others],
                         ["mb_artist_like", "mb_release_like", "mb_artist_search", "mb_release_first",
                          "mb_release_search", "mb_recording_search"])
        for failure in others:
            self.assertIn("permission denied for table mb_title_trigrams", failure)

    def test_the_lookups_find_something_and_read_every_packed_table(self):
        counts = login.psql(self.mirror, script="".join(f"{query};" for query in login.lookup_queries())).split()
        self.assertEqual([call for call, count in zip(login.LOOKUPS, counts, strict=True) if count == "0"], [])
        tables = login.psql(self.mirror, "-c", "SELECT relname FROM pg_class WHERE relkind = 'r' "
                            "AND relnamespace = 'mb_pruned'::regnamespace ORDER BY 1").split()
        self.assertIn("mb_title_trigrams", tables)
        unread = []
        for table in tables:
            self.change(self.mirror, f"REVOKE SELECT ON mb_pruned.{table} FROM {login.MIRROR_ROLE}",
                        login.PACKED_GRANTS[1])
            if not any(table in message for _, (_, message) in login.lookups(self.mirror)):
                unread.append(table)
            self.doCleanups()
        # The Worker reads the checkpoint of the row layout, and no lookup reads this copy of it.
        # The packed views read the overlays with their owner’s privileges. Revoking the
        # login’s access to the underlying tables leaves those view reads available.
        self.assertEqual(unread, ["delta_recording_credit", "delta_recording_display_title",
                                  "delta_release_barcode", "mb_cc0_refresh_state"])
        for view in ("mb_recording_display_title", "mb_release_barcode"):
            self.change(self.mirror, f"REVOKE SELECT ON mb_pruned.{view} FROM {login.MIRROR_ROLE}",
                        login.PACKED_GRANTS[1])
            self.assertTrue(any(f"has no privilege for view {view}" in failure
                                for failure in self.refused()[1]))
            self.doCleanups()


if __name__ == "__main__":
    unittest.main()
