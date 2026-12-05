import importlib.util
import json
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

_SPEC = importlib.util.spec_from_file_location(
    "staging_music_source_secret", Path(__file__).with_name("staging_music_source_secret.py")
)
script = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(script)

KEY = "k3y-value"
URL = "https://catalog-api.example.com"
SETTINGS = {script.URL_NAME: URL, script.KEY_NAME: KEY,
            script.OWNER_NAME: "synthetic-owner", script.BEARER_NAME: "synthetic-bearer",
            script.CALLBACK_NAME: "{}"}


class MusicSourceSecretTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()

    def run_with(self, **outcomes):
        env = {"RUNNER_TEMP": str(self.dir), **SETTINGS, **outcomes}
        script.main(env)

    def read(self, name):
        return json.loads((self.dir / name).read_text())

    def test_writes_its_own_file_when_no_other_secrets_file_is_uploaded(self):
        self.run_with(PRIVATE_S3_OUTCOME="skipped", TRIAL_IDENTITY_OUTCOME="skipped")
        self.assertEqual(self.read("music-source.json"), SETTINGS)
        self.assertEqual((self.dir / "music-source.json").stat().st_mode & 0o777, 0o600)

    def test_joins_the_file_the_deploy_uploads(self):
        for winner, outcomes in (
            ("private-staging-s3.json", {"PRIVATE_S3_OUTCOME": "success", "TRIAL_IDENTITY_OUTCOME": "success"}),
            ("trial-identity-runner.json", {"TRIAL_IDENTITY_OUTCOME": "success"}),
        ):
            with self.subTest(winner=winner):
                (self.dir / winner).write_text(json.dumps({"OTHER": "x"}))
                self.run_with(**outcomes)
                self.assertEqual(self.read(winner), {"OTHER": "x", **SETTINGS})
                self.assertFalse((self.dir / "music-source.json").exists())
                (self.dir / winner).unlink()

    def test_refuses_a_missing_or_malformed_key(self):
        for key in ("", "has space", "x" * 513):
            with self.subTest(key=len(key)):
                with self.assertRaises(SystemExit) as raised:
                    script.main({"RUNNER_TEMP": str(self.dir), script.URL_NAME: URL, script.KEY_NAME: key})
                self.assertNotIn(key or "\0", str(raised.exception))
        self.assertEqual(list(self.dir.iterdir()), [])

    def test_refuses_a_url_that_is_not_a_bare_https_host(self):
        for url in ("", "http://source.example.com", "https://source.example.com/", "https://Source.example.com",
                    "https://source.example.com.", "https://.example.com", "https://a..example.com",
                    "https://-a.example.com", "https://a-.example.com", "https://localhost", "https://192.0.2.1",
                    "https://source.example.com:8443", "https://" + "a" * 64 + ".com",
                    'https://a.example.com"\nX = "1'):
            with self.subTest(url=url):
                with self.assertRaises(SystemExit) as raised:
                    script.main({"RUNNER_TEMP": str(self.dir), script.URL_NAME: url, script.KEY_NAME: KEY})
                self.assertNotIn(KEY, str(raised.exception))
        self.assertEqual(list(self.dir.iterdir()), [])

    def test_refuses_to_overwrite_an_existing_entry(self):
        for existing in (script.KEY_NAME, script.URL_NAME):
            with self.subTest(existing=existing):
                (self.dir / "private-staging-s3.json").write_text(json.dumps({existing: "old"}))
                with self.assertRaises(SystemExit):
                    self.run_with(PRIVATE_S3_OUTCOME="success")
                self.assertEqual(self.read("private-staging-s3.json"), {existing: "old"})
                self.assertEqual(sorted(p.name for p in self.dir.iterdir()), ["private-staging-s3.json"])

    def test_refuses_to_arm_without_owner_and_ingest_bearer(self):
        for field in (script.OWNER_NAME, script.BEARER_NAME):
            with self.subTest(field=field), self.assertRaisesRegex(SystemExit, field):
                self.run_with(**{field: ""})
        self.assertEqual(list(self.dir.iterdir()), [])


class ArmingStepTests(unittest.TestCase):
    workflow = (Path(__file__).parents[1] / "workflows" / "deploy.yml").read_text()

    def arm_script(self):
        step = re.search(r"- name: Decide request-fulfilment arming\n(.*?)\n      - name:", self.workflow, re.S)
        body = step.group(1).split("        run: |\n", 1)[1]
        return "\n".join(line[10:] for line in body.splitlines())

    def test_requires_exact_flag_and_protected_kofra_window(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            probe = root / "workers/api/check_hyperdrive_cache.sh"
            probe.parent.mkdir(parents=True)
            probe.write_text("#!/bin/sh\n[ \"$1\" = --config-id ] && [ \"$2\" = " + "a" * 32 + " ]\n")
            probe.chmod(0o700)
            for value, mode, armed in (("", "arm", "false"), ("true", "arm", "true"),
                                       ("True", "arm", "false"), ("true", "disarm", "false"),
                                       ("true", "", "false")):
                with self.subTest(value=value, mode=mode), tempfile.NamedTemporaryFile("r") as output:
                    env = {"PATH": "/usr/bin:/bin", "GITHUB_OUTPUT": output.name,
                           "REQUEST_FULFILMENT_STAGING_ENABLED": value, "PROGRAMMATIC_MODE": mode,
                           "KOFRA_ENABLED": "true", "REQUEST_FULFILMENT_INGEST_DB_ID": "a" * 32,
                           "HYPERDRIVE_ID_MB": "b" * 32, "HYPERDRIVE_ID_STAGING": "c" * 32,
                           "PROGRAMMATIC_INGEST_AUTH_DB_ID": "d" * 32,
                           "PROGRAMMATIC_INGEST_WRITER_DB_ID": "e" * 32}
                    subprocess.run(["bash", "-euo", "pipefail", "-c", self.arm_script()],
                                   cwd=root, env=env, check=True)
                    self.assertEqual(output.read(), f"armed={armed}\n")

    def test_later_steps_read_the_arming_output_not_the_variable(self):
        self.assertEqual(self.workflow.count("vars.REQUEST_FULFILMENT_STAGING_ENABLED"), 1)
        for needle in (
            "REQUEST_FULFILMENT_ARMED: ${{ steps.fulfilment-arm.outputs.armed }}",
            "&& steps.fulfilment-arm.outputs.armed == 'true'\n        env:\n          MUSIC_SOURCE_BASE_URL",
        ):
            self.assertIn(needle, self.workflow)


if __name__ == "__main__":
    unittest.main()
