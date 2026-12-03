"""Loopback tests for the api_acceptance.py legs a local Worker cannot reach (stream_url is null
there); worker_routing_postgres_smoke.py runs the tracks and plays legs against the real Worker."""
import contextlib, io, sys, threading, unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import api_acceptance as acc  # noqa: E402

GRANT, TRACK = "grant-fake", "track-1"
AUDIO = bytes(range(256)) * 12


class FakeStream(BaseHTTPRequestHandler):
    seen, content_range = [], None

    def log_message(self, *a):
        pass

    def do_GET(self):
        lo, hi = map(int, self.headers["range"].removeprefix("bytes=").split("-"))
        self.seen.append((self.path, self.headers.get("authorization")))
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
        self.client = acc.Client(self.base, "ntk_fake", stream_origins={self.base: self.base})
        self.play = {"grant": GRANT, "stream_url": f"{self.base}/play/{TRACK}"}

    def tearDown(self):
        self.server.shutdown()
        self.server.server_close()

    def test_two_ranges_with_the_grant_only(self):
        self.assertEqual(acc.stream_ranges(self.client, TRACK, self.play), "streamed")
        self.assertEqual(FakeStream.seen, [(f"/play/{TRACK}", f"Bearer {GRANT}")] * 2)

    def test_null_stream_url_is_unavailable(self):
        self.assertEqual(acc.stream_ranges(self.client, TRACK, {**self.play, "stream_url": None}), "unavailable")

    def test_grant_never_sent_to_another_url(self):
        for url in ("https://stream.example.test/play/track-1", f"{self.base}/play/other"):
            with self.subTest(url=url), self.assertRaisesRegex(acc.Failure, "paired stream origin"):
                acc.stream_ranges(self.client, TRACK, {**self.play, "stream_url": url})
        with self.assertRaisesRegex(acc.Failure, "no paired stream origin"):
            acc.stream_ranges(acc.Client(self.base, "ntk_fake"), TRACK, self.play)
        self.assertEqual(FakeStream.seen, [])

    def test_wrong_content_range_fails(self):
        FakeStream.content_range = "bytes 5-1028/3072"
        with self.assertRaisesRegex(acc.Failure, "Content-Range"):
            acc.stream_ranges(self.client, TRACK, self.play)

    def test_skips_without_base_url_or_key(self):
        for env in ({}, {"NNTUNE_ACCEPTANCE_BASE_URL": self.base}, {"NNTUNE_ACCEPTANCE_KEY": "ntk_x"}):
            out = io.StringIO()
            with self.subTest(env=sorted(env)), contextlib.redirect_stdout(out):
                self.assertEqual(acc.main([], env), 0)
            self.assertIn("SKIP", out.getvalue())

    def test_failure_never_prints_the_key(self):
        err = io.StringIO()
        env = {"NNTUNE_ACCEPTANCE_BASE_URL": self.base, "NNTUNE_ACCEPTANCE_KEY": "ntk_secretvalue"}
        with contextlib.redirect_stderr(err):
            self.assertEqual(acc.main([], env), 1)
        self.assertIn("NNTUNE_ACCEPTANCE_TRACK_ID", err.getvalue())
        self.assertNotIn("secretvalue", err.getvalue())


if __name__ == "__main__":
    unittest.main()
