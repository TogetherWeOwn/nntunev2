import hashlib
import io
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from urllib.parse import parse_qs, urlsplit

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import live_feed as feed
from etl import COPY_ENCODE
from refresh import RefreshError


def archive(sequence=190837, schema=31, extra=None, omit_data=False):
    pending = [
        (8, '"musicbrainz"."artist"', "u", -18),
        (13, '"musicbrainz"."artist_tag"', "i", -18),
        (11, '"musicbrainz"."track"', "i", -17),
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

        for sidecar in (None, hashlib.md5(payload, usedforsecurity=False).hexdigest().encode()):
            with patch.object(feed, "fetch", side_effect=[payload, b"signature", sidecar]), patch.object(feed, "verify"):
                self.assertEqual(feed.download(190837, "synthetic-only", Path("test"), "A" * 40, Path(".")).sequence, 190837)

    def test_verifier_accepts_only_one_valid_signature_by_pinned_primary_key(self):
        pin = "A" * 40
        prefix = b"[GNUPG:] VALIDSIG " + b"C" * 40 + b" 2026-11-28 1 0 4 0 1 10 00 "
        good = prefix + pin.encode() + b"\n"
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            keyring = work / "public.gpg"
            keyring.touch()
            with patch.object(feed.subprocess, "run") as verify:
                verify.return_value = subprocess.CompletedProcess("gpgv", 0, stdout=good)
                feed.verify(b"packet", b"signature", keyring, pin, work)
                self.assertEqual(verify.call_args.kwargs["env"], {})
                self.assertIn(str(keyring), verify.call_args.args[0])

                for code, output in ((1, good), (0, prefix + b"B" * 40), (0, good * 2), (0, b"")):
                    verify.return_value = subprocess.CompletedProcess("gpgv", code, stdout=output)
                    with self.subTest(code=code, output=output), self.assertRaisesRegex(RefreshError, "signature_mismatch"):
                        feed.verify(b"packet", b"signature", keyring, pin, work)

    def test_https_origin_query_bounds_and_status(self):
        with patch.object(feed.http.client, "HTTPSConnection") as https:
            connection = https.return_value
            response = connection.getresponse.return_value
            response.status = 200
            response.read.return_value = b"abc"
            self.assertEqual(feed.fetch("replication-info", "synthetic+only", 3), b"abc")
            https.assert_called_once_with("metabrainz.org", timeout=20)
            method, target = connection.request.call_args.args
            self.assertEqual((method, urlsplit(target).path), ("GET", "/api/musicbrainz/replication-info"))
            self.assertEqual(parse_qs(urlsplit(target).query), {"token": ["synthetic+only"]})
            self.assertEqual(connection.request.call_args.kwargs, {"headers": {"User-Agent": feed.USER_AGENT}})
            response.read.assert_called_once_with(4)

            response.read.return_value = b"abcd"
            with self.assertRaisesRegex(RefreshError, "feed_response_size"):
                feed.fetch("replication-info", "synthetic-only", 3)
            response.status = 404
            with self.assertRaisesRegex(RefreshError, "sequence_gap"):
                feed.fetch("replication-info", "synthetic-only", 3)
            self.assertIsNone(feed.fetch("replication-info", "synthetic-only", 3, missing_ok=True))
            response.status = 302
            with self.assertRaisesRegex(RefreshError, "feed_unavailable"):
                feed.fetch("replication-info", "synthetic-only", 3)

    def test_latest_validates_publisher_filename(self):
        with patch.object(feed, "fetch", return_value=b'{"last_packet":"replication-190837.tar.bz2"}'):
            self.assertEqual(feed.latest("synthetic-only"), 190837)
        with patch.object(feed, "fetch", return_value=b'{"last_packet":"http://example.test/replication-190837.tar.bz2"}'):
            with self.assertRaisesRegex(RefreshError, "invalid_feed_metadata"):
                feed.latest("synthetic-only")


if __name__ == "__main__":
    unittest.main()
