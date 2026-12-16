import datetime as dt
import json
import unittest
from unittest.mock import Mock, patch

import nntune_test_site_sweep as site


NOW = dt.datetime(2026, 12, 4, 15, tzinfo=dt.timezone.utc)
NAME = "ts-nntunev2-pr27-db"


class PlanetScaleSweep(unittest.TestCase):
    def test_absence_proof_refuses_existing_lane_worker_or_data(self):
        name = "ts-nntunev2-r159test"
        cloud = Mock()
        db = Mock()
        cloud.get_all.side_effect = lambda path: [{"id": name + "-stream"}] if path == "workers/scripts" else []
        with self.assertRaisesRegex(RuntimeError, "Cloudflare site is still present"):
            site.assert_absent(name, cloud, db)
        db.query.assert_not_called()
        cloud.get_all.side_effect = lambda path: []
        db.query.return_value = "f\n"
        with self.assertRaisesRegex(RuntimeError, "disposable site is still present"):
            site.assert_absent(name, cloud, db)
        db.query.return_value = "t\n"
        site.assert_absent(name, cloud, db)

    def test_inventory_accepts_only_owned_named_databases(self):
        marker = site.MARKER + NOW.isoformat()
        query = Mock(return_value="\n".join(json.dumps(row) for row in [
            [12, NAME, marker], [13, "nntunev2_staging", marker],
            [14, "ts-nntunev2-poll-db", "unrelated comment"],
        ]))
        self.assertEqual(list(site.Databases(query).inventory(NOW)), [
            {"kind": "postgres", "name": NAME, "id": 12, "created": NOW, "modified": None},
        ])
        self.assertIn("pg_get_userbyid(datdba) = current_user", query.call_args.args[0])
        self.assertIn("json_build_array(oid::bigint,", query.call_args.args[0])

    def test_inventory_marks_database_left_before_provisioning_finished(self):
        query = Mock(side_effect=[json.dumps([12, NAME, None]), ""])
        item, = site.Databases(query).inventory(NOW)
        self.assertEqual(item["created"], NOW)
        self.assertIn("IS NULL", query.call_args.args[0])

    def test_drop_checks_owned_oid_and_reads_back_absence(self):
        query = Mock(return_value="t\n")
        self.assertTrue(site.Databases(query).remove({"id": 12, "name": NAME})[0])
        query.assert_called_once()
        ddl = query.call_args.args[0]
        self.assertIn(f'DROP DATABASE "{NAME}" WITH (FORCE)', ddl)
        self.assertIn("oid = 12", ddl)
        self.assertIn("pg_get_userbyid(datdba) = current_user", ddl)
        self.assertEqual(ddl.count("pg_advisory_lock"), 1)
        self.assertEqual(ddl.count("\\gexec"), 2)
        statements = ("pg_advisory_lock", f'DROP DATABASE "{NAME}"',
                      'DROP ROLE "ts-nntunev2-pr27-runtime"',
                      f"SELECT NOT EXISTS (SELECT FROM pg_database WHERE datname = '{NAME}')",
                      "AND NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'ts-nntunev2-pr27-runtime')")
        positions = [ddl.index(statement) for statement in statements]
        self.assertEqual(positions, sorted(positions))

    def test_sweep_retries_role_after_its_database_is_gone(self):
        query = Mock(side_effect=[json.dumps([None, NAME, site.MARKER + NOW.isoformat()]), "t\n"])
        database = site.Databases(query)
        item, = database.inventory(NOW)
        self.assertIsNone(item["id"])
        self.assertTrue(database.remove(item)[0])
        inventory_sql = query.call_args_list[0].args[0]
        self.assertIn("FROM pg_roles WHERE rolname LIKE 'ts-nntunev2-%-runtime'", inventory_sql)
        self.assertIn("shobj_description(oid, 'pg_authid') LIKE 'nntune-test-site:%'", inventory_sql)
        self.assertIn("NOT EXISTS (SELECT FROM pg_database WHERE datname = replace(rolname, '-runtime', '-db'))",
                      inventory_sql)
        self.assertIn('DROP ROLE "ts-nntunev2-pr27-runtime"', query.call_args.args[0])
        self.assertNotIn("DROP DATABASE", query.call_args.args[0])

    def test_drop_refuses_non_site_or_remaining_database(self):
        query = Mock(return_value="f\n")
        db = site.Databases(query)
        with self.assertRaises(ValueError):
            db.remove({"id": 8, "name": "nntunev2_production"})
        query.assert_not_called()
        self.assertFalse(db.remove({"id": 12, "name": NAME})[0])

    def test_failed_cloudflare_cleanup_keeps_database(self):
        cloud = Mock()
        cloud.get_all.side_effect = lambda path: (
            [{"id": "ts-nntunev2-pr27-api", "created_on": NOW.isoformat()}]
            if path == "workers/scripts" else []
        )
        cloud.delete.return_value = (False, 503, {})
        database = {"kind": "postgres", "name": NAME, "id": 12, "created": NOW, "modified": None}
        remove = Mock()
        self.assertEqual(site.sweep.main(["--project", "nntunev2", "--apply"], cf=cloud,
                        now=NOW, pr_lookup=lambda _: "closed", extra_inventory=lambda _: [database],
                        remove_extra=remove), 1)
        remove.assert_not_called()

    def test_database_drop_follows_hyperdrive_and_retries_without_cloud_resources(self):
        cloud = Mock()
        hyperdrive = {"name": "ts-nntunev2-pr27-hyperdrive", "id": "hd", "created_on": NOW.isoformat()}
        cloud.get_all.side_effect = lambda path: [hyperdrive] if path == "hyperdrive/configs" else []
        cloud.delete.return_value = (True, 200, {})
        database = {"kind": "postgres", "name": NAME, "id": 12, "created": NOW, "modified": None}
        attempts = 0

        def drop(item):
            nonlocal attempts
            self.assertEqual(item, database)
            cloud.delete.assert_called_once_with("hyperdrive/configs/hd")
            attempts += 1
            return (False, "busy", {}) if attempts == 1 else (True, "absent", {})

        def run():
            return site.sweep.main(["--project", "nntunev2", "--apply"], cf=cloud,
                                   now=NOW, pr_lookup=lambda _: "closed",
                                   extra_inventory=lambda _: [database], remove_extra=drop)

        self.assertEqual(run(), 1)
        cloud.get_all.side_effect = lambda _: []
        self.assertEqual(run(), 0)
        self.assertEqual(attempts, 2)

    def test_nonempty_bucket_keeps_database_pending(self):
        cloud = Mock()
        bucket = {"name": "ts-nntunev2-pr27-audio", "creation_date": NOW.isoformat()}
        cloud.get_all.side_effect = lambda path: [bucket] if path == "r2/buckets" else []
        cloud.delete.return_value = (False, 409, {})
        database = {"kind": "postgres", "name": NAME, "id": 12, "created": NOW, "modified": None}
        remove = Mock()
        self.assertEqual(site.sweep.main(["--project", "nntunev2", "--apply"], cf=cloud,
                        now=NOW, pr_lookup=lambda _: "closed", extra_inventory=lambda _: [database],
                        remove_extra=remove), 0)
        remove.assert_not_called()

    @patch.object(site, "connect")
    def test_scoped_immediate_cleanup_requires_a_complete_site_name(self, connect):
        for args in (["--apply", "--expire-now"], ["--only", "nntunev2_staging"],
                     ["--only", "ts-nntunev2-pr7-db"]):
            with self.assertRaises(SystemExit):
                site.main(args)
        connect.assert_not_called()

    @patch.object(site, "connect")
    def test_empty_cloudflare_token_stops_before_any_provider_call(self, connect):
        for token in ("", "  \n"):
            with patch.dict(site.os.environ, {"CLOUDFLARE_API_TOKEN": token, "CLOUDFLARE_ACCOUNT_ID": "acct"}):
                with self.assertRaises(site.MissingCredential) as raised:
                    site.main(["--apply"])
            message = site.missing_credential_exit(raised.exception)
            self.assertIn("CLOUDFLARE_API_TOKEN is empty", message)
            self.assertNotIn("acct", message)
        connect.assert_not_called()


class PreviewStorageCleanup(unittest.TestCase):
    def listing(self, *keys):
        items = "".join(f"<Contents><Key>{key}</Key></Contents>" for key in keys)
        return (f'<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">{items}'
                "<IsTruncated>false</IsTruncated></ListBucketResult>").encode()

    def storage(self, listings):
        calls = []

        def send(method, path, query):
            calls.append((method, path, query))
            return (200, listings.pop(0)) if method == "GET" else (204, b"")
        return site.PreviewStorage("https://example.invalid", "k", "s", send=send), calls

    def test_cleanup_lists_and_deletes_only_its_own_prefix(self):
        own = ["pr27/media/ab/cd", "pr27/media-digests/ab/cd/01/00000000"]
        storage, calls = self.storage([self.listing(*own), self.listing()])
        self.assertTrue(storage.delete_prefix(NAME))
        lists = [query for method, _, query in calls if method == "GET"]
        self.assertTrue(lists and all(query["prefix"] == "pr27/" for query in lists))
        deletes = [path for method, path, _ in calls if method == "DELETE"]
        self.assertEqual(deletes, [f"/{site.PREVIEW_BUCKET}/{key}" for key in own])

    def test_a_key_outside_the_prefix_stops_cleanup_before_any_delete(self):
        for stray in ("pr270/media/ab/cd", "pr2/media/ab/cd", "media/ab/cd", "pr27/../pr28/media/ab"):
            storage, calls = self.storage([self.listing("pr27/media/ab/cd", stray)])
            with self.assertRaises(RuntimeError):
                storage.delete_prefix(NAME)
            self.assertFalse([call for call in calls if call[0] == "DELETE"])

    def test_readback_counts_the_prefix_and_refuses_a_key_outside_it(self):
        import preview_storage_readback as readback
        storage, calls = self.storage([self.listing("pr27/media/ab/cd", "pr27/media/ef/01")])
        self.assertEqual(readback.readback("27", storage),
                         f"Preview storage readback: bucket {site.PREVIEW_BUCKET}, prefix pr27/, 2 objects")
        self.assertEqual([query["prefix"] for _, _, query in calls], ["pr27/"])
        self.assertEqual(readback.readback("27", None), "Preview storage readback: blocked: no preview storage credential")
        storage, _ = self.storage([self.listing("pr270/media/ab/cd")])
        with self.assertRaises(RuntimeError):
            readback.readback("27", storage)

    def test_sites_without_a_pr_number_touch_no_storage_and_leftovers_keep_the_database(self):
        storage, calls = self.storage([])
        self.assertTrue(storage.delete_prefix("ts-nntunev2-poll-db"))
        self.assertEqual(calls, [])
        storage, _ = self.storage([self.listing("pr27/media/ab/cd"), self.listing("pr27/media/ab/cd")])
        query = Mock()
        self.assertEqual(site.Databases(query, storage).remove({"id": 12, "name": NAME})[1],
                         "preview storage prefix retained")
        query.assert_not_called()


class RefusedConnection(unittest.TestCase):
    def failing(self, reason):
        failure = site.ApplyError("psql failed")
        failure.reason = reason
        return failure

    def test_only_a_failed_first_connection_is_retried(self):
        sleeps = []
        with patch.object(site, "apply_psql", side_effect=[
                self.failing("connect-too-many-connections"), self.failing("connect-refused"), "t\n"]) as run:
            self.assertEqual(site.psql({}, "SELECT 1", sleep=sleeps.append), "t\n")
        self.assertEqual((run.call_count, sleeps), (3, [2, 4]))
        # An SQL error, a lost session or bad credentials ran a statement or can never succeed: never repeat them.
        for reason in ("sql-error", "connection-lost", "connect-auth", None):
            with patch.object(site, "apply_psql", side_effect=self.failing(reason)) as run:
                with self.assertRaises(site.ApplyError):
                    site.psql({}, "SELECT 1", sleep=lambda _: None)
            self.assertEqual(run.call_count, 1)

    def test_a_refusal_that_outlasts_the_wait_is_reported_with_its_class(self):
        with patch.object(site, "apply_psql", side_effect=self.failing("connect-too-many-connections")) as run:
            with self.assertRaises(site.ApplyError) as caught:
                site.psql({}, "SELECT 1", sleep=lambda _: None)
        self.assertEqual((run.call_count, caught.exception.reason), (len(site.RETRY_DELAYS) + 1, "connect-too-many-connections"))

