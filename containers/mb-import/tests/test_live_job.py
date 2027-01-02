import bz2
import hashlib
import io
import json
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from datetime import datetime, timedelta, timezone
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, call, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import live_alert
import live_job as job
from check_feed_access import read_token
import refresh
from refresh import RefreshError


class JobTest(unittest.TestCase):
    def setUp(self):
        self.work = Path(self.enterContext(tempfile.TemporaryDirectory()))

    def test_prepare_requires_exact_archive_digest_before_extracting(self):
        archive = self.work / "rank157.tar.bz2"
        packed = bz2.compress(b"synthetic archive")
        archive.write_bytes(packed)
        with patch.object(job, "extract") as extract, patch.object(job, "seed") as seed:
            with self.assertRaisesRegex(RefreshError, "source_archive_digest_mismatch"):
                job.prepare_source(archive, self.work)
            extract.assert_not_called()
            seed.assert_not_called()

            def read_archive(source, _output, _cleanup):
                self.assertEqual(source.read(), b"synthetic archive")
                return 0

            extract.side_effect = read_archive
            with patch.object(job, "BASELINE_DIGEST", hashlib.sha256(packed).hexdigest()):
                job.prepare_source(archive, self.work)
            self.assertEqual(seed.call_args.args[1], self.work / "source.sqlite")

    def test_lag_alert_uses_fixed_destination_and_no_mentions(self):
        credential = self.work / "credential"
        credential.write_text("https://discord.com/api/webhooks/123/synthetic-only")
        with patch.object(live_alert.http.client, "HTTPSConnection") as connect:
            client = connect.return_value
            client.getresponse.return_value.status = 204
            self.assertEqual(live_alert.main(io.StringIO('{"event":"lag","lag_seconds":21601}'), credential), 0)
            connect.assert_called_once_with("discord.com", timeout=5)
            method, _ = client.request.call_args.args
            self.assertEqual(method, "POST")
            body = json.loads(client.request.call_args.kwargs["body"])
            self.assertEqual(body["allowed_mentions"], {"parse": []})
            self.assertIn("21601", body["content"])

    def test_cycle_reports_lag_and_mirror_failures_to_alert_command(self):
        argv = ["--work", str(self.work), "run", "--keyring", "fixture", "--signer", "A" * 40,
                "--alert-command", "fixture-alert"]

        def stale_cycle(_args, report):
            report["published_at"] = (datetime.now(timezone.utc) - timedelta(hours=7)).isoformat()

        for expected, status, cycle in (
            ("lag", 0, patch.object(job, "cycle", side_effect=stale_cycle)),
            ("mirror_replay_failed", 1, patch.object(
                job, "cycle", side_effect=RefreshError("mirror transaction or connection failed"))),
            ("replay_failed", 1, patch.object(
                job, "cycle", side_effect=RuntimeError("private diagnostic"))),
        ):
            with self.subTest(event=expected), cycle, redirect_stdout(io.StringIO()) as output, patch.object(
                job.subprocess, "run"
            ) as alert:
                self.assertEqual(job.main(argv), status)
                self.assertEqual(json.loads(output.getvalue())["event"], expected)
                self.assertNotIn("private diagnostic", output.getvalue())
                self.assertEqual(alert.call_args.kwargs["input"], output.getvalue())
                self.assertEqual(alert.call_args.kwargs["env"], {})

    def test_mirror_failure_report_uses_sqlstate_and_omits_raw_stderr(self):
        argv = ["--work", str(self.work), "run", "--keyring", "fixture", "--signer", "A" * 40,
                "--alert-command", "fixture-alert"]

        def failed_cycle(_args, _report):
            refresh.psql(statement="SELECT 1")

        for stderr, sqlstate in (
            ("ERROR:  57014\nDETAIL: synthetic connection detail\n", "57014"),
            ("psql: error: synthetic connection detail\n", None),
        ):
            error = subprocess.CalledProcessError(3, ["psql"], stderr=stderr)
            with (
                self.subTest(sqlstate=sqlstate),
                patch.object(job, "cycle", side_effect=failed_cycle),
                patch.object(job.subprocess, "run", side_effect=[error, None]) as run,
                redirect_stdout(io.StringIO()) as output,
            ):
                self.assertEqual(job.main(argv), 1)
                report = json.loads(output.getvalue())
                self.assertEqual(report["event"], "mirror_replay_failed")
                self.assertEqual(report.get("sqlstate"), sqlstate)
                self.assertNotIn("synthetic connection detail", output.getvalue())
                self.assertEqual(run.call_args.kwargs["input"], output.getvalue())

    def test_cycle_recovers_checkpoint_and_follows_advancing_feed(self):
        args = SimpleNamespace(work=self.work, token_file=self.work / "token",
                               keyring=self.work / "keyring", signer="A" * 40)
        feed = Mock()
        feed.latest.side_effect = [190837, 190838, 190838]
        feed.download.side_effect = ["first", "second"]
        timestamp = datetime(2026, 11, 28, tzinfo=timezone.utc)
        published = [(number, timestamp + timedelta(hours=number - 190836))
                     for number in range(190836, 190839)]
        report = {}
        order = Mock()
        with (
            patch.dict(sys.modules, {"live_feed": feed}),
            patch.object(job, "require_verified_transport"),
            patch.object(job, "read_token", return_value="synthetic-only"),
            patch.object(job, "connect") as connect,
            patch.object(job, "publish", side_effect=published) as publish,
            patch.object(job, "stage_packet") as stage,
            patch.object(job, "backfill_links", return_value=3) as backfill,
            patch.object(job, "backfill_titles", return_value=0) as titles,
            patch.object(job, "refresh_search_views", return_value=True) as views,
        ):
            order.attach_mock(publish, "publish")
            order.attach_mock(stage, "stage")
            order.attach_mock(backfill, "backfill")
            order.attach_mock(titles, "titles")
            order.attach_mock(feed.download, "download")
            job.cycle(args, report)
        db = connect.return_value
        self.assertEqual(order.mock_calls, [
            call.publish(db, self.work),
            call.backfill(db, self.work),
            call.titles(db, self.work),
            call.download(190837, "synthetic-only", args.keyring, args.signer, self.work),
            call.stage(db, "first", self.work),
            call.publish(db, self.work),
            call.download(190838, "synthetic-only", args.keyring, args.signer, self.work),
            call.stage(db, "second", self.work),
            call.publish(db, self.work),
        ])
        self.assertEqual((report["sequence"], report["applied"], report["backfilled"]), (190838, 2, 3))
        views.assert_called_once_with(self.work)
        self.assertEqual(report["search_views"], "refreshed")

    def test_a_granted_cycle_writes_only_its_release(self):
        args = SimpleNamespace(work=self.work, token_file=self.work / "token",
                               keyring=self.work / "keyring", signer="A" * 40)
        feed, report = Mock(), {}
        timestamp = datetime(2026, 11, 28, tzinfo=timezone.utc)
        with (
            patch.dict(sys.modules, {"live_feed": feed}),
            patch.object(job, "require_verified_transport"),
            patch.object(job, "read_token", return_value="synthetic-only"),
            patch.object(job, "connect"), patch.object(job, "releasing", return_value=True),
            patch.object(job, "publish", return_value=(190836, timestamp)),
            patch.object(job, "backfill_links") as links, patch.object(job, "backfill_titles", return_value=3),
            patch.object(job, "refresh_search_views") as views,
        ):
            job.cycle(args, report)
        self.assertEqual((report["sequence"], report["titled"]), (190836, 3))
        links.assert_not_called()
        feed.latest.assert_not_called()
        views.assert_not_called()

    def test_systemd_read_only_token_credential(self):
        credential = self.work / "token"
        credential.write_text("METABRAINZ_TOKEN=synthetic-only\n")
        credential.chmod(0o400)
        with patch.dict("os.environ", {}, clear=True):
            self.assertEqual(read_token(credential), "synthetic-only")

    def test_group_read_is_allowed_only_for_the_systemd_feed_token(self):
        credential = self.work / "feed-token"
        credential.write_text("METABRAINZ_TOKEN=synthetic-only\n")
        with patch.dict("os.environ", {}, clear=True):
            credential.chmod(0o440)
            with self.assertRaisesRegex(ValueError, "private token file required"):
                read_token(credential)
            with patch("check_feed_access.REPLAY_TOKEN_CREDENTIAL", credential):
                self.assertEqual(read_token(credential), "synthetic-only")
                credential.chmod(0o640)
                with self.assertRaisesRegex(ValueError, "private token file required"):
                    read_token(credential)


if __name__ == "__main__":
    unittest.main()
