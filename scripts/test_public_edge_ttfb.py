import contextlib
from dataclasses import replace
import io
import subprocess
import unittest
from unittest.mock import patch

from public_edge_ttfb import CONTROL, ROUTES, Sample, fetch, readback


class PublicEdgeTtfbTests(unittest.TestCase):
    def test_requires_public_responses_and_meets_both_latency_targets(self):
        baseline = {
            path: [Sample(200, 21, 42 if path == CONTROL else 47, sorted(types)[0], "CDG")] * 40
            for path, types in ROUTES.items()
        }
        login = baseline["/login"][0]
        cases = {
            "at both thresholds": ([login] * 37 + [replace(login, ttfb_ms=80)] * 3, 0),
            "over median": ([replace(login, ttfb_ms=47.01)] * 40, 1),
            "over p95": ([login] * 37 + [replace(login, ttfb_ms=80.01)] * 3, 1),
            "fast Access redirect": ([replace(login, status=302, ttfb_ms=30)] * 40, 1),
            "asset masquerading as login": ([replace(login, media_type="font/woff2")] * 40, 1),
            "transport failure": ([login] * 39 + [Sample()], 1),
            "short sample": ([login] * 29, 1),
        }
        for name, (samples, expected) in cases.items():
            with self.subTest(name=name), contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(readback({**baseline, "/login": samples}), expected)
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(readback({**baseline, CONTROL: []}), 1)

    def test_records_access_redirect_without_printing_location(self):
        response = subprocess.CompletedProcess(
            [], 0, "302\t0.020\t0.040\ttext/html; charset=UTF-8\t123abcd-CDG\t\t"
            "https://example.cloudflareaccess.com/cdn-cgi/access/login?meta=fixture", ""
        )
        with patch("public_edge_ttfb.subprocess.run", return_value=response) as curl:
            sample = fetch("/login")
        self.assertEqual(sample, Sample(302, 20, 40, "text/html", "CDG", "-", True))
        flags = curl.call_args.args[0]
        self.assertEqual(flags[:2], ["curl", "--disable"])
        self.assertNotIn("--location", flags)
        with contextlib.redirect_stdout(io.StringIO()) as output:
            self.assertEqual(readback({"/login": [sample] * 40}), 1)
        self.assertIn("Access=40", output.getvalue())
        self.assertNotIn("meta=fixture", output.getvalue())


if __name__ == "__main__":
    unittest.main()
