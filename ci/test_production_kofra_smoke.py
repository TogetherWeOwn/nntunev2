import unittest
from unittest.mock import Mock, patch

from production_kofra_smoke import BUCKET, ORIGIN, REGION, Probe, ProofError, credentials, measure


class ProductionKofraSmokeTest(unittest.TestCase):
    def test_refuses_wrong_target_or_shared_credentials(self):
        env = dict(KOFRA_S3_ENDPOINT=ORIGIN, KOFRA_S3_BUCKET=BUCKET, KOFRA_S3_REGION=REGION,
                   KOFRA_S3_RW_ACCESS_KEY_ID="TestRW", KOFRA_S3_RW_SECRET_ACCESS_KEY="synthetic-writer",
                   KOFRA_S3_RO_ACCESS_KEY_ID="TestRO", KOFRA_S3_RO_SECRET_ACCESS_KEY="synthetic-reader")
        self.assertEqual(credentials(env)["RO"], ("TestRO", "synthetic-reader"))
        for key, value in (("ENDPOINT", ORIGIN + ".invalid"), ("BUCKET", "nntune-staging"), ("REGION", "auto"),
                           ("RO_ACCESS_KEY_ID", "TestRW"), ("RO_SECRET_ACCESS_KEY", "")):
            with self.subTest(key=key), self.assertRaises(ProofError):
                credentials(env | {f"KOFRA_S3_{key}": value})

    def test_proof_preserves_occupied_prefix_and_cleans_failed_mutation(self):
        probe = Probe({}, "lanes/synthetic/", b"abcd")
        probe.empty, probe.exercise = Mock(return_value=False), Mock()
        probe.call = Mock(return_value=({}, b"<VersioningConfiguration><Status>Suspended</Status></VersioningConfiguration>", 0))
        probe.connection, probe.abort_uploads = Mock(), Mock()
        with self.assertRaisesRegex(ProofError, "versioning"):
            measure(probe)
        probe.call.return_value = ({}, b"<VersioningConfiguration/>", 0)
        with self.assertRaises(ProofError):
            measure(probe)
        probe.exercise.assert_not_called()
        probe.abort_uploads.assert_not_called()
        probe.empty.return_value = True
        probe.exercise.side_effect = KeyboardInterrupt
        probe.abort_uploads.side_effect = probe.connection.close.assert_called_once_with
        with self.assertRaises(KeyboardInterrupt):
            measure(probe)
        probe.abort_uploads.assert_called_once_with()

    def test_signed_range_refuses_same_length_wrong_bytes(self):
        probe = Probe({}, "lanes/synthetic/", b"abcd")
        headers = {"Content-Range": "bytes 1-2/4", "Content-Length": "2", "Accept-Ranges": "bytes"}
        with patch.object(probe, "call", return_value=(headers, b"bc", 1.5)) as call:
            self.assertEqual(probe.ranged("single.bin", b"abcd", 1, 2, "bytes=1-2", presigned=True), (b"bc", 1.5))
            call.assert_called_once_with("GET", 206, "single.bin", headers={"Range": "bytes=1-2"},
                                         role="RO", presigned=True)
            call.return_value = (headers, b"xy", 1.5)
            with self.assertRaises(ProofError):
                probe.ranged("single.bin", b"abcd", 1, 2, "bytes=1-2")


if __name__ == "__main__":
    unittest.main()
