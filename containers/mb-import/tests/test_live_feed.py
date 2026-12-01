import io
import sys
import tarfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import live_feed as feed
from etl import COPY_ENCODE
from refresh import RefreshError


def archive(sequence=190837, schema=31, extra=None, omit_data=False):
    pending = [
        (8, '"musicbrainz"."artist"', "u", -17),
        (13, '"musicbrainz"."artist_tag"', "i", -17),
        (11, '"musicbrainz"."track"', "i", -18),
        (12, '"other"."artist"', "d", -19),
    ]
    data = [
        (8, "f", r""" "name"='O''Brien \\ Band' "comment"= """.lstrip()),
        (11, "f", """"id"='10' """),
        (8, "t", """"id"='8' """),
        (13, "f", "Excluded data need not be interpreted."),
        (12, "t", "Excluded schema need not be interpreted."),
    ]
    files = {
        "REPLICATION_SEQUENCE": f"{sequence}\n",
        "SCHEMA_SEQUENCE": f"{schema}\n",
        "TIMESTAMP": "2026-11-28 01:26:29.551302+00\n",
        "mbdump/dbmirror_pending": "".join("\t".join(map(str, row)) + "\n" for row in pending),
    }
    if not omit_data:
        files["mbdump/dbmirror_pendingdata"] = "".join(
            "\t".join((str(seq), flag, payload.translate(COPY_ENCODE))) + "\n" for seq, flag, payload in data
        )
    if extra:
        files[extra] = ""
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:bz2") as tar:
        for name, value in files.items():
            contents = value.encode()
            member = tarfile.TarInfo(name)
            member.size = len(contents)
            tar.addfile(member, io.BytesIO(contents))
    return buffer.getvalue()


class FeedTest(unittest.TestCase):
    def test_allowed_changes_follow_source_transaction_order(self):
        packet = feed.decode_packet(190837, archive())
        self.assertEqual(packet.changes, (
            feed.Change("track", "i", {}, {"id": "10"}),
            feed.Change("artist", "u", {"id": "8"}, {"name": r"O'Brien \ Band", "comment": None}),
        ))

    def test_refuses_missing_members_gap_and_schema_change(self):
        for payload, event in (
            (archive(sequence=190838), "sequence_gap"),
            (archive(schema=32), "schema_sequence_change"),
            (archive(extra="../pending"), "invalid_replication_packet"),
            (archive(omit_data=True), "invalid_replication_packet"),
        ):
            with self.subTest(event=event), self.assertRaisesRegex(RefreshError, event):
                feed.decode_packet(190837, payload)

    def test_signature_is_required_and_optional_checksum_is_enforced(self):
        payload = archive()
        with patch.object(feed, "fetch", side_effect=[payload, b"signature"]), patch.object(
            feed, "verify", side_effect=RefreshError("signature_mismatch")
        ):
            with self.assertRaisesRegex(RefreshError, "signature_mismatch"):
                feed.download(190837, "synthetic-only", Path("test"), "A" * 40, Path("."))

        with patch.object(feed, "fetch", side_effect=[payload, b"signature", b"0" * 32]), patch.object(
            feed, "verify"
        ) as verify:
            with self.assertRaisesRegex(RefreshError, "checksum_mismatch"):
                feed.download(190837, "synthetic-only", Path("test"), "A" * 40, Path("."))
            verify.assert_called_once()


if __name__ == "__main__":
    unittest.main()
