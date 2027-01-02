"""Put past mistakes back in the API's mirror SQL, and see the check refuse them and accept correct statements."""

import contextlib
import re
import unittest
from pathlib import Path
from unittest import mock

import check_mirror_statements as mirror
import check_runtime_privileges as login

ALBUMS = "catalogue_search/albums.sql"
CREDIT_INDEX = "mb_recording_credit_artist_idx"
read_text = Path.read_text
# Word for word from the commit that brought each one in.
ALBUM_ARTIST_PAST = {
    "ad557163b tracks_list_statement (#888)":
        "SELECT t.release_mbid::text AS release_mbid, t.recording_mbid::text AS recording_mbid, "
        "rec.title, rec.duration_ms, t.medium_no, t.track_no, r.title AS release_title, "
        "r.artist_mbid::text AS artist_mbid, a.name AS artist_name "
        "FROM mb_track t JOIN mb_recording rec ON rec.mbid = t.recording_mbid "
        "JOIN mb_release r ON r.mbid = t.release_mbid LEFT JOIN mb_artist a ON a.mbid = r.artist_mbid "
        "JOIN unnest($1::uuid[], $2::uuid[]) AS p(rel, rec) ON t.release_mbid = p.rel AND t.recording_mbid = p.rec "
        "ORDER BY t.release_mbid ASC, t.medium_no ASC, t.track_no ASC LIMIT $3",
    "524b10c78 RECORDING_TARGET_SQL (#2571)":
        "SELECT rec.title, a.name AS artist_name FROM mb_recording rec "
        "LEFT JOIN mb_release r ON r.mbid = rec.release_mbid "
        "LEFT JOIN mb_artist a ON a.mbid = r.artist_mbid WHERE rec.mbid = $1::text::uuid",
}
SLOW = {
    "a text column without an index": "SELECT recording_mbid FROM mb_recording_credit WHERE credited_name = $1",
    "a page that finds too few rows to stop early":
        "SELECT recording_mbid FROM mb_recording_credit WHERE credited_name = $1 ORDER BY recording_mbid LIMIT 10",
    "whether any row matches an unindexed filter":
        "SELECT EXISTS (SELECT 1 FROM mb_recording_credit WHERE credited_name = $1)",
    "a scalar subquery limited after an unindexed filter":
        "SELECT (SELECT title FROM mb_release WHERE lower(title) = $1 LIMIT 1)",
    "a sort before the limit": "SELECT mbid FROM mb_release ORDER BY title LIMIT 10",
    "a count of everything": "SELECT count(*) FROM mb_track",
    "a table that is read only by its key today": "SELECT mbid FROM mb_area WHERE name = $1",
}
CORRECT = {
    "one row by its key": "SELECT title FROM mb_recording WHERE mbid = $1::text::uuid",
    "a page by key": "SELECT mbid FROM mb_release WHERE mbid > $1::text::uuid ORDER BY mbid LIMIT 100",
    "a page by key with an outer join":
        "SELECT r.mbid, a.name FROM mb_release r LEFT JOIN mb_artist a ON a.mbid = r.artist_mbid ORDER BY r.mbid LIMIT 100",
    "a page by key with an inner join, whose foreign key always matches":
        "SELECT r.mbid, a.name FROM mb_release r JOIN mb_artist a ON a.mbid = r.artist_mbid ORDER BY r.mbid LIMIT 100",
    "a page by key that leaves some rows out":
        "SELECT mbid FROM mb_release WHERE mbid > $1::text::uuid AND title <> '' ORDER BY mbid LIMIT 100",
    "a page by two keys": "SELECT recording_mbid FROM mb_track WHERE (release_mbid, medium_no) > ($1::text::uuid, $2) "
                          "ORDER BY release_mbid, medium_no LIMIT 100",
    "a page taken first and joined after":
        "SELECT r.mbid, a.name FROM (SELECT mbid, artist_mbid FROM mb_release WHERE mbid > $1::text::uuid ORDER BY mbid "
        "LIMIT 100) r JOIN mb_artist a ON a.mbid = r.artist_mbid",
    "whether any row matches an indexed filter":
        "SELECT EXISTS (SELECT 1 FROM mb_recording_credit WHERE artist_mbid = $1::text::uuid)",
    "whether there is any row": "SELECT EXISTS (SELECT 1 FROM mb_track)",
    "one row from a limited scalar subquery": "SELECT (SELECT title FROM mb_release LIMIT 1)",
    "a small table": "SELECT mbid, name FROM mb_genre ORDER BY name",
    "an optional filter that an index serves":
        "SELECT name FROM mb_search_album WHERE $1::text IS NULL OR mbid = ANY(ARRAY(SELECT release_group_mbid "
        "FROM mb_release WHERE artist_mbid = $1::text::uuid)) ORDER BY mbid LIMIT 100",
    "a song with its album's artist, named as that":
        "SELECT rec.title, r.artist_mbid AS album_artist_mbid, a.name AS album_artist FROM mb_recording rec "
        "JOIN mb_release r ON r.mbid = rec.release_mbid JOIN mb_artist a ON a.mbid = r.artist_mbid "
        "WHERE rec.mbid = $1::text::uuid",
    "a song with its performer and its album's artist":
        "SELECT rec.title, p.name AS artist, a.name AS sleeve FROM mb_recording rec "
        "JOIN mb_recording_credit c ON c.recording_mbid = rec.mbid JOIN mb_artist p ON p.mbid = c.artist_mbid "
        "JOIN mb_release r ON r.mbid = rec.release_mbid JOIN mb_artist a ON a.mbid = r.artist_mbid "
        "WHERE rec.mbid = $1::text::uuid",
    "an album with its artist": "SELECT r.title, a.name AS artist FROM mb_release r "
                                "JOIN mb_artist a ON a.mbid = r.artist_mbid WHERE r.mbid = $1::text::uuid",
}


class MirrorStatements(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.url = cls.enterClassContext(mirror.mirror())

    @contextlib.contextmanager
    def edited(self, file: str, old: str, new: str):
        path = login.SRC / file
        source = read_text(path)
        self.assertIn(old, source)

        def read(self, *args, **kwargs):
            return source.replace(old, new) if self == path else read_text(self, *args, **kwargs)

        with mock.patch.object(Path, "read_text", read):
            yield

    def refusals(self, statements: dict[str, str]) -> dict[str, list[str]]:
        """What the check says about each statement, and that it planned them all."""
        found, unplanned, _ = mirror.problems(self.url, statements)
        self.assertEqual(unplanned, [])
        return {name: [message for problem, _, _, message in found if problem == name] for name in statements}

    def test_the_api_reads_every_large_table_through_an_index_and_credits_performers(self):
        self.assertEqual(mirror.check(self.url)[0], [])

    def test_the_artist_page_reads_without_their_index_are_refused(self):
        # #3085 merged both statements while the column had no index. Migration 0100 added it (#3131).
        definition = login.psql(self.url, "-c", f"SELECT pg_get_indexdef('{CREDIT_INDEX}'::regclass)").strip()
        login.psql(self.url, "-c", f"DROP INDEX {CREDIT_INDEX}")
        self.addCleanup(login.psql, self.url, "-c", definition)
        failures, _ = mirror.check(self.url)
        self.assertEqual(len(failures), 2, failures)
        for failure in failures:
            self.assertRegex(failure, r"^workers/api/src/catalogue_artist_extras\.rs:\d+: reads all of mb_recording_credit\.")

    def test_the_label_search_that_read_every_album_is_refused(self):
        # #3123 wrote it this way. #3138 fixed it.
        with self.edited(ALBUMS, "= ANY(ARRAY(SELECT mbid FROM labelled))", "IN (SELECT mbid FROM labelled)"):
            failures, _ = mirror.check(self.url)
        self.assertEqual(len(failures), 1, failures)
        self.assertRegex(failures[0], r"^workers/api/src/catalogue_search\.rs:\d+: reads all of mb_search_album when only \$12")

    def test_past_credits_to_the_album_artist_are_refused(self):
        for name, messages in self.refusals(ALBUM_ARTIST_PAST).items():
            with self.subTest(name):
                self.assertEqual([message.split(". ")[0] for message in messages],
                                 ["credits a song to its album's artist"])

    def test_other_reads_of_a_whole_table_are_refused(self):
        for name, messages in self.refusals(SLOW).items():
            with self.subTest(name):
                self.assertEqual([message.split(" mb_")[0] for message in messages], ["reads all of"])

    def test_correct_statements_are_accepted(self):
        self.assertEqual(self.refusals(CORRECT), {name: [] for name in CORRECT})

    def test_text_arrays_that_are_cast_after_unnest_get_ids_that_belong_together(self):
        # #3262 reads an artist's playable albums this way. `fill` once left the second array empty, which is no uuid.
        [albums] = [sql for *_, sql in mirror.mirror_statements().values() if "AS p(recording, source, medium_no, track_no)" in sql]
        [types] = mirror.parameter_types(self.url, [albums])
        filled = mirror.fill(albums, types, 2, mirror.SONG)
        one = f"ARRAY['{login.ID}']::text[]::text[]"
        self.assertIn(f"unnest({one}, {one}, ", filled)
        # The sample copy is on the compilation, so no album of the performer plays it. One on an album plays that album.
        own = filled.replace(f"unnest({one}, {one}, ", f"unnest({one}, ARRAY[md5('1edition1')], ")
        counted = mirror.answers(self.url, [f"SELECT count(*) FROM ({sql}) q" for sql in (filled, own)])
        self.assertEqual([*map(tuple, counted)], [("0", None), ("1", None)])
        # A wrong credit is seen only in a row, and only a song and a release of one track give a row.
        pairs = ("SELECT rec.title, a.name AS artist FROM unnest($1::text[], $2::text[]) AS p(recording, source) "
                 "JOIN mb_track t ON t.recording_mbid = p.recording::uuid AND t.release_mbid = p.source::uuid "
                 "JOIN mb_recording rec ON rec.mbid = t.recording_mbid JOIN mb_release r ON r.mbid = t.release_mbid "
                 "JOIN mb_artist a ON a.mbid = r.artist_mbid LIMIT CASE WHEN $1::text[] IS NULL THEN 500 END")
        [message] = self.refusals({"pairs": pairs})["pairs"]
        self.assertRegex(message, "^credits a song to its album's artist")

    def test_optional_text_arrays_get_the_same_values_with_a_space_before_alias_columns(self):
        sql = ("SELECT p.a::uuid, p.b::uuid FROM unnest($1::text[], $2::text[]) AS p(a, b) "
               "WHERE $2::text[] IS NULL OR p.b::uuid = p.a::uuid")
        spaced = sql.replace("AS p(a, b)", "AS p (a, b)")
        types = ["text[]", "text[]"]
        for given in (None, 2):
            with self.subTest(given=given):
                compact = mirror.fill(sql, types, given, mirror.SONG)
                second = f"ARRAY['{login.ID}']::text[]" if given else "NULL::text[]"
                self.assertIn(f", {second}::text[]) AS p(a, b)", compact)
                self.assertEqual(compact.replace("AS p(a, b)", "AS p (a, b)"),
                                 mirror.fill(spaced, types, given, mirror.SONG))

    def test_the_artist_album_join_using_text_instead_of_uuid_is_refused(self):
        sql = ("SELECT s.mbid FROM unnest($1::text[], $2::text[]) AS p(recording, source) "
               "LEFT JOIN mb_release s ON s.mbid::text = p.source "
               "WHERE $2::text[] IS NOT NULL")
        messages = self.refusals({"artist album join": sql})["artist album join"]
        self.assertTrue(any("reads all of mb_release" in message for message in messages), messages)

    def test_an_exception_covers_one_statement_and_ends_with_its_cause(self):
        slow = {**mirror.SLOW_FILTERS, ("catalogue_search.rs", "mb_search_artist"): {5, 7}}
        with mock.patch.object(mirror, "SLOW_FILTERS", slow):
            failures, _ = mirror.check(self.url)
        self.assertEqual(len(failures), 1, failures)
        self.assertIn("5) is fine now. Remove it", failures[0])
        [charts] = [key for key in mirror.ALBUM_CREDITS if key.startswith("catalogue_charts.rs")]
        with mock.patch.object(mirror, "ALBUM_CREDITS", {key: why for key, why in mirror.ALBUM_CREDITS.items() if key != charts}):
            failures, _ = mirror.check(self.url)
        self.assertEqual(len(failures), 1, failures)
        self.assertRegex(failures[0], r"^workers/api/src/catalogue_charts\.rs:\d+: credits a song to its album's artist\.")

    def test_a_statement_that_opens_with_a_parenthesis_is_read(self):
        with self.edited("catalogue_suggest.rs", "lower(name) LIKE $2", "name = $2"):
            failures, _ = mirror.check(self.url)
        self.assertTrue(failures)
        self.assertTrue(all(failure.startswith("workers/api/src/catalogue_suggest.rs:") for failure in failures), failures)

    def test_a_statement_in_parentheses_that_cannot_be_planned_is_refused(self):
        with self.edited("catalogue_suggest.rs", "lower(name) LIKE $2", "lower(nam) LIKE $2"):
            failures, _ = mirror.check(self.url)
        self.assertEqual(len(failures), 1, failures)
        self.assertRegex(failures[0], r"^workers/api/src/catalogue_suggest\.rs:\d+: the mirror cannot plan this")

    def test_a_table_that_the_catalogue_leaves_empty_is_reported(self):
        without = re.sub(r"INSERT INTO mb_area .*\n", "", mirror.CATALOGUE)
        with (mock.patch.object(mirror, "DATABASE", mirror.DATABASE + "_empty"),
              mock.patch.object(mirror, "CATALOGUE", without), mirror.mirror() as url):
            failures, _ = mirror.check(url)
        self.assertEqual(len(failures), 1, failures)
        self.assertRegex(failures[0], "^mb_area is empty here")


if __name__ == "__main__":
    unittest.main()
