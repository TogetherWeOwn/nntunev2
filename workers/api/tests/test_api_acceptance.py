"""Loopback tests for the api_acceptance.py legs a local Worker cannot reach (stream_url is null
there); worker_routing_postgres_smoke.py runs the tracks and plays legs against the real Worker."""
import contextlib, io, sys, threading, unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import api_acceptance as acc  # noqa: E402

GRANT, TRACK = "grant-fake", "track-1"
AUDIO = bytes(range(256)) * 12


class CatalogueCursorTest(unittest.TestCase):
    pass
class FakeStream(BaseHTTPRequestHandler):
    seen, content_range = [], None

    def log_message(self, *a):
        pass

    def do_GET(self):
        lo, hi = map(int, self.headers["range"].removeprefix("bytes=").split("-"))
        self.seen.append((self.path, self.headers.get("authorization"), self.headers.get("cf-access-client-id"),
                          self.headers.get("user-agent")))
        body = AUDIO[lo:hi + 1]
        self.send_response(206)
        self.send_header("content-range", self.content_range or f"bytes {lo}-{hi}/{len(AUDIO)}")
        self.send_header("cache-control", "private, no-store")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


class StreamLegTest(unittest.TestCase):
    def setUp(self):
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), FakeStream)
        self.base = f"http://127.0.0.1:{self.server.server_address[1]}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        FakeStream.seen, FakeStream.content_range = [], None
        self.stream = f"http://localhost:{self.server.server_address[1]}"  # another origin, same fake
        self.client = acc.Client(self.base, "ntk_fake", {"cf-access-client-id": "api-only"},
                                 stream_origins={self.base: self.stream})
        self.play = {"grant": GRANT, "stream_url": f"{self.stream}/play/{TRACK}"}

    def tearDown(self):
        self.server.shutdown()
        self.server.server_close()

    def test_two_ranges_with_the_grant_only(self):
        self.assertEqual(acc.stream_ranges(self.client, TRACK, self.play), "streamed")
        self.assertEqual(FakeStream.seen, [(f"/play/{TRACK}", f"Bearer {GRANT}", None, acc.USER_AGENT)] * 2)

    def test_grant_never_sent_to_another_url(self):
        for url in ("https://stream.example.test/play/track-1", f"{self.stream}/play/other"):
            with self.subTest(url=url), self.assertRaisesRegex(acc.Failure, "paired stream origin"):
                acc.stream_ranges(self.client, TRACK, {**self.play, "stream_url": url})
        with self.assertRaisesRegex(acc.Failure, "no paired stream origin"):
            acc.stream_ranges(acc.Client(self.base, "ntk_fake"), TRACK, self.play)
        self.assertEqual(FakeStream.seen, [])

    def test_credentials_need_https_off_loopback(self):
        with self.assertRaisesRegex(acc.Failure, "https"):
            acc.Client("http://staging.nntune.com", "ntk_x")

    def test_failure_never_prints_the_key(self):
        err = io.StringIO()
        env = {"NNTUNE_ACCEPTANCE_BASE_URL": self.base, "NNTUNE_ACCEPTANCE_KEY": "ntk_secretvalue"}
        with contextlib.redirect_stderr(err):
            self.assertEqual(acc.main([], env), 1)
        self.assertIn("NNTUNE_ACCEPTANCE_TRACK_ID", err.getvalue())
        self.assertNotIn("secretvalue", err.getvalue())

    def test_malformed_header_value_is_not_printed(self):
        err = io.StringIO()
        env = {"NNTUNE_ACCEPTANCE_BASE_URL": self.base, "NNTUNE_ACCEPTANCE_KEY": "ntk_x",
               "NNTUNE_ACCEPTANCE_TRACK_ID": TRACK, "CF_ACCESS_CLIENT_ID": "id\nsecretvalue"}
        with contextlib.redirect_stderr(err):
            self.assertEqual(acc.main([], env), 1)
        self.assertIn("FAIL: ValueError", err.getvalue())
        self.assertNotIn("secretvalue", err.getvalue())


if __name__ == "__main__":
    unittest.main()
