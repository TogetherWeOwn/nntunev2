import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

PROBE = Path(__file__).with_name("production-kofra-probe.sh")
PROBE_KEY = ".nntune-launch-proof/kofra-probe-v1"
DENIED_KEY = ".nntune-launch-proof/kofra-reader-write-denied-v1"

# Stands in for the AWS CLI: objects are files, and READER_PUT is the error code the reader's put gets.
STUB_AWS = """
import os, sys
from pathlib import Path

args = sys.argv[1:]
call = args[args.index("s3api") + 1]
value = lambda flag: args[args.index(flag) + 1]
key, role = value("--key"), os.environ["AWS_ACCESS_KEY_ID"]
stored = Path(os.environ["STUB_STORE"], key.replace("/", "_"))
with open(os.environ["STUB_CALLS"], "a") as calls:
    print(role, call, key, *(["conditional"] if "--if-none-match" in args else []), file=calls)

def fail(code, operation):
    sys.exit(f"\\nAn error occurred ({code}) when calling the {operation} operation: synthetic")

if call == "get-object":
    Path(args[-1]).write_bytes(stored.read_bytes())
elif call == "put-object":
    if role == "TESTREAD" and os.environ["READER_PUT"] != "allowed":
        fail(os.environ["READER_PUT"], "PutObject")
    if stored.exists():
        fail("PreconditionFailed", "PutObject")
    stored.write_bytes(Path(value("--body")).read_bytes())
else:
    sys.exit(f"unexpected call {call}")
"""


class KofraProbeTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        for name in ("bin", "store", "runner"):
            (self.root / name).mkdir()
        stub = self.root / "bin/aws"
        stub.write_text(f"#!{sys.executable} -I\n{STUB_AWS}")
        stub.chmod(0o755)

    def probe(self, reader_put="AccessDenied", playback="true"):
        calls = self.root / "calls"
        calls.write_text("")
        result = subprocess.run([PROBE], check=False, capture_output=True, text=True, timeout=60, env={
            "PATH": f"{self.root / 'bin'}:{os.environ['PATH']}",
            "RUNNER_TEMP": str(self.root / "runner"),
            "STUB_STORE": str(self.root / "store"),
            "STUB_CALLS": str(calls),
            "READER_PUT": reader_put,
            "PRIVATE_PLAYBACK_PRODUCTION_ENABLED": playback,
            "KOFRA_S3_BUCKET": "nntune-prod",
            "KOFRA_S3_ENDPOINT": "https://s3.kofra.app",
            "KOFRA_S3_REGION": "us-east-1",
            "KOFRA_S3_RW_ACCESS_KEY_ID": "TESTWRITE",
            "KOFRA_S3_RW_SECRET_ACCESS_KEY": "synthetic-write-key",
            "KOFRA_S3_RO_ACCESS_KEY_ID": "TESTREAD",
            "KOFRA_S3_RO_SECRET_ACCESS_KEY": "synthetic-read-key",
        })
        return result, calls.read_text().splitlines()

    def stored(self):
        return {path.name for path in (self.root / "store").iterdir()}

    def test_a_refused_reader_write_passes_and_creates_nothing(self):
        for _ in range(2):
            result, calls = self.probe()
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual([call for call in calls if call.startswith("TESTREAD")], [
                f"TESTREAD get-object {PROBE_KEY}",
                f"TESTREAD put-object {DENIED_KEY} conditional",
            ])
            self.assertEqual(self.stored(), {PROBE_KEY.replace("/", "_")})

    def test_a_reader_that_can_write_fails_every_run(self):
        for _ in range(2):
            result, _ = self.probe(reader_put="allowed")
            self.assertEqual(result.returncode, 1, result.stdout)
            self.assertIn("::error::", result.stdout)
            self.assertIn(DENIED_KEY, result.stdout)
            self.assertNotIn("verified", result.stdout)

    def test_any_other_reader_write_error_is_not_proof(self):
        for code in ("SignatureDoesNotMatch", "InternalError", "PreconditionFailed"):
            with self.subTest(code):
                result, _ = self.probe(reader_put=code)
                self.assertEqual(result.returncode, 1, result.stdout)
                self.assertNotIn("verified", result.stdout)

    def test_the_reader_is_unused_while_playback_is_off(self):
        result, calls = self.probe(playback="")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertFalse([call for call in calls if call.startswith("TESTREAD")])


if __name__ == "__main__":
    unittest.main()
