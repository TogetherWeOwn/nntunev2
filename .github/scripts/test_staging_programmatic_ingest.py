"""Offline tests for the Window 3 API configuration renderer."""

import runpy
import subprocess
import tempfile
import textwrap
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

    def test_kofra_arm_pins_the_staging_provider(self):
        env = self.armed | {
            "PROGRAMMATIC_INGEST_KOFRA_ENABLED": "true", "KOFRA_S3_BUCKET": "nntune-staging",
            "KOFRA_S3_ENDPOINT": "https://s3.kofra.app", "KOFRA_S3_REGION": "us-east-1",
        }
        variables, _ = render(env)
        self.assertIn('PROGRAMMATIC_INGEST_S3_BUCKET = "nntune-staging"', variables)
        self.assertIn('PROGRAMMATIC_INGEST_S3_ORIGIN = "https://s3.kofra.app"', variables)
        for overrides in ({"KOFRA_S3_BUCKET": "nntune-prod"}, {"KOFRA_S3_ENDPOINT": "https://other.invalid"}):
            with self.subTest(overrides=overrides), self.assertRaises(ValueError):
                render(env | overrides)
        self.assertEqual(render(env | {"PROGRAMMATIC_INGEST_MODE": "disarm"}), ([], []))

    def test_dispatch_requires_exact_protected_main_and_excludes_other_arms(self):
        workflow = Path(__file__).parents[1] / "workflows/deploy.yml"
        step = workflow.read_text().split("        id: programmatic\n", 1)[1].split("\n      - ", 1)[0]
        script = textwrap.dedent(step.split("        run: |\n", 1)[1])
        stub = 'timeout() { echo live-ref >> "$GITHUB_OUTPUT.calls"; printf "%s\\trefs/heads/main\\n" "$CURRENT_MAIN"; }\nexport -f timeout\n'
        sha = "a" * 40
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "output"
            env = {
                "GITHUB_REPOSITORY": "TogetherWeOwn/nntunev2",
                "GITHUB_REF": "refs/heads/main", "GITHUB_REF_PROTECTED": "true",
                "GITHUB_WORKFLOW_SHA": sha, "GITHUB_SHA": sha, "GITHUB_RUN_ATTEMPT": "1",
                "GITHUB_OUTPUT": str(output), "CURRENT_MAIN": sha, "PINNED_REF": sha, "GH_TOKEN": "fixture",
                "MODE": "arm", "OTHER_MODES_OFF": "true",
                "TRIAL_UPLOAD_ARM": "", "PLAYBACK_ARM": "", "JOURNEY_ARM": "",
            }
            for override in ({}, {"MODE": "disarm"}, {"CURRENT_MAIN": "b" * 40},
                             {"GITHUB_REF_PROTECTED": "false"}, {"GITHUB_RUN_ATTEMPT": "2"},
                             {"OTHER_MODES_OFF": "false"}, {"TRIAL_UPLOAD_ARM": "true"},
                             {"MODE": "off"}, {"PINNED_REF": ""}):
                with self.subTest(override=override):
                    output.write_text("")
                    result = subprocess.run(["bash", "-c", stub + script], timeout=5,
                                            cwd=ROOT, env=env | override, capture_output=True)
                    expected = "mode=arm\n" if not override else "mode=disarm\n" if override == {"MODE": "disarm"} else ""
                    self.assertEqual(result.returncode, 0 if expected else 1, result.stderr.decode())
                    self.assertEqual(output.read_text(), expected)
                    if not override:
                        self.assertEqual(output.with_suffix(".calls").read_text(), "live-ref\n")


class ProgrammaticOverlayTargetTest(unittest.TestCase):
    def setUp(self):
        import sys
        sys.path.insert(0, str(ROOT / ".github/scripts"))
        import staging_programmatic_ingest_schema as overlay
        self.overlay = overlay

    def compose(self, **target):
        return self.overlay.compose(ROOT, ROOT, **target)

    def test_staging_keeps_its_logins_and_isolated_database(self):
        sql, digest = self.compose(database="nntunev2_staging")
        self.assertIn("'nntunev2_staging'", sql)
        self.assertIn(f"oid = {self.overlay.ISOLATED_DATABASE_OID})", sql)
        self.assertNotIn("_production", sql)
        self.assertIn("TO nntune_ingest_session_writer;", sql)
        self.assertIn(f"'programmatic-ingest {digest}'", sql)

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
