"""Synthetic token contract checks with a fake HTTPS transport."""

import contextlib
import io
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock
from urllib.parse import parse_qs, urlsplit

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_feed_access as check


class FeedAccessTest(unittest.TestCase):
    def test_query_auth_and_hourly_limit(self):
        with tempfile.TemporaryDirectory() as directory, mock.patch.dict(os.environ, {}, clear=True):
            state = Path(directory)
            file = state / "metabrainz.env"
            file.write_text("METABRAINZ_TOKEN='synthetic/?&+token'\n")
            file.chmod(0o600)
            with mock.patch.object(check.http.client, "HTTPSConnection") as connect:
                client = connect.return_value
                client.getresponse.return_value.status = 200
                self.assertEqual(check.main(state, file), 0)
                self.assertEqual(check.main(state, file), 0)
            connect.assert_called_once_with("metabrainz.org", timeout=15)
            client.set_debuglevel.assert_called_once_with(0)
            client.request.assert_called_once()
            method, target = client.request.call_args.args
            self.assertEqual((method, urlsplit(target).path), ("GET", "/api/musicbrainz/replication-info"))
            self.assertEqual(parse_qs(urlsplit(target).query), {"token": ["synthetic/?&+token"]})
            self.assertNotIn("Authorization", client.request.call_args.kwargs["headers"])

    def test_transport_error_redacts_request_target(self):
        with tempfile.TemporaryDirectory() as directory, mock.patch.dict(os.environ, {check.TOKEN_VAR: "synthetic-only"}):
            with mock.patch.object(check.http.client, "HTTPSConnection") as connect:
                connect.return_value.request.side_effect = RuntimeError("/replication-info?token=synthetic-only")
                output = io.StringIO()
                with contextlib.redirect_stderr(output), contextlib.redirect_stdout(output):
                    self.assertEqual(check.main(Path(directory)), 1)
            self.assertEqual(output.getvalue(), "metabrainz feed access check failed\n")


if __name__ == "__main__":
    unittest.main()
