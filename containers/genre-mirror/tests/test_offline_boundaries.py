import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

sys.path[:0] = map(str, Path(__file__).resolve().parents[:2])
import cohort
import synthetic_resolver
import test_extract_receipts
from extract_receipts import verify_receipts
from refresh_synthetic import synthetic_refresh_sql
from rollup import resolve
from test_cohort import fixture as cohort_fixture
from test_refresh_synthetic import config as refresh_config
from test_rollup import fixture, membership


class OfflineBoundaries(unittest.TestCase):
    def receipt(self):
        case = test_extract_receipts.ReceiptTests()
        self.addCleanup(case.doCleanups)
        case.setUp()
        return case

    def test_extract_receipt_rejects_impossible_declared_limits(self):
        for section, key, value in [
            ("limits", "max_line_bytes", 0),
            ("limits", "max_line_bytes", 1),
            ("limits", "max_line_bytes", 2),
            ("limits", "max_db_bytes", 4096),
            ("limits", "max_depth", 10_001),
            ("limits", "max_input_bytes", 1),
            ("limits", "max_entities", 1),
            ("limits", "max_output_bytes", 1),
            ("input", "bytes", 0),
            ("counts", "entities", 0),
        ]:
            with self.subTest(section=section, key=key, value=value):
                receipt = self.receipt()
                receipt.manifest[section][key] = value
                receipt.write_manifest()
                with self.assertRaisesRegex(ValueError, "limits|budget|receipt"):
                    verify_receipts(receipt.directory)

    def test_verify_receipts_without_directory_descriptors(self):
        receipt = self.receipt()
        with mock.patch.object(os, "supports_dir_fd", set()), mock.patch.object(os, "O_NOFOLLOW", 0):
            del os.O_NOFOLLOW
            self.assertEqual(verify_receipts(receipt.directory)[0], receipt.manifest)

    def test_extract_receipt_rejects_fifo_and_directory_symlink(self):
        for supported in (os.supports_dir_fd, set()):
            with self.subTest(fallback=not supported), tempfile.TemporaryDirectory() as directory, \
                    mock.patch.object(os, "supports_dir_fd", supported):
                receipt = self.receipt()
                alias = Path(directory) / "alias"
                alias.symlink_to(receipt.directory, target_is_directory=True)
                with self.assertRaisesRegex(ValueError, "directory"):
                    verify_receipts(alias)
                receipt.path.unlink()
                os.mkfifo(receipt.path)
                with self.assertRaisesRegex(ValueError, "regular file"):
                    verify_receipts(receipt.directory)

    def test_cohort_checks_the_actual_bytes(self):
        class ForgedCohort(bytes):
            def decode(self, *args, **kwargs):
                return cohort_fixture().decode()

        with self.assertRaises(ValueError):
            cohort.admit_cohort(ForgedCohort(b"{}"))

    def test_rollup_rejects_conflicting_genre_presence(self):
        genres, parents, config = fixture()
        with self.assertRaisesRegex(ValueError, "genres"):
            resolve(genres + [{"genre_qid": "Q1", "present": False}], parents, [], config)

    def test_rollup_rejects_unbacked_parent_edges(self):
        for child, parent in [("Q99", "Q1"), ("Q3", "Q99"), ("Q8", "Q1")]:
            with self.subTest(child=child, parent=parent):
                genres, parents, config = fixture()
                genres.append({"genre_qid": "Q8", "present": False})
                parents.append({"genre_qid": child, "parent_qid": parent})
                with self.assertRaisesRegex(ValueError, "parents"):
                    resolve(genres, parents, [], config)

    def test_rollup_does_not_match_an_absent_anchor(self):
        genres, parents, config = fixture()
        config["roots"][0]["anchors"].append("Q8")
        genres.append({"genre_qid": "Q8", "present": False})
        parents.append({"genre_qid": "Q3", "parent_qid": "Q8"})
        result = resolve(genres, parents, [membership("a", "Q8", "wikidata")], config)
        self.assertFalse(result["artist_roots"])
        self.assertIn({"genre_qid": "Q8", "reason": "unknown_genre"}, result["diagnostics"])
        self.assertNotIn({"genre_qid": "Q3", "root_id": "broad"}, result["genre_rollup"])

    def test_refresh_cannot_persist_an_override_for_a_missing_genre(self):
        config = refresh_config()
        config["overrides"].append({"genre_qid": "Q104", "action": "exclude", "reason": "fixture"})
        with self.assertRaisesRegex(ValueError, "override"):
            synthetic_refresh_sql(cohort_fixture(), [], config)

    def test_refresh_rejects_membership_values_that_can_change_after_validation(self):
        class ForgedArtist(str):
            def lower(self):
                return "33333333-3333-4333-8333-333333333333"

        artist = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"
        row = membership(ForgedArtist(artist), "Q101", "synthetic-fixture")
        with self.assertRaisesRegex(ValueError, "artist MBID"):
            synthetic_refresh_sql(cohort_fixture(artist_mbids=[artist], playable_artist_mbids=[]),
                                  [row], refresh_config())

    def test_synthetic_graph_rows_are_bounded(self):
        genres, parents, config = fixture()
        with mock.patch.object(synthetic_resolver, "MAX_EXTRACT_ROWS", len(genres) - 1), \
                self.assertRaisesRegex(ValueError, "over-budget synthetic graph rows"):
            synthetic_resolver.resolve_synthetic(cohort_fixture(), genres, parents, [], config)


if __name__ == "__main__":
    unittest.main()
