"""Exercise the protected read adapter with synthetic inputs and no live calls."""

import io
import os
import runpy
import signal
import subprocess
import sys
import time
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from threading import Event
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

import subsonic_staging_off_drain as adapter
import subsonic_staging_probe as probe
from subsonic_staging_cleanup import CleanupResult
from subsonic_staging_observer import PressureObservation
from test_subsonic_staging_cleanup import OTHER, PIN, deployment, version

READ_TOKEN = "SUBSONIC_STAGING_WORKERS_READ_TOKEN"
OBSERVER = "PLANETSCALE_OBSERVER_URL_STAGING"
ACCOUNT = "a" * 32
ENV = {
    "CLOUDFLARE_ACCOUNT_ID": ACCOUNT,
    READ_TOKEN: "synthetic-read-token",
    OBSERVER: "synthetic-observer-config",
    "EXPECTED_STAGING_DEPLOYMENT_ID": PIN.deployment_id,
    "EXPECTED_STAGING_VERSION_ID": PIN.version_id,
    "EXPECTED_STAGING_BUILD_SHA": PIN.build_sha,
}
PROBE_ENV = ENV | {probe.ACCESS_ID: "fixture-edge-id", probe.ACCESS_SECRET: "fixture-edge-secret"}
OFF_REPLY = (
    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nCache-Control: private, no-store\r\n\r\n"
    b'{"subsonic-response":{"status":"failed","version":"1.16.1","type":"nntune","serverVersion":"0.1.0",'
    b'"openSubsonic":true,"error":{"code":40,"message":"Wrong username or password."}}}'
)


class ReadbackTests(unittest.TestCase):
    def test_only_pinned_provider_reads_bracket_one_observer_sample(self):
        events = []
        base = f"/client/v4/accounts/{ACCOUNT}/workers/scripts/nntune-api-staging"

        def read(path, token):
            self.assertEqual(token, ENV[READ_TOKEN])
            self.assertGreater(signal.getitimer(signal.ITIMER_REAL)[0], 0)
            events.append(path)
            return (
                version()
                if path == base + "/versions/" + PIN.version_id
                else deployment()
            )

        def sample(env, *, deadline_ms):
            self.assertIs(env, os.environ)
            observed = time.monotonic() * 1000
            self.assertLess(observed, deadline_ms)
            self.assertLessEqual(deadline_ms - observed, adapter.BUDGET_SECONDS * 1000)
            events.append("sample")
            return PressureObservation(observed, 0, 0)

        with (
            patch.dict(os.environ, ENV, clear=True),
            patch.object(adapter, "provider_result", read),
            patch.object(adapter, "sample_pressure", sample),
            redirect_stdout(io.StringIO()) as output,
        ):
            self.assertEqual(adapter.main(), 0)
        deployments = base + "/deployments"
        self.assertEqual(
            events,
            [
                deployments,
                base + "/versions/" + PIN.version_id,
                deployments,
                "sample",
                deployments,
            ],
        )
        self.assertEqual(output.getvalue(), "subsonic-staging-off-drain: verified\n")
        self.assertEqual(signal.getitimer(signal.ITIMER_REAL), (0, 0))

    def test_missing_read_credential_or_bad_pin_never_dispatches(self):
        with (
            patch.object(adapter, "provider_result") as provider,
            patch.object(adapter, "sample_pressure") as observer,
        ):
            for key in (READ_TOKEN, OBSERVER, "CLOUDFLARE_ACCOUNT_ID"):
                with self.subTest(key=key):
                    env = ENV | {
                        key: "",
                        "CLOUDFLARE_API_TOKEN": "never-use-deploy-token",
                    }
                    self.assertEqual(
                        adapter.readback(env), "readback-config-unavailable"
                    )
            self.assertEqual(
                adapter.readback(ENV | {"EXPECTED_STAGING_VERSION_ID": "../invalid"}),
                CleanupResult.INVALID_PIN,
            )
        provider.assert_not_called()
        observer.assert_not_called()

    def test_failed_or_interrupted_provider_read_fails_closed(self):
        def interrupted(*_):
            signal.raise_signal(signal.SIGALRM)
            self.fail("alarm did not unwind the provider read")

        previous = signal.getsignal(signal.SIGALRM)
        for effect, category in (
            (ValueError(ENV[READ_TOKEN]), "deployment-unverified"),
            (interrupted, "deadline"),
        ):
            with (
                self.subTest(category=category),
                patch.dict(os.environ, ENV, clear=True),
                patch.object(
                    adapter, "provider_result", side_effect=effect
                ) as provider,
                patch.object(adapter, "sample_pressure") as observer,
                redirect_stdout(io.StringIO()) as output,
            ):
                self.assertEqual(adapter.main(), 1)
                provider.assert_called_once()
                observer.assert_not_called()
                self.assertEqual(
                    output.getvalue(), f"subsonic-staging-off-drain: {category}\n"
                )
                self.assertEqual(signal.getitimer(signal.ITIMER_REAL), (0, 0))
                self.assertIs(signal.getsignal(signal.SIGALRM), previous)


class ProtectedProbeTests(unittest.TestCase):
    def test_disposable_transport_is_reaped_before_independent_postflight(self):
        transport_type = runpy.run_path(str(probe.RUNNER))["StagingPostTransport"]
        config = (
            'header = "Content-Type: application/x-www-form-urlencoded"\n'
            'header = "Accept-Encoding: identity"\n'
            'header = "X-Subsonic-Measurement-Case: small"\n'
            'header = "CF-Access-Client-Id: fixture-edge-id"\n'
            'header = "CF-Access-Client-Secret: fixture-edge-secret"\n'
            'data-binary = "f=json"\n'
        ).encode()
        cases = (
            ("success", OFF_REPLY, 2, 0, "verified", ["sample", "post", "sample"]),
            ("redirect", b"HTTP/1.1 302 Found\r\nLocation: https://example.invalid\r\n\r\n",
             2, 0, "request-failed", ["sample", "post", "sample"]),
            ("oversize", b"HTTP/1.1 200 OK\r\nContent-Length: 1025\r\n\r\n",
             2, 0, "request-failed", ["sample", "post", "sample"]),
            ("armed rejection", OFF_REPLY.replace(b"200 OK", b"404 Not Found"),
             2, 0, "request-failed", ["sample", "post", "sample"]),
            ("wrong protocol error", OFF_REPLY.replace(b'"code":40', b'"code":44'),
             2, 0, "request-failed", ["sample", "post", "sample"]),
            ("cancel", OFF_REPLY, 2, 0, "cancelled", ["sample", "post", "sample"]),
            ("postflight busy", OFF_REPLY, 2, 1, "postflight-unverified", ["sample", "post", "sample"]),
            ("postflight drift", OFF_REPLY, 2, 0, "postflight-unverified", ["sample", "post"]),
            ("preflight pressure", OFF_REPLY, 1, 0, "preflight-unverified", ["sample"]),
            ("missing access", OFF_REPLY, 2, 0, "access-config-unavailable", []),
        )
        for case, response, free, backends, verdict, expected_events in cases:
            with self.subTest(case=case):
                events, children, cancel = [], [], Event()

                def spawn(argv, **options):
                    self.assertEqual(argv[-3:], ("-", "--url", "https://staging.nntune.com/rest/getArtists"))
                    for flag, value in (("--request", "POST"), ("--retry", "0"),
                                        ("--connect-timeout", "2.0"), ("--max-time", "10.0")):
                        self.assertEqual(argv[argv.index(flag) + 1], value)
                    self.assertIn("--no-location", argv)
                    self.assertEqual(options["env"], {})
                    self.assertFalse(any(PROBE_ENV[k] in arg for k in (probe.ACCESS_ID, probe.ACCESS_SECRET) for arg in argv))
                    events.append("post")
                    script = (
                        "import sys, time\n"
                        f"assert sys.stdin.buffer.read() == {config!r}\n"
                        f"sys.stdout.buffer.write({response!r})\nsys.stdout.flush()\n"
                        f"time.sleep({60 if case in ('redirect', 'oversize', 'cancel') else 0})\n"
                    )
                    child = subprocess.Popen([sys.executable, "-I", "-c", script], **options)
                    children.append(child)
                    self.addCleanup(child.wait, timeout=2)
                    self.addCleanup(child.kill)
                    if case == "cancel":
                        cancel.set()
                    return child

                def pressure(env, *, deadline_ms):
                    events.append("sample")
                    if children:
                        child, = children
                        self.assertIsNotNone(child.returncode)
                        self.assertTrue(child.stdin.closed and child.stdout.closed)
                    return PressureObservation(time.monotonic() * 1000, backends if children else 0, free)

                def read_provider(path, _):
                    if "/versions/" in path:
                        return version()
                    if children and case == "postflight drift":
                        return deployment(deployment_id=OTHER)
                    return deployment()

                env = PROBE_ENV | ({probe.ACCESS_ID: ""} if case == "missing access" else {})
                with (
                    patch.object(adapter, "provider_result", side_effect=read_provider),
                    patch.object(adapter, "sample_pressure", side_effect=pressure),
                ):
                    self.assertEqual(probe.probe(env, transport_type(spawn=spawn), cancel), verdict)
                self.assertEqual(events, expected_events)


if __name__ == "__main__":
    unittest.main()
