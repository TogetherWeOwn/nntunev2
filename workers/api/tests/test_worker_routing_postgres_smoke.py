#!/usr/bin/env python3
"""Pure-helper tests: python3 -I workers/api/tests/test_worker_routing_postgres_smoke.py"""
import importlib.util, sys, tomllib, unittest
from pathlib import Path
from unittest.mock import patch

spec = importlib.util.spec_from_file_location(
    "smoke", Path(__file__).resolve().parent / "worker_routing_postgres_smoke.py")
smoke = importlib.util.module_from_spec(spec)
sys.modules["smoke"] = smoke
spec.loader.exec_module(smoke)
# The acceptance client tests run here too (CI's bundles leg runs this file).
spec = importlib.util.spec_from_file_location(
    "test_api_acceptance", Path(__file__).resolve().parent / "test_api_acceptance.py")
api_acceptance_tests = importlib.util.module_from_spec(spec)
spec.loader.exec_module(api_acceptance_tests)
StreamLegTest = api_acceptance_tests.StreamLegTest
SHA = "0123456789abcdef0123456789abcdef01234567"
ENV = {"NNTUNE_SMOKE_PG_PASSWORD": "p@ss/w"}


class Helpers(unittest.TestCase):
    def test_fail_closed_settings(self):
        for env in ({}, {**ENV, "NNTUNE_SMOKE_PG_HOST": "example.com"},
                    {**ENV, "NNTUNE_SMOKE_PG_ADMIN_DB": "x;drop"}):
            with self.assertRaises(smoke.Failure):
                smoke.pg_settings(env)
        with self.assertRaises(smoke.Failure):
            smoke.wrangler_toml("postgresql://a:b@127.0.0.1:1/d", "abc")

    def test_classification(self):
        c = smoke.classify
        self.assertEqual(c(404, "application/json", '{"code":"not_found"}'), smoke.NOT_FOUND)
        self.assertEqual(c(500, "application/json", '{"error":"internal error"}'), "other")
        self.assertEqual(c(404, "text/plain; charset=UTF-8", "Not Found"), "other")
        for status in (200, 500):
            self.assertEqual(c(status, "application/json", '{"code":"not_found"}'), "other")

    def test_mirror_files_match_manifest_mirror_targets(self):
        with open(smoke.MANIFEST, "rb") as fh:
            mirror = [m["file"] for m in tomllib.load(fh)["migration"] if m["target"] == "mirror"]
        self.assertEqual(smoke.mirror_files(), mirror)

    def test_refuses_external_database_targets(self):
        with patch.dict(smoke.os.environ, {"GITHUB_ACTIONS": "true", "RUNNER_ENVIRONMENT": "github-hosted",
                                           "DATABASE_URL": "postgresql://x"}):
            with self.assertRaises(smoke.Failure):
                smoke.prerequisites(type("A", (), {"wrangler": None})())

if __name__ == "__main__":
    unittest.main()
