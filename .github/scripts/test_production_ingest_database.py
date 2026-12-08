"""Offline tests for the production programmatic ingest database step."""

import json
from pathlib import Path
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import production_ingest_database as step  # noqa: E402
import request_fulfilment_database as fulfilment  # noqa: E402

SEED = {
    "environment": "00000000-0000-4000-8000-000000000001", "library": "00000000-0000-4000-8000-000000000002",
    "user_id": "owner_fixture", "credential_id": "credential_fixture", "key_prefix": "ntk_fixture",
    "key_hmac": "f" * 64, "pepper_version": "1", "expires_at": str(int(time.time()) + 30 * 86400),
}


class ProductionIngestDatabaseTest(unittest.TestCase):
    def test_request_fulfilment_grants_keep_the_writer_and_app_roles_separate(self):
        sql = fulfilment.grants("production", "24680", "nntune_runtime_production.fixture")
        self.assertIn("datname = 'nntunev2_production' AND oid = 24680", sql)
        self.assertIn("rolconnlimit = 6", sql)
        self.assertIn('GRANT USAGE ON SCHEMA public TO "nntune_fulfilment_ingest_production"', sql)
        self.assertIn("ON public.ingest_session_reservations TO nntune_fulfilment_ingest_production", sql)
        self.assertIn("BEFORE UPDATE ON %s", sql)
        self.assertIn("GRANT SELECT (user_id) ON public.service_accounts TO nntune_fulfilment_ingest_production", sql)
        self.assertIn("UPDATE (accepted_seq, object_id) ON public.private_library_admissions", sql)
        self.assertNotIn("UPDATE ON public.invite_codes", sql)
        self.assertIn('ON public.fulfilment_jobs TO "nntune_runtime_production"', sql)
        self.assertNotIn("TO nntune_ingest_session_auth", sql)
        self.assertNotIn("TO nntune_ingest_session_writer", sql)
        for oid, role in (("bad", "nntune_runtime_production"), ("24680", "postgres"),
                          ("24680", "runtime;DROP"), ("24680", "nntune_fulfilment_ingest_production")):
            with self.subTest(oid=oid, role=role), self.assertRaises(ValueError):
                fulfilment.grants("production", oid, role)

    def test_seed_is_exact_and_bounded(self):
        self.assertEqual(step.seed({"PRODUCTION_PROGRAMMATIC_INGEST_SEED": json.dumps(SEED)}), SEED)
        for change in ({"extra": "x"}, {"environment": "00000000-0000-1000-8000-000000000001"},
                       {"key_hmac": "F" * 64}, {"user_id": "owner'; DROP"}, {"expires_at": 1800000000},
                       {"credential_id": "c" * 65},
                       {"expires_at": str(int(time.time()) + 60)},
                       {"expires_at": str(int(time.time()) + 366 * 86400)}):
            with self.subTest(change=change), self.assertRaises(ValueError):
                step.seed({"PRODUCTION_PROGRAMMATIC_INGEST_SEED": json.dumps({**SEED, **change})})
        with self.assertRaises(ValueError):
            step.seed({"PRODUCTION_PROGRAMMATIC_INGEST_SEED": json.dumps({k: v for k, v in SEED.items()
                                                                          if k != "library"})})

    def test_seed_sql_pins_database_reach_and_ingest_only_scope(self):
        sql = step.seed_sql(SEED, 24680)
        self.assertIn("datname = 'nntunev2_production' AND oid = 24680", sql)
        self.assertIn("a.grantee = 0 AND a.privilege_type = 'CONNECT'", sql)
        self.assertIn("ARRAY['ingest:submit']", sql)
        self.assertIn("existing rows differ", sql)
        self.assertIn("deleting_at IS NULL FOR SHARE", sql)
        self.assertLess(sql.index("FOR SHARE"), sql.index("INSERT INTO public.storage_environments"))
        self.assertIn("raise exception 'production ingest seed refused: lifetime'", sql.lower())
        self.assertTrue(step.preflight_sql(SEED, 24680).rstrip().endswith("ROLLBACK;"))
        self.assertNotIn("FOR SHARE", step.preflight_sql(SEED, 24680))
        self.assertEqual(sql.count("ON CONFLICT DO NOTHING"), 3)
        self.assertTrue(sql.startswith("BEGIN;") and sql.rstrip().endswith("COMMIT;"))

    def test_apply_refuses_before_any_ddl(self):
        env = {"PRODUCTION_DATABASE_OID": "24680", "PRODUCTION_DB_HOST": "nntune.postgres.psdb.cloud",
               "PRODUCTION_PROGRAMMATIC_INGEST_SEED": json.dumps(SEED),
               "PRODUCTION_PROGRAMMATIC_INGEST_MIGRATOR_URL":
                   "postgresql://migrator:synthetic@nntune.postgres.psdb.cloud:5432/nntunev2_production"}
        with patch.dict(step.os.environ, env, clear=True), patch.object(step, "connection_env", return_value={}), \
                patch.object(step, "install") as install, \
                patch.object(step, "psql", side_effect=ValueError("refused")) as psql:
            self.assertEqual(step.main(["apply"]), 1)
        self.assertIn("BEGIN READ ONLY;", psql.call_args_list[0].args[1])
        install.assert_not_called()
        other = {**env, "PRODUCTION_DB_HOST": "other.postgres.psdb.cloud"}
        with patch.dict(step.os.environ, other, clear=True), patch.object(step, "psql") as psql, \
                patch.object(step, "install") as install:
            self.assertEqual(step.main(["apply"]), 1)
        psql.assert_not_called()
        install.assert_not_called()

    def test_login_checks_cover_every_reviewed_grant(self):
        writer, auth = step.required_grants("writer"), step.required_grants("auth")
        # The reviewer's example: status needs the writer's table-level SELECT on reservations.
        self.assertIn("has_table_privilege(current_user, 'public.ingest_session_reservations', 'SELECT')", writer)
        self.assertIn("has_column_privilege(current_user, 'public.ingest_session_reservations', "
                      "'multipart_upload_id', 'UPDATE')", writer)
        self.assertIn("'public.store_storage_digest_candidate(uuid, uuid, uuid, uuid, bigint, bytea[])', 'EXECUTE'",
                      writer)
        self.assertEqual(auth.count("has_column_privilege(current_user, 'public.native_rest_credentials'"), 12)
        self.assertNotIn("native_rest_credentials", writer)
        text = (step.ROOT / "scripts/programmatic_ingest_grants.sql").read_text()
        for table in set(step.re.findall(r"public\.(\w+)", text)):
            with self.subTest(table=table):
                self.assertIn(f"public.{table}", writer + auth)

    def test_enrollment_is_read_back_through_each_login(self):
        env = {"PRODUCTION_DB_HOST": "nntune.postgres.psdb.cloud",
               "PRODUCTION_PROGRAMMATIC_INGEST_AUTH_LOGIN": "nntune_ingest_session_auth_production.aaaaaaaaaa",
               "PRODUCTION_PROGRAMMATIC_INGEST_WRITER_LOGIN": "nntune_ingest_session_writer_production.aaaaaaaaaa",
               "PRODUCTION_PROGRAMMATIC_INGEST_AUTH_PASSWORD": "synthetic",
               "PRODUCTION_PROGRAMMATIC_INGEST_WRITER_PASSWORD": "synthetic"}
        with patch.object(step, "psql", return_value="enrolled\n") as psql:
            step.verify_enrollment(env, SEED)
        auth, writer = (call.args[1] for call in psql.call_args_list)
        # Exactly the row the Worker accepts: ingest-only, created in the past, within the native ceiling.
        self.assertIn("scopes = ARRAY['ingest:submit']::text[]", auth)
        self.assertIn("created_at <= extract(epoch FROM clock_timestamp())::bigint", auth)
        self.assertIn(f"expires_at <= created_at + {step.MAX_CREDENTIAL_TTL_SECS}", auth)
        self.assertIn(f"key_hmac = '{SEED['key_hmac']}'", auth)
        self.assertIn(f"id = '{SEED['library']}'::uuid", writer)
        with patch.object(step, "psql", return_value=""), self.assertRaises(ValueError):
            step.verify_enrollment(env, SEED)

    def test_arm_proves_one_owner_read_only_through_the_migrator(self):
        sql = step.owner_sql(SEED, 24680)
        self.assertTrue(sql.startswith("BEGIN READ ONLY;") and sql.rstrip().endswith("ROLLBACK;"))
        self.assertNotIn("FOR SHARE", sql)
        self.assertIn(f"owner_id = '{SEED['user_id']}'", sql)
        self.assertIn(f"user_id = '{SEED['user_id']}'", sql)
        self.assertIn("scopes = ARRAY['ingest:submit']::text[]", sql)
        env = {"PRODUCTION_DATABASE_OID": "24680", "PRODUCTION_DB_HOST": "nntune.postgres.psdb.cloud",
               "PRODUCTION_PROGRAMMATIC_INGEST_SEED": json.dumps(SEED)}
        # With a seed, verify-logins refuses without the migrator, so the owner proof cannot be skipped.
        with patch.dict(step.os.environ, env, clear=True), patch.object(step, "verify_login"), \
                patch.object(step, "verify_enrollment"), patch.object(step, "psql") as psql:
            self.assertEqual(step.main(["verify-logins"]), 1)
        psql.assert_not_called()
        env["PRODUCTION_PROGRAMMATIC_INGEST_MIGRATOR_URL"] = \
            "postgresql://migrator:synthetic@nntune.postgres.psdb.cloud:5432/nntunev2_production"
        with patch.dict(step.os.environ, env, clear=True), patch.object(step, "verify_login"), \
                patch.object(step, "verify_enrollment"), patch.object(step, "connection_env", return_value={}), \
                patch.object(step, "psql") as psql:
            self.assertEqual(step.main(["verify-logins"]), 0)
        self.assertIn("enrollment owner", psql.call_args.args[1])

    def test_database_oid_and_modes_fail_closed_with_fixed_text(self):
        for raw in ("", "0", "01", "4294967296", "1e3"):
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                step.database_oid({"PRODUCTION_DATABASE_OID": raw})
        with patch.dict(step.os.environ, {"PRODUCTION_DATABASE_OID": "24680"}, clear=True):
            self.assertEqual(step.main(["unknown"]), 1)
            self.assertEqual(step.main(["apply"]), 1)  # missing migrator URL

    def test_login_identity_is_the_exact_production_role(self):
        env = {"PRODUCTION_DB_HOST": "nntune.postgres.psdb.cloud", "PRODUCTION_DATABASE_OID": "24680",
               "PRODUCTION_PROGRAMMATIC_INGEST_AUTH_LOGIN": "nntune_ingest_session_auth.aaaaaaaaaa",
               "PRODUCTION_PROGRAMMATIC_INGEST_AUTH_PASSWORD": "synthetic"}
        with patch.object(step, "psql") as psql, self.assertRaises(ValueError):
            step.verify_login(env, "auth")
        psql.assert_not_called()
        env["PRODUCTION_PROGRAMMATIC_INGEST_AUTH_LOGIN"] = "nntune_ingest_session_auth_production.aaaaaaaaaa"
        with patch.object(step, "psql", return_value="login\n") as psql:
            step.verify_login(env, "auth")
        query = psql.call_args.args[1]
        self.assertIn("session_user = 'nntune_ingest_session_auth_production'", query)
        self.assertIn("NOT has_database_privilege(current_user, 'nntunev2_staging', 'CONNECT')", query)
        self.assertIn("'DELETE', 'TRUNCATE'", query)
        self.assertIn("a.grantee = 0 AND a.privilege_type = 'CONNECT'", query)
        self.assertIn("'public.native_rest_credentials', 'last_used_at', 'SELECT'", query)
        # The auth login's allow-list holds only its credential columns.
        self.assertNotIn("('public.ingest_session_reservations', 'SELECT')", step.no_other_grants("auth"))
        env.update(PRODUCTION_PROGRAMMATIC_INGEST_WRITER_LOGIN="nntune_ingest_session_writer_production.aaaaaaaaaa",
                   PRODUCTION_PROGRAMMATIC_INGEST_WRITER_PASSWORD="synthetic")
        with patch.object(step, "psql", return_value="login\n") as psql:
            step.verify_login(env, "writer")
        query = psql.call_args.args[1]
        self.assertIn("'public.reserve_storage_digest(uuid, integer)', 'EXECUTE'", query)
        allowed = step.no_other_grants("writer")
        self.assertNotIn("public.native_rest_credentials", allowed)
        self.assertNotIn("public.users", allowed)
        self.assertNotIn("'DELETE')", allowed.split("NOT IN")[1])
        # Columns are compared one by one: an UPDATE on one reservation column never covers principal_id.
        self.assertIn("('public.ingest_session_reservations', 'idle_deadline', 'UPDATE')", allowed)
        self.assertNotIn("'principal_id', 'UPDATE'", allowed)
        self.assertNotIn("('public.ingest_session_reservations', 'UPDATE')", allowed)
        self.assertIn("has_column_privilege(current_user, c.oid, a.attnum, p)", allowed)
        self.assertIn("'MAINTAIN'", allowed)
        # Grants must sit on the reviewed overlay, proven by its receipt.
        _, digest = step.compose(step.ROOT, step.ROOT, database=step.PRODUCTION_DATABASE, production_oid=24680)
        self.assertIn(f"= 'programmatic-ingest {digest}'", query)
        with patch.object(step, "psql", return_value=""), self.assertRaises(ValueError):
            step.verify_login(env, "auth")
        self.assertIn("AND r.rolconnlimit = 6", query)

    def test_role_limit_leaves_headroom_above_the_hyperdrive_pool(self):
        # The reviewed plan: the Window 3 rehearsal values, auth and writer role limit 6 over a pool of 5.
        self.assertEqual(step.role_connection_limit("auth"), 6)
        self.assertEqual(step.role_connection_limit("writer"), 6)
        cases = {"rehearsal": (6, 5, 1, True), "default pool over a 4-limit login": (4, 60, 1, False),
                 "pool equal to the limit": (6, 6, 1, False), "no headroom": (6, 5, 0, False),
                 "unlimited role": (-1, 5, 1, False), "pool absent": (6, None, 1, False),
                 "below Hyperdrive's minimum cap": (6, 4, 1, False), "integral floats": (6.0, 5.0, 1.0, True),
                 "boolean headroom": (6, 5, True, False), "text pool": (6, "5", 1, False),
                 "beyond JavaScript integers": (2**53, 5, 1, False)}
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "plan.json"
            for name, (role, pool, headroom, fits) in cases.items():
                login = {"role_connection_limit": role, "hyperdrive_origin_connection_limit": pool}
                path.write_text(json.dumps({"headroom": headroom, "logins": {"auth": login}}))
                with self.subTest(name):
                    if fits:
                        self.assertEqual(step.role_connection_limit("auth", path), role)
                    else:
                        with self.assertRaisesRegex(ValueError, "lacks headroom"):
                            step.role_connection_limit("auth", path)


if __name__ == "__main__":
    unittest.main()
