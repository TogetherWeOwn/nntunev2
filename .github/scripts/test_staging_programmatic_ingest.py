"""Offline tests for the Window 3 API configuration renderer."""

import runpy
import tomllib
import unittest
from pathlib import Path

render = runpy.run_path(str(Path(__file__).with_name("staging_programmatic_ingest.py")))["render"]
ROOT = Path(__file__).resolve().parents[2]


class ProgrammaticConfigTest(unittest.TestCase):
    def setUp(self):
        self.armed = {
            "PROGRAMMATIC_INGEST_MODE": "arm",
            "PROGRAMMATIC_INGEST_AUTH_DB_ID": "a" * 32,
            "PROGRAMMATIC_INGEST_WRITER_DB_ID": "b" * 32,
            "PROGRAMMATIC_INGEST_S3_ORIGIN": "https://synthetic.example.invalid",
            "PROGRAMMATIC_INGEST_S3_REGION": "test-region",
            "INGEST_STAGING_ENABLED": "true",
        }

    def test_default_and_disarm_ignore_armed_settings(self):
        for mode in ("", "disarm"):
            self.assertEqual(render({**self.armed, "PROGRAMMATIC_INGEST_MODE": mode}), ([], []))

    def test_arm_is_scoped_to_staging(self):
        variables, bindings = render(self.armed)
        config = tomllib.loads("\n".join(["[env.staging.vars]", *variables, *bindings]))
        self.assertEqual(set(config["env"]), {"staging"})
        staging = config["env"]["staging"]
        self.assertEqual(staging["vars"]["INGEST_STAGING_ENABLED"], "true")
        self.assertEqual(staging["vars"]["PROGRAMMATIC_INGEST_S3_BUCKET"],
                         "nntunev2-programmatic-ingest-staging")
        self.assertEqual(staging["hyperdrive"], [
            {"binding": "PROGRAMMATIC_INGEST_AUTH_DB", "id": "a" * 32},
            {"binding": "PROGRAMMATIC_INGEST_WRITER_DB", "id": "b" * 32},
        ])

    def test_arm_rejects_unsafe_settings(self):
        for override in (
            {"PROGRAMMATIC_INGEST_MODE": "ARM"},
            {"PROGRAMMATIC_INGEST_S3_ORIGIN": "https://foo.invalid/path"},
            {"PROGRAMMATIC_INGEST_S3_REGION": 'a"\n'},
            {"PROGRAMMATIC_INGEST_AUTH_DB_ID": ""},
            {"PROGRAMMATIC_INGEST_WRITER_DB_ID": "a" * 32},
            {"HYPERDRIVE_ID_STAGING": "a" * 32},
            {"PRIVATE_TRIAL_UPLOAD_DB_STAGING_ID": "b" * 32},
        ):
            with self.subTest(override=override), self.assertRaises(ValueError):
                render({**self.armed, **override})


class ProgrammaticOverlayTargetTest(unittest.TestCase):
    def setUp(self):
        import sys
        sys.path.insert(0, str(ROOT / ".github/scripts"))
        import staging_programmatic_ingest_schema as overlay
        self.overlay = overlay

    def compose(self, **target):
        return self.overlay.compose(ROOT, ROOT, **target)

    def test_production_uses_only_production_logins_and_pinned_oid(self):
        sql, digest = self.compose(database="nntunev2_production", production_oid=24680)
        self.assertEqual(digest, self.compose(database="nntunev2_staging")[1])
        self.assertIn("'nntunev2_production'", sql)
        self.assertIn("oid = 24680)", sql)
        self.assertNotIn(f"oid = {self.overlay.ISOLATED_DATABASE_OID})", sql)
        roles = set(self.overlay.re.findall(r"nntune_ingest_session_\w+", sql))
        self.assertEqual(roles, {"nntune_ingest_session_auth_production",
                                 "nntune_ingest_session_writer_production"})

    def test_target_and_oid_must_agree(self):
        for target in ({"database": "nntunev2_production"},
                       {"database": "nntunev2_production", "production_oid": 0},
                       {"database": "nntunev2_production", "production_oid": "24680"},
                       {"database": "nntunev2_production", "production_oid": True},
                       {"database": "nntunev2_staging", "production_oid": 24680}):
            with self.assertRaises(self.overlay.migrator.ApplyError):
                self.compose(**target)


if __name__ == "__main__":
    unittest.main()
