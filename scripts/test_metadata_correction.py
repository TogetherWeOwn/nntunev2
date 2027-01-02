#!/usr/bin/env python3
"""Which tracks a correction moves and which it leaves for a person."""

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from metadata_correction import Mirror, make_plan
from metadata_correction import CorrectionError, read_receipt


def track(name, recording, track_no=1, release="album", title="Harbour", duration_ms=180_000):
    return {"track_id": name, "recording": recording, "release": release, "medium_no": 1,
            "track_no": track_no, "title": title, "duration_ms": duration_ms}


def listing(recording, track_no=1, release="album", title="Harbour", duration_ms=180_000):
    return {"kind": "listing", "recording": recording, "release": release, "medium_no": 1,
            "track_no": track_no, "titles": [None, title], "duration_ms": duration_ms}


def plan(tracks, *rows, merged=None, alive=(), gone=()):
    """`alive` recordings are still in the mirror, `gone` releases are not."""
    releases = {row["release"] for row in [*tracks, *rows]} - set(gone)
    extra = [{"kind": "release", "release": release} for release in releases]
    extra += [{"kind": "recording", "recording": recording} for recording in alive]
    extra += [{"kind": "merge", "recording": old, "into": new} for old, new in (merged or {}).items()]
    return make_plan(tracks, Mirror([dict(row) for row in [*rows, *extra]]))


class PlanTests(unittest.TestCase):
    def moves(self, found):
        return [(row["track_id"], row["new_recording"], row["reason"]) for row in found["corrections"]]

    def left(self, found):
        return [(row["track_id"], row["reason"]) for row in found["review"]]

    def test_moves_only_the_same_song_or_a_recorded_merge(self):
        old = track("t", "old")
        cases = (
            (listing("new"), {}, "same_position"),
            (listing("new", title=" HARBOUR "), {}, "same_position"),
            (listing("new", duration_ms=182_000), {}, "same_position"),
            (listing("new", title="Other", duration_ms=None), {"old": "new"}, "merged"),
        )
        for row, merged, reason in cases:
            with self.subTest(row=row):
                self.assertEqual(self.moves(plan([old], row, merged=merged)), [("t", "new", reason)])

    def test_leaves_every_doubtful_track_for_review(self):
        old = track("t", "old")
        cases = (
            ("different_song", [listing("new", title="Undertow")], {}),
            ("different_song", [listing("new", duration_ms=182_001)], {}),
            ("different_song", [listing("new", duration_ms=None)], {}),
            ("position_moved", [listing("new"), listing("old", track_no=2)], {"alive": ["old"]}),
            ("recording_still_listed", [listing("new")], {"alive": ["old"]}),
            ("position_missing", [listing("new", track_no=2)], {}),
            ("position_missing", [listing("new", track_no=2)], {"merged": {"old": "new"}}),
            ("merge_disagrees", [listing("new")], {"merged": {"old": "other"}}),
            ("merge_disagrees", [listing("new"), listing("other", track_no=2)], {"merged": {"old": "other"}}),
            ("release_missing", [], {"gone": ["album"]}),
        )
        for reason, rows, mirror in cases:
            with self.subTest(reason=reason, rows=rows):
                found = plan([old], *rows, **mirror)
                self.assertEqual((self.moves(found), self.left(found)), ([], [("t", reason)]))

    def test_copies_of_one_recording_move_together_or_stay(self):
        copies = [track("a", "old"), track("b", "old", release="single")]
        found = plan(copies, listing("new"), listing("new", release="single"))
        self.assertEqual(self.moves(found), [("a", "new", "same_position"), ("b", "new", "same_position")])
        for second in (listing("other", release="single"), listing("other", release="single", title="Undertow")):
            found = plan(copies, listing("new"), second)
            self.assertEqual(self.moves(found), [])
            self.assertEqual(self.left(found)[0], ("a", "copies_disagree"))

    def test_an_unchanged_track_is_counted_and_not_listed(self):
        found = plan([track("t", "same")], listing("same", title="Renamed", duration_ms=1), alive=["same"])
        self.assertEqual((found["unchanged"], found["corrections"], found["review"]), (1, [], []))

    def test_a_missing_release_lists_only_editions_that_hold_every_track(self):
        album = [track("a", "one"), track("b", "two", track_no=2)]
        rows = [listing("one", release="full"), listing("two", 2, release="full"), listing("one", release="part")]
        found = plan(album, *rows, gone=["album"], alive=["one", "two"])
        self.assertEqual([row["editions"] for row in found["review"]], [["full"], ["full"]])


class ReceiptTests(unittest.TestCase):
    def test_rejects_malformed_track_entries(self):
        uid = "00000000-0000-0000-0000-000000000001"
        valid = dict.fromkeys(("track_id", "recording", "new_recording"), uid)
        cases: tuple[tuple[list[object], str], ...] = (
            ([{}], "invalid track_id UUID"),
            ([valid, None], "must be an object"),
            ([{**valid, "track_id": 1}], "invalid track_id UUID"),
            ([{**valid, "recording": " "}], "invalid recording UUID"),
            ([{**valid, "new_recording": "invalid"}], "invalid new_recording UUID"),
        )
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "receipt.json"
            for tracks, message in cases:
                with self.subTest(tracks=tracks):
                    path.write_text(json.dumps({"plan": "x", "tracks": tracks, "saved": []}))
                    with self.assertRaisesRegex(CorrectionError, message):
                        read_receipt(str(path))

    def test_rejects_blank_receipt_argument(self):
        script = Path(__file__).with_name("metadata_correction.py")
        for path in ("", "  "):
            with self.subTest(path=path):
                result = subprocess.run(
                    [sys.executable, str(script), "--receipt", path],
                    capture_output=True, text=True, check=False,
                )
                self.assertEqual(result.returncode, 2)
                self.assertIn("--receipt requires a non-blank file path", result.stderr)
                self.assertEqual(result.stdout, "")


    def test_reads_all_rollback_receipts_before_connecting(self):
        uid = "00000000-0000-0000-0000-000000000001"
        script = Path(__file__).with_name("metadata_correction.py")
        with tempfile.TemporaryDirectory() as directory:
            newest = Path(directory) / "newest.json"
            newest.write_text(json.dumps({
                "plan": "x", "tracks": [dict.fromkeys(("track_id", "recording", "new_recording"), uid)],
                "saved": [], "transaction": "100",
            }))
            missing = Path(directory) / "missing.json"
            result = subprocess.run(
                [sys.executable, str(script), "--rollback", str(newest), str(missing)],
                capture_output=True, text=True, check=False,
            )
        self.assertEqual(result.returncode, 1)
        self.assertIn("the receipt cannot be read", result.stderr)
        self.assertEqual(result.stdout, "")


if __name__ == "__main__":
    unittest.main()
