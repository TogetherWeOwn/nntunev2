"""Offline tests for the protected staging signup fixture step."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import staging_signup_invites as step  # noqa: E402

ENV = {
    "GITHUB_REPOSITORY": "TogetherWeOwn/nntunev2", "GITHUB_REF": "refs/heads/main",
    "GITHUB_REF_PROTECTED": "true", "PATH": "/usr/bin",
    "PLANETSCALE_MIGRATOR_URL_STAGING": "postgresql://role:synthetic@db.psdb.cloud/nntunev2_staging",
}


def completed(stdout="", stderr="", returncode=0):
    return subprocess.CompletedProcess([], returncode, stdout=stdout, stderr=stderr)


class SignupFixtureTests(unittest.TestCase):
    def run_main(self, result):
        with tempfile.TemporaryDirectory() as tmp:
            env_file = Path(tmp, "env")
            env_file.write_text("")
            with patch.dict("os.environ", {**ENV, "GITHUB_ENV": str(env_file)}, clear=True), \
                    patch.object(step.subprocess, "run", return_value=result) as run:
                try:
                    step.main()
                finally:
                    self.sql = run.call_args.kwargs["input"] if run.call_args else ""
                return env_file.read_text()

    def test_dedicated_issuer_issues_and_audits_every_fixture(self):
        written = self.run_main(completed("1|4\n"))
        fixtures = json.loads(written.removeprefix("STAGING_SIGNUP_FIXTURES="))
        self.assertEqual(len(fixtures), 4)
        self.assertIn(f"id = '{step.ISSUER_ID}'", self.sql)
        self.assertIn("ON CONFLICT DO NOTHING", self.sql)
        self.assertIn("NOT EXISTS (SELECT 1 FROM public.webauthn_credentials", self.sql)
        for fixture in fixtures:
            self.assertNotIn(fixture["code"], self.sql)

    def test_issuer_email_can_never_be_named_by_a_sign_in_request(self):
        # Mirrors workers/api normalize_email: whitespace or no "@" is refused.
        email = step.ISSUER_EMAIL
        self.assertTrue(any(c.isspace() for c in email) or "@" not in email)

    def test_issuer_is_seeded_at_most_once_ever(self):
        sql = step.issue_sql("('a@example.test', 'h')")
        self.assertIn("NOT EXISTS (SELECT 1 FROM public.audit_log", sql)
        self.assertEqual(sql.count(step.SEED_MARKER), 2)

    def test_demoted_issuer_names_the_failed_check(self):
        with self.assertRaisesRegex(step.FixtureError, "not a live, credential-less admin"):
            self.run_main(completed("0|0\n"))
        with self.assertRaisesRegex(step.FixtureError, "issued and audited"):
            self.run_main(completed("1|3\n"))

    def test_sql_error_reports_sqlstate_without_detail_values(self):
        stderr = ('psql:<stdin>:20: ERROR:  23505: duplicate key value violates unique constraint "x"\n'
                  "DETAIL:  Key (code_hash)=(secretvalue) already exists.\n")
        with self.assertRaises(step.FixtureError) as caught:
            self.run_main(completed(stderr=stderr, returncode=3))
        self.assertEqual(str(caught.exception),
                         'SQLSTATE 23505: duplicate key value violates unique constraint "x"')

    def test_connection_error_never_echoes_host_or_role(self):
        stderr = ('psql: error: connection to server at "db.psdb.cloud" (192.0.2.1), port 5432 failed: '
                  'FATAL:  password authentication failed for user "role"\n')
        message = step.sql_failure(2, stderr)
        self.assertEqual(message, "psql exit 2, no SQLSTATE (password authentication failed)")

    def test_unexpected_value_errors_are_withheld(self):
        self.assertEqual(step.describe(ValueError("Port could not be cast: synthetic")), "message withheld")
        self.assertEqual(step.describe(KeyError("GITHUB_ENV")), "missing environment variable GITHUB_ENV")


if __name__ == "__main__":
    unittest.main()
