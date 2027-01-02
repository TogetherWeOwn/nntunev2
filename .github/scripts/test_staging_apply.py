import hashlib
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest
from types import SimpleNamespace

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import staging_apply

APP_SQL = "SELECT 1;\n"
APP_SHA = hashlib.sha256(APP_SQL.encode()).hexdigest()
MIRROR_SHA = "b" * 64
DB = "nntunev2_staging"
URL_REQUIRE = ("postgresql://migrator:secretpw@ep.example.com"
               f"/{DB}?sslmode=require")
URL_FULL = ("postgresql://migrator:secretpw@ep.example.com"
            f"/{DB}?sslmode=verify-full")
CONSOLE_URL = "postgresql://console:consolepw@ep.example.com/pgbouncer?sslmode=require"
RESERVED = 4242
# What the pooler's console reports for an install reservation: the staging database capped at one server session,
# session pooling, and that session held idle as the migrator.
RESERVATION = {
    "SHOW DATABASES": [{"name": DB, "database": DB, "force_user": "migrator", "pool_mode": "session",
                        "max_connections": "1"}],
    "SHOW USERS": [{"name": "migrator", "pool_mode": ""}],
    "SHOW CONFIG": [{"key": "pool_mode", "value": "transaction"}],
    "SHOW SERVERS": [{"user": "migrator", "database": DB, "state": "idle", "close_needed": "0",
                      "remote_pid": str(RESERVED)}],
}


def console_output(views):
    """The four SHOW views as the CLI's psql prints them: a header row, then rows, a blank line between views."""
    blocks = []
    for view in ("SHOW DATABASES", "SHOW USERS", "SHOW CONFIG", "SHOW SERVERS"):
        head = ["name", "database", "user", "key", "value", "force_user", "pool_mode", "max_connections", "state",
                "close_needed", "remote_pid"]
        blocks.append("\n".join(["|".join(head)] + ["|".join(row.get(k, "") for k in head) for row in views[view]]))
    return "\n\n".join(blocks) + "\n"


def manifest_text():
    return f"""[[migration]]
file = "0001_mb_mirror.sql"
sha256 = "{MIRROR_SHA}"
target = "mirror"

[[migration]]
file = "0054_first.sql"
sha256 = "{APP_SHA}"
target = "app"

[[migration]]
file = "0055_second.sql"
sha256 = "{APP_SHA}"
target = "app"
"""


def renamed_manifest_text():
    return f"""[[migration]]
file = "0054_renamed.sql"
sha256 = "{APP_SHA}"
target = "app"

[[migration.renamed_from]]
file = "0054_original.sql"
sha256 = "{APP_SHA}"
"""


def sealed(manifest, objects):
    import staging_app_schema
    return staging_app_schema.schema_pins(manifest, objects)


# What a clean install of manifest_text()'s app migrations holds: 0054 makes a table and a function, 0055 a second
# table and drops the function.
PINS = sealed([["0054_first.sql", APP_SHA], ["0055_second.sql", APP_SHA]], {
    "function public.gone()": {"0054_first.sql": "3" * 64, "0055_second.sql": None},
    "table public.first": {"0054_first.sql": "1" * 64},
    "table public.second": {"0055_second.sql": "2" * 64}})
CLEAN = [{}, {"function public.gone()": "3" * 64, "table public.first": "1" * 64},
         {"table public.first": "1" * 64, "table public.second": "2" * 64}]


def fake_database(rows, order, database=DB, failing=(), locked=True, untracked=(), schema=None, extra=None):
    """psql reads `rows`, and a clean install's schema with `extra` objects unless `schema` replaces it; the trusted
    runner records its file there when it is the next one in `order`."""
    calls = []

    def run(argv, **kwargs):
        if argv[0] == "psql":
            facts = {"database": database, "rows": rows, "locked": locked, "untracked": list(untracked),
                     "schema": (CLEAN[min(len(rows), 2)] | (extra or {})) if schema is None else schema}
            return SimpleNamespace(returncode=0, stdout=json.dumps(facts) + "\n", stderr="")
        calls.append(pathlib.Path(argv[argv.index("--file") + 1]).name)
        if calls[-1] in failing:
            return SimpleNamespace(returncode=1, stdout="", stderr="boom")
        if order.index(calls[-1]) == len(rows):
            rows.append([calls[-1], APP_SHA])
        return SimpleNamespace(returncode=0, stdout="", stderr="")

    return run, calls


class FakeConnection:
    """The staging CLI's one connection to a fake database holding `rows` and a clean install's schema (plus `extra`
    unless `schema` replaces it). Each write records its file, unless `fail` gives the output psql prints as it stops."""

    def __init__(self, rows, locked=True, untracked=(), schema=None, extra=None, fail=None, refuse_connect=False,
                 pid=RESERVED, lock_free=True):
        self.rows, self.locked, self.untracked, self.schema, self.extra = rows, locked, list(untracked), schema, extra
        self.fail, self.refuse_connect, self.pid, self.lock_free = fail or {}, refuse_connect, pid, lock_free
        self.opened, self.steps, self.closed = 0, [], False

    def __call__(self, child):
        self.opened += 1
        return self

    def run(self, sql, timeout=180):
        if self.refuse_connect:
            raise staging_apply.SessionEnded(["psql: error: connection to server at \"ep.example.com\" failed: FATAL:  "
                                              "remaining connection slots are reserved for roles with the SUPERUSER "
                                              "attribute"])
        if "pg_try_advisory_lock(" in sql:
            self.steps.append("lock")
            return [f"{self.pid}|{str(self.lock_free).lower()}"]
        if "has_ledger" in sql:
            self.steps.append("read")
            schema = (CLEAN[min(len(self.rows), 2)] | (self.extra or {})) if self.schema is None else self.schema
            return [json.dumps({"database": DB, "rows": self.rows, "locked": self.locked,
                                "untracked": self.untracked, "schema": schema})]
        assert staging_apply.LOCK_LOST in sql, "every write re-checks the install lock"
        if "CREATE TABLE IF NOT EXISTS public.schema_migrations" in sql:
            self.steps.append("ledger ddl")
            return []
        file = sql.split("INSERT INTO public.schema_migrations", 1)[1].split("'")[1]
        self.steps.append(f"write {file}")
        assert staging_apply.LATER_RECORDED in sql and staging_apply.SCHEMA_CHANGED in sql, "the write re-checks"
        if file in self.fail:
            raise staging_apply.SessionEnded(self.fail[file].splitlines())
        self.rows.append([file, APP_SHA])
        return []

    def close(self):
        self.closed = True


class StagingApplyTests(unittest.TestCase):
    def _roots(self, manifest):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = pathlib.Path(tmp.name)
        data = root / "data"
        trusted = root / "trusted"
        (data / "migrations").mkdir(parents=True)
        (trusted / ".github/scripts").mkdir(parents=True)
        (data / "migrations/manifest.toml").write_text(manifest)
        (trusted / ".github/scripts/apply_migration.py").write_text(
            "import sys\nsys.exit(0)\n")
        (trusted / ".github/scripts/staging_app_schema.json").write_text(json.dumps(PINS))
        for name in ("0054_first.sql", "0055_second.sql"):  # the reviewed bytes APP_SHA stands for
            (data / "migrations" / name).write_text(APP_SQL)
        return data, trusted, root

    def _install(self, connection, file="0055_second.sql", mode="all-pending", manifest=None, pins=PINS,
                 console=(CONSOLE_URL, RESERVATION)):
        """The staging CLI's apply on a fake connection, behind a pooler whose console reports `console`'s views (None:
        it does not answer); returns what it raised (or None), its stdout and stderr, and its applied_files output.
        `pins` replaces the trusted pins file (a string as written, None to remove it)."""
        import contextlib
        import io
        from unittest.mock import patch

        data, trusted, root = self._roots(manifest or manifest_text())
        pinned = trusted / ".github/scripts/staging_app_schema.json"
        if pins is None:
            pinned.unlink()
        else:
            pinned.write_text(pins if isinstance(pins, str) else json.dumps(pins))
        console_url, views = console
        env = {staging_apply.SECRET_ENV: URL_REQUIRE, "APPLY_PROGRESS": str(root / "progress"),
               "GITHUB_OUTPUT": str(root / "outputs")}
        if console_url:
            env[staging_apply.RESERVATION_ENV] = console_url
        self.console_reads = []

        def pooler_console(argv, input, env, **kwargs):
            if env.get("PGDATABASE") != "pgbouncer":
                raise AssertionError("a second connection")
            self.console_reads.append((env["PGHOST"], env["PGPORT"], env.get("PGOPTIONS"), input))
            return SimpleNamespace(returncode=2 if views is None else 0, stderr="",
                                   stdout="" if views is None else console_output(views))

        out, err = io.StringIO(), io.StringIO()
        raised = None
        with patch.object(staging_apply, "Session", connection), \
                patch.object(staging_apply.subprocess, "run", pooler_console), \
                contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            try:
                staging_apply.apply_files(str(trusted), str(data), file, "tester", mode, DB, env, exclusive=True)
            except staging_apply.StagingApplyError as exc:
                raised = exc
        applied = (root / "outputs").read_text() if (root / "outputs").exists() else ""
        return raised, out.getvalue(), err.getvalue(), applied

    def test_census_binding_and_receipt_fail_closed(self):
        from unittest.mock import patch

        filename = "0051_purge_legacy_provider_credentials.sql"
        head = "10c9e67b73c59efed95c2c693fd2fd1971dbf2e6"
        sha = "ccd14876ce8ed7379c0a03ad1fb4404f12b32f0d31cb470b6b9f1817c8b0e0ca"
        _, _, root = self._roots(manifest_text())
        receipt = root / "census.json"
        env = {"DATA_REVISION": head, "TRUSTED_REVISION": "a" * 40,
               "GITHUB_RUN_ID": "123", "GITHUB_RUN_ATTEMPT": "2", "GITHUB_JOB": "readback",
               "GITHUB_STEP_SUMMARY": str(root / "summary"), staging_apply.SECRET_ENV: URL_REQUIRE}
        with patch.object(staging_apply.subprocess, "run") as query:
            with self.assertRaisesRegex(staging_apply.StagingApplyError, "no approved"):
                staging_apply.run_census(filename, sha, DB, env)
            query.assert_not_called()
        migrator = (staging_apply.SECRET_ENV, "ep.example.com", 5432, "migrator")
        with patch.object(staging_apply, "CENSUS_BINDING", migrator), \
             patch.object(staging_apply.subprocess, "run") as query:
            with self.assertRaisesRegex(staging_apply.StagingApplyError, "no approved"):
                staging_apply.run_census(filename, sha, DB, env)
            query.assert_not_called()
        url = URL_REQUIRE.replace("migrator", "fixture_observer")
        binding = ("FIXTURE_OBSERVER", "ep.example.com", 5432, "fixture_observer")
        with patch.object(staging_apply, "CENSUS_BINDING", binding), \
             patch.object(staging_apply.subprocess, "run") as query, \
             patch.object(staging_apply, "Path", return_value=receipt):
            for changes in ({}, {"FIXTURE_OBSERVER": url.replace(DB, "production")},
                            {"FIXTURE_OBSERVER": url.replace("ep.example.com", "other.example.com")},
                            {"FIXTURE_OBSERVER": URL_REQUIRE}, {"FIXTURE_OBSERVER": url, "DATA_REVISION": "b" * 40}):
                with self.assertRaises(staging_apply.StagingApplyError):
                    staging_apply.run_census(filename, sha, DB, env | changes)
            query.assert_not_called()
            active = env | {"FIXTURE_OBSERVER": url, "PGHOSTADDR": "unused", "PGSSLMODE": "disable"}
            row = "3\t2\t2026-11-18T20:00:00Z\n"
            for status, stdout in ((1, row), (0, "row-id")):
                query.return_value = SimpleNamespace(returncode=status, stdout=stdout, stderr="secretpw")
                with self.assertRaisesRegex(staging_apply.StagingApplyError, r"details redacted$"):
                    staging_apply.run_census(filename, sha, DB, active)
                self.assertFalse(receipt.exists())
            query.return_value = SimpleNamespace(returncode=0, stdout=row, stderr="")
            with patch.dict(os.environ, active, clear=True):
                self.assertEqual(staging_apply.main([
                    "purge-census", "--file", filename, "--expected-sha", sha, "--expect-database", DB]), 0)
            self.assertIn("REPEATABLE READ READ ONLY", query.call_args.kwargs["input"])
            self.assertIn("SET LOCAL row_security = off", query.call_args.kwargs["input"])
            child = query.call_args.kwargs["env"]
            self.assertEqual((child["PGSSLMODE"], child["PGGSSENCMODE"]), ("verify-full", "disable"))
            self.assertFalse({"PGHOSTADDR", staging_apply.SECRET_ENV} & child.keys())
            self.assertIn("statement_timeout=30000", child["PGOPTIONS"])
            self.assertEqual(query.call_args.kwargs["timeout"], 60)
        expected = dict(target="app", database=DB, guard_head=head, guard_sha256=sha, trusted_revision="a" * 40,
                        run_id="123", run_attempt="2", job="readback", observed_at_utc="2026-11-18T20:00:00Z",
                        user_cache_grants=3, provider_owners_without_account_evidence=2)
        self.assertEqual(json.loads(receipt.read_text()), expected)
        self.assertIn(receipt.read_text(), (root / "summary").read_text())

    def test_ledger_audit_reads_one_snapshot_and_redacts_failures(self):
        contents = b"SELECT 1;\n"
        sha = hashlib.sha256(contents).hexdigest()
        data, trusted, root = self._roots(manifest_text().replace(APP_SHA, sha))
        (data / "migrations/0054_first.sql").write_bytes(contents)
        (trusted / "migrations").mkdir()
        (trusted / "migrations/manifest.toml").write_text(manifest_text().replace(APP_SHA, sha))
        env = {"PLANETSCALE_MIGRATOR_URL_STAGING": URL_REQUIRE,
               "GITHUB_STEP_SUMMARY": str(root / "summary"), "AUDIT_RECEIPT": str(root / "audit"),
               "TRUSTED_REVISION": "a" * 40, "DATA_REVISION": "b" * 40,
               "GITHUB_RUN_ID": "123", "GITHUB_RUN_ATTEMPT": "1", "GITHUB_JOB": "readback"}
        row = ["0054_first.sql", sha, "2026-11-17 04:00:00+00", "release:operator```<tag>\x7fé"]
        from unittest.mock import patch
        response = SimpleNamespace(returncode=0, stdout=json.dumps({"database": DB, "plain_table": True, "rows": [row]}))
        with patch.object(staging_apply.subprocess, "run", return_value=response) as runner:
            staging_apply.run_ledger_audit(trusted, data, row[0], sha, DB, env)
        self.assertEqual(runner.call_count, 1)
        self.assertIn("REPEATABLE READ READ ONLY", runner.call_args.kwargs["input"])
        self.assertIn("SET LOCAL row_security = off", runner.call_args.kwargs["input"])
        self.assertIn("SET LOCAL DateStyle = 'ISO, YMD'", runner.call_args.kwargs["input"])
        for plain_table in (False, None, 1):
            response.stdout = json.dumps({"database": DB, "plain_table": plain_table, "rows": [row]})
            with patch.object(staging_apply.subprocess, "run", return_value=response):
                with self.assertRaises(staging_apply.StagingApplyError):
                    staging_apply.run_ledger_audit(trusted, data, row[0], sha, DB, env)
        self.assertIn("-c search_path=pg_catalog", runner.call_args.kwargs["env"]["PGOPTIONS"])
        self.assertNotIn("public", runner.call_args.kwargs["env"]["PGOPTIONS"])
        receipt_text = (root / "audit").read_text()
        self.assertNotIn("secretpw", receipt_text)
        self.assertEqual(json.loads(receipt_text)["rows"][0]["applied_by"], "[redacted]")
        self.assertNotIn(row[3], receipt_text)
        summary = (root / "summary").read_text()
        self.assertEqual(summary.count("```"), 2)
        self.assertEqual(json.loads(summary.split("```json\n")[1].split("```\n")[0])["rows"][0]["applied_by"], "[redacted]")
        response.stdout = json.dumps({"database": "production", "rows": [row]})
        with patch.object(staging_apply.subprocess, "run", return_value=response):
            with self.assertRaises(staging_apply.StagingApplyError):
                staging_apply.run_ledger_audit(trusted, data, row[0], sha, DB, env)
        response.stdout = '{"plain_table":false,"plain_table":true,' + json.dumps(
            {"database": DB, "rows": [row]})[1:]
        with patch.object(staging_apply.subprocess, "run", return_value=response):
            with self.assertRaises(staging_apply.StagingApplyError):
                staging_apply.run_ledger_audit(trusted, data, row[0], sha, DB, env)
        (trusted / "migrations/manifest.toml").write_text(renamed_manifest_text())
        with patch.object(staging_apply.subprocess, "run") as runner:
            with self.assertRaises(staging_apply.StagingApplyError):
                staging_apply.run_ledger_audit(trusted, data, row[0], sha, DB, env)
            runner.assert_not_called()

    def test_ledger_audit_requires_complete_unique_app_prefix(self):
        data, _, _ = self._roots(manifest_text())
        entries = staging_apply.load_entries(data)
        first = ["0054_first.sql", APP_SHA, "2026-11-17 04:00:00+00", "migrator"]
        second = ["0055_second.sql", APP_SHA, "2026-11-17 04:01:00+00", "migrator"]
        validate = staging_apply.validate_ledger_audit
        self.assertEqual(len(validate(entries, [first, second], "0055_second.sql")), 2)
        actor = [*first[:3], "release:operator"]
        self.assertEqual(validate(entries, [actor, second], "0055_second.sql")[0]["applied_by"], "[redacted]")
        historical = [*first[:3], "backfill-2026-11-03 (operator-verified)"]
        self.assertEqual(validate(entries, [historical, second], "0055_second.sql")[0]["applied_by"], "[redacted]")
        for rows in ([second], [first, first, second],
                     [first, [second[0], "f" * 64, *second[2:]]],
                     [first, second, ["0056_other.sql", APP_SHA, *first[2:]]],
                     [first, [*second[:3], "bad\nactor"]]):
            with self.subTest(rows=rows), self.assertRaises(staging_apply.StagingApplyError):
                validate(entries, rows, "0055_second.sql")
        with self.assertRaises(staging_apply.StagingApplyError):
            validate(entries, [first], "0001_mb_mirror.sql")

    def test_ledger_audit_accepts_exact_historical_alias_once(self):
        data, _, _ = self._roots(renamed_manifest_text())
        entries = staging_apply.load_entries(data)
        old = ["0054_original.sql", APP_SHA, "2026-11-17 04:00:00+00", "migrator"]
        new = ["0054_renamed.sql", APP_SHA, *old[2:]]
        self.assertEqual(staging_apply.validate_ledger_audit(entries, [old], "0054_renamed.sql")[0]["file"], old[0])
        with self.assertRaises(staging_apply.StagingApplyError):
            staging_apply.validate_ledger_audit(entries, [old, new], "0054_renamed.sql")

    def test_readback_observes_exact_row_without_apply(self):
        contents = b"SELECT 1;\n"
        sha = hashlib.sha256(contents).hexdigest()
        data, _, root = self._roots(manifest_text().replace(APP_SHA, sha))
        (data / "migrations/0054_first.sql").write_bytes(contents)
        env = {"PLANETSCALE_MIGRATOR_URL_STAGING": URL_REQUIRE,
               "GITHUB_STEP_SUMMARY": str(root / "summary"),
               "READBACK_RECEIPT": str(root / "receipt"),
               "TRUSTED_REVISION": "a" * 40, "DATA_REVISION": "b" * 40,
               "GITHUB_RUN_ID": "123", "GITHUB_RUN_ATTEMPT": "1", "GITHUB_JOB": "observe"}
        valid = f"0054_first.sql\t{sha}\t2026-11-16 01:02:03+00\tactor"
        calls = []

        def fake_psql(argv, **kwargs):
            calls.append((argv, kwargs))
            return SimpleNamespace(returncode=0, stdout=valid.encode())

        from unittest.mock import patch
        with patch.object(staging_apply.subprocess, "run", side_effect=fake_psql), \
             patch.object(staging_apply, "apply_files", side_effect=AssertionError("apply reached")):
            staging_apply.run_readback(str(data), "0054_first.sql", sha, DB, env)
        receipt = json.loads((root / "receipt").read_text())
        self.assertEqual(receipt["applied_by"], "actor")
        self.assertEqual(receipt["kind"], "staging-ledger-readback")
        self.assertIn("not original apply", (root / "summary").read_text())
        self.assertEqual(len(calls), 1)
        argv, kw = calls[0]
        self.assertEqual(argv[0], "psql")
        self.assertNotIn("secretpw", str(argv))
        self.assertEqual(kw["env"]["PGSSLMODE"], "verify-full")
        self.assertIn("default_transaction_read_only=on", kw["env"]["PGOPTIONS"])
        self.assertTrue(kw["input"].startswith(b"SELECT file, sha256, applied_at, applied_by"))
        self.assertNotIn("secretpw", (root / "receipt").read_text())
        with patch.object(staging_apply.subprocess, "run", return_value=SimpleNamespace(returncode=1, stdout="", stderr=URL_REQUIRE)):
            with self.assertRaises(staging_apply.StagingApplyError) as error:
                staging_apply.run_readback(str(data), "0054_first.sql", sha, DB, env)
            self.assertNotIn("secretpw", str(error.exception))
        with self.assertRaises(staging_apply.StagingApplyError):
            staging_apply.evidence_child_env(URL_REQUIRE + "&sslrootcert=/tmp/untrusted", DB)
        for bad in ("", valid + "\n" + valid, valid.replace(sha, "f" * 64)):
            with self.subTest(row=bad), patch.object(staging_apply.subprocess, "run", return_value=SimpleNamespace(returncode=0, stdout=bad.encode())):
                with self.assertRaises(staging_apply.StagingApplyError):
                    staging_apply.run_readback(str(data), "0054_first.sql", sha, DB, env)
        with patch.object(staging_apply.subprocess, "run") as runner:
            for file, digest, db in (("../oops", sha, DB), ("0054_first.sql", "f" * 64, DB),
                                     ("0054_first.sql", sha, "production")):
                with self.assertRaises(staging_apply.StagingApplyError):
                    staging_apply.run_readback(str(data), file, digest, db, env)
            runner.assert_not_called()

    def test_single_mode_refuses_mirror_before_connecting(self):
        def fail_runner(*args, **kwargs):
            raise AssertionError("subprocess must not run for a mirror file")
        data, trusted, _ = self._roots(manifest_text())
        env = {"PLANETSCALE_MIGRATOR_URL_STAGING": URL_REQUIRE,
               "PATH": os.environ["PATH"], "HOME": "/tmp"}
        original = staging_apply.subprocess.run
        staging_apply.subprocess.run = fail_runner
        try:
            with self.assertRaises(staging_apply.StagingApplyError):
                staging_apply.apply_files(str(trusted), str(data),
                                          "0001_mb_mirror.sql", "tester",
                                          "single", DB, env)
        finally:
            staging_apply.subprocess.run = original

    def test_normalize_rejects_malformed_connection_options(self):
        for url in (URL_REQUIRE.replace(".com", ".com:invalid"), URL_REQUIRE + "&sslrootcert=",
                    URL_REQUIRE.removesuffix("require"), URL_REQUIRE.replace("require", "invalid")):
            with self.subTest(url=url), self.assertRaises(staging_apply.StagingApplyError):
                staging_apply.normalize_url(url, DB)

    def test_manifest_cannot_use_symlinked_migrations_directory(self):
        data, _, root = self._roots(manifest_text())
        migrations = data / "migrations"
        original = migrations.rename(root / "other-migrations")
        migrations.symlink_to(original, target_is_directory=True)
        with self.assertRaises(staging_apply.StagingApplyError):
            staging_apply.load_entries(data)

    def test_evidence_child_env_forces_verify_full_over_require(self):
        env = staging_apply.evidence_child_env(URL_REQUIRE, DB)
        self.assertEqual(env["PGSSLMODE"], "verify-full")
        apply_url = staging_apply.normalize_url(URL_REQUIRE, DB)
        self.assertIn("verify-full", apply_url)
        full_env = staging_apply.evidence_child_env(URL_FULL, DB)
        self.assertEqual(full_env["PGSSLMODE"], "verify-full")

    def test_evidence_accepts_renamed_alias_row(self):
        data, _, root = self._roots(renamed_manifest_text())
        summary = root / "summary.md"
        summary.write_text("")
        env = {"PLANETSCALE_MIGRATOR_URL_STAGING": URL_REQUIRE,
               "GITHUB_STEP_SUMMARY": str(summary),
               "PATH": os.environ["PATH"], "HOME": "/tmp"}

        def fake_psql(argv, **kwargs):
            return SimpleNamespace(
                returncode=0,
                stdout=f"0054_original.sql\t{APP_SHA}\t2026-11-11\tci\n".encode())

        original = staging_apply.subprocess.run
        staging_apply.subprocess.run = fake_psql
        try:
            staging_apply.run_evidence(str(data), "0054_renamed.sql",
                                       "0054_renamed.sql", "success", DB, env)
        finally:
            staging_apply.subprocess.run = original
        self.assertIn("0054_original.sql", summary.read_text())

    def test_evidence_rejects_unverified_rows(self):
        from unittest.mock import patch

        data, _, root = self._roots(renamed_manifest_text())
        env = {staging_apply.SECRET_ENV: URL_REQUIRE,
               "GITHUB_STEP_SUMMARY": str(root / "summary"), "APPLY_PROGRESS": str(root / "progress")}
        valid = f"0054_original.sql\t{APP_SHA}\t2026-11-11\tci\n"
        for row in (valid.replace(APP_SHA, MIRROR_SHA), valid + valid):
            with self.subTest(row=row), patch.object(staging_apply.subprocess, "run") as runner:
                runner.return_value = SimpleNamespace(returncode=0, stdout=row.encode())
                with self.assertRaises(staging_apply.StagingApplyError):
                    staging_apply.run_evidence(data, "0054_renamed.sql", "0054_renamed.sql", "success", DB, env)

    def test_first_failure_stops_and_reports_applied_prefix(self):
        data, trusted, root = self._roots(manifest_text())
        output = root / "outputs.txt"
        output.write_text("")
        env = {"PLANETSCALE_MIGRATOR_URL_STAGING": URL_REQUIRE,
               "GITHUB_OUTPUT": str(output), "APPLY_PROGRESS": str(root / "progress"),
               "PATH": os.environ["PATH"], "HOME": "/tmp"}
        fake_runner, calls = fake_database([], ["0054_first.sql", "0055_second.sql"], failing={"0055_second.sql"})

        original = staging_apply.subprocess.run
        staging_apply.subprocess.run = fake_runner
        try:
            with self.assertRaises(staging_apply.StagingApplyError):
                staging_apply.apply_files(str(trusted), str(data),
                                          "0055_second.sql", "tester",
                                          "all-pending", DB, env)
        finally:
            staging_apply.subprocess.run = original
        self.assertEqual(len(calls), 2)
        self.assertEqual(output.read_text().strip(),
                         "applied_files=0054_first.sql")

    def test_conflicting_ledger_is_refused_before_the_runner_starts(self):
        from unittest.mock import patch

        data, trusted, root = self._roots(manifest_text())
        order = ["0054_first.sql", "0055_second.sql"]
        env = {staging_apply.SECRET_ENV: URL_REQUIRE, "APPLY_PROGRESS": str(root / "progress")}
        first, second = ["0054_first.sql", APP_SHA], ["0055_second.sql", APP_SHA]
        histories = {
            "another line's file": ([first, ["0055_other.sql", APP_SHA]], DB),
            "changed checksum": ([["0054_first.sql", MIRROR_SHA]], DB),
            "gap": ([second], DB),
            "duplicate row": ([first, first], DB),
            "longer than the manifest": ([first, second, ["0056_third.sql", APP_SHA]], DB),
            "mirror ledger": ([["0001_mb_mirror.sql", MIRROR_SHA]], DB),
            "wrong database": ([], "postgres"),
        }
        for label, (rows, database) in histories.items():
            for mode, file in (("all-pending", "0055_second.sql"), ("single", "0055_second.sql"),
                               ("single", "0054_first.sql")):
                fake, calls = fake_database([list(row) for row in rows], order, database)
                with self.subTest(label, mode=mode, file=file), patch.object(staging_apply.subprocess, "run", fake):
                    with self.assertRaises(staging_apply.StagingApplyError):
                        staging_apply.apply_files(str(trusted), str(data), file, "tester", mode, DB, env)
                    self.assertEqual(calls, [])
        fake, calls = fake_database([], order)
        with patch.object(staging_apply.subprocess, "run", fake), \
                self.assertRaisesRegex(staging_apply.StagingApplyError, "manifest order"):
            staging_apply.apply_files(str(trusted), str(data), "0055_second.sql", "tester", "single", DB, env)
        self.assertEqual(calls, [])
        for stdout, code in (("", 1), ("not json", 0), ("[]", 0), ('{"database": "x"}', 0)):
            reply = SimpleNamespace(returncode=code, stdout=stdout, stderr="secretpw")
            with self.subTest(stdout=stdout), patch.object(staging_apply.subprocess, "run", return_value=reply) as run, \
                    self.assertRaisesRegex(staging_apply.StagingApplyError, "details redacted$"):
                staging_apply.apply_files(str(trusted), str(data), "0054_first.sql", "tester", "single", DB, env)
            self.assertEqual(run.call_count, 1)

    def test_recorded_alias_counts_once_and_pending_files_apply_in_order(self):
        from unittest.mock import patch

        data, trusted, root = self._roots(renamed_manifest_text() + f"""
[[migration]]
file = "0055_second.sql"
sha256 = "{APP_SHA}"
target = "app"
""")
        rows = [["0054_original.sql", APP_SHA]]
        fake, calls = fake_database(rows, ["0054_renamed.sql", "0055_second.sql"])
        env = {staging_apply.SECRET_ENV: URL_REQUIRE, "APPLY_PROGRESS": str(root / "progress")}
        with patch.object(staging_apply.subprocess, "run", fake):
            staging_apply.apply_files(str(trusted), str(data), "0055_second.sql", "tester", "all-pending", DB, env)
        self.assertEqual(calls, ["0054_renamed.sql", "0055_second.sql"])
        self.assertEqual(rows, [["0054_original.sql", APP_SHA], ["0055_second.sql", APP_SHA]])

    def test_ledger_is_read_again_before_each_write_and_after_the_last(self):
        from unittest.mock import patch

        data, trusted, root = self._roots(manifest_text())
        env = {staging_apply.SECRET_ENV: URL_REQUIRE, "APPLY_PROGRESS": str(root / "progress")}
        for file, mode in (("0055_second.sql", "all-pending"), ("0054_first.sql", "single")):
            rows = []
            fake, calls = fake_database(rows, ["0054_first.sql", "0055_second.sql"])

            def another_writer(argv, **kwargs):
                result = fake(argv, **kwargs)
                if argv[0] != "psql":
                    rows.append(["0099_another_line.sql", APP_SHA])
                return result

            with self.subTest(mode=mode), patch.object(staging_apply.subprocess, "run", another_writer), \
                    self.assertRaisesRegex(staging_apply.StagingApplyError, "not a checksum-valid prefix"):
                staging_apply.apply_files(str(trusted), str(data), file, "tester", mode, DB, env)
            self.assertEqual(len(calls), 1)

    def test_exclusive_install_runs_on_one_connection_under_the_install_lock(self):
        connection = FakeConnection([])
        raised, _out, err, applied = self._install(connection)
        self.assertIsNone(raised, err)
        self.assertEqual((connection.opened, connection.closed), (1, True))
        self.assertEqual(connection.steps, ["lock", "read", "ledger ddl", "write 0054_first.sql", "ledger ddl",
                                            "write 0055_second.sql", "read"])
        self.assertIn("applied_files=0054_first.sql,0055_second.sql", applied)
        connection = FakeConnection([["0054_first.sql", APP_SHA], ["0055_second.sql", APP_SHA]])
        raised, out, _err, _applied = self._install(connection)
        self.assertIsNone(raised)
        self.assertEqual(connection.steps, ["lock", "read", "read"], "a retry over a complete ledger writes nothing")
        self.assertIn("0054_first.sql already recorded; nothing applied", out)
        connection = FakeConnection([])
        raised, *_ = self._install(connection, "0055_second.sql", "single")
        self.assertRegex(str(raised), "manifest order")
        self.assertEqual(connection.steps, ["lock", "read"])

    def test_install_defers_before_any_login_unless_the_pooler_holds_its_one_session(self):
        def views(view, **changed):
            return dict(RESERVATION, **{view: [dict(RESERVATION[view][0], **changed)]})

        unavailable = {
            "no reservation configured": (None, RESERVATION, "no install reservation is configured"),
            "migrator not routed through that pooler": (CONSOLE_URL.replace("ep.", "pooler."), RESERVATION,
                                                        "does not reach the reservation's pooler"),
            "console does not answer": (CONSOLE_URL, None, "did not answer"),
            "no entry for the staging database": (CONSOLE_URL, dict(RESERVATION, **{"SHOW DATABASES": []}),
                                                  "does not cap the staging database at one server session"),
            "entry without a server cap": (CONSOLE_URL, views("SHOW DATABASES", max_connections="0"), "at one server"),
            "entry capped at two": (CONSOLE_URL, views("SHOW DATABASES", max_connections="2"), "at one server"),
            "transaction pooling by default": (CONSOLE_URL, views("SHOW DATABASES", pool_mode=""),
                                               "does not keep each client on one server session"),
            "the migrator's own pool mode": (CONSOLE_URL, views("SHOW USERS", pool_mode="transaction"),
                                             "does not keep each client on one server session"),
            "no held session": (CONSOLE_URL, dict(RESERVATION, **{"SHOW SERVERS": []}), "holds no idle session"),
            "held for another login": (CONSOLE_URL, views("SHOW SERVERS", user="other"), "holds no idle session"),
            "in use by another client": (CONSOLE_URL, views("SHOW SERVERS", state="active"), "holds no idle session"),
            "about to be closed": (CONSOLE_URL, views("SHOW SERVERS", close_needed="1"), "holds no idle session"),
        }
        for label, (console_url, reported, why) in unavailable.items():
            connection = FakeConnection([])
            raised, _out, _err, applied = self._install(connection, console=(console_url, reported))
            with self.subTest(label):
                self.assertRegex(str(raised), f"deferred before any database login: .*{why}.*nothing was written; "
                                              "retry later")
                self.assertEqual(connection.opened, 0, "no PostgreSQL login")
                self.assertEqual(applied.strip(), "applied_files=")
                for host, port, options, _sql in self.console_reads:
                    self.assertEqual((host, port, options), ("ep.example.com", "5432", None))
        connection = FakeConnection([])
        raised, *_ = self._install(connection, console=(CONSOLE_URL, views("SHOW DATABASES", pool_mode="")
                                                        | {"SHOW CONFIG": [{"key": "pool_mode", "value": "session"}]}))
        self.assertIsNone(raised, "session pooling by default reserves the session too")
        self.assertEqual((connection.opened, connection.steps[0]), (1, "lock"))

    def test_exclusive_install_fails_closed_when_its_connection_cannot_hold(self):
        lost = "psql:<stdin>:9: server closed the connection unexpectedly"
        for label, connection, message, reason, steps in (
                ("no free connection slot", FakeConnection([], refuse_connect=True),
                 r"could not connect .*\[connect-too-many-connections\]; nothing was written; retry later", "", []),
                ("the pooler opened a new session instead", FakeConnection([], pid=RESERVED + 1),
                 "a session other than the reserved one; nothing was written; retry later", "", ["lock"]),
                ("another install holds the lock", FakeConnection([], lock_free=False),
                 "another install holds the staging install lock; nothing was written; retry later", "", ["lock"]),
                ("the lock is not this connection's", FakeConnection([], locked=False),
                 "does not hold the staging install lock", "", ["lock", "read"]),
                ("the connection ends during a write", FakeConnection([], fail={"0055_second.sql": lost}),
                 "first failure at migrations/0055_second.sql", "its outcome may be unknown; re-run the install",
                 ["lock", "read", "ledger ddl", "write 0054_first.sql", "ledger ddl", "write 0055_second.sql"])):
            raised, _out, err, applied = self._install(connection)
            with self.subTest(label):
                self.assertRegex(str(raised), message)
                self.assertIn(reason, err)
                self.assertNotIn("ep.example.com", str(raised) + err)
                self.assertEqual(connection.steps, steps)
                self.assertTrue(connection.closed)
                self.assertEqual(applied.strip(), "applied_files=" + ("0054_first.sql" if len(steps) > 4 else ""))

    def test_refusals_from_inside_the_write_transaction_name_their_reason(self):
        from apply_migration import ALREADY_SAME
        drifted = (f"psql:<stdin>:40: ERROR:  {staging_apply.SCHEMA_CHANGED} (function public.gone(), table public.first)"
                   "\nCONTEXT:  PL/pgSQL function inline_code_block line 12 at RAISE")
        for label, output, reason in (
                ("the install lock no longer this session's", f"ERROR:  {staging_apply.LOCK_LOST}",
                 "this run no longer holds the staging install lock; refused before writing"),
                ("a later app migration recorded meanwhile", f"ERROR:  {staging_apply.LATER_RECORDED}",
                 "a later app migration was recorded while it waited"),
                ("the schema rolled back meanwhile", drifted, r"the schema changed while migrations/0054_first\.sql "
                 r"waited \(function public\.gone\(\), table public\.first\); refused before writing it"),
                ("this file recorded by another writer meanwhile", f"ERROR:  {ALREADY_SAME}",
                 "another writer recorded it while it waited")):
            connection = FakeConnection([], fail={"0054_first.sql": output})
            raised, _out, err, applied = self._install(connection)
            with self.subTest(label):
                self.assertRegex(str(raised), "first failure at migrations/0054_first.sql")
                self.assertRegex(err, reason)
                self.assertEqual(connection.steps, ["lock", "read", "ledger ddl", "write 0054_first.sql"])
                self.assertEqual(applied.strip(), "applied_files=")

    def test_empty_ledger_over_existing_objects_is_refused_before_any_write(self):
        for rows, untracked, writes in (([], ["public.users"], []),
                                        ([], [], ["write 0054_first.sql", "write 0055_second.sql"]),
                                        ([["0054_first.sql", APP_SHA]], ["public.users"], ["write 0055_second.sql"])):
            connection = FakeConnection(rows, untracked=untracked)
            raised, *_ = self._install(connection)
            with self.subTest(rows=rows, untracked=untracked):
                if writes:
                    self.assertIsNone(raised)
                else:
                    self.assertRegex(str(raised), r"already holds schema objects \(public\.users\)")
                self.assertEqual([s for s in connection.steps if s.startswith("write")], writes)

    def test_schema_that_is_not_a_clean_install_of_the_ledger_is_refused_before_any_write(self):
        first, second = ["0054_first.sql", APP_SHA], ["0055_second.sql", APP_SHA]
        refused = {
            "a pending migration's table already there": ([first], CLEAN[1] | {"table public.second": "9" * 64},
                                                          "table public.second"),
            "a recorded table of another shape": ([first], CLEAN[1] | {"table public.first": "9" * 64},
                                                  "table public.first"),
            "a complete ledger after a schema rollback": ([first, second], {"table public.first": "1" * 64},
                                                          "table public.second"),
            "a dropped function back": ([first, second], CLEAN[2] | {"function public.gone()": "3" * 64},
                                        r"function public\.gone\(\)"),
        }
        for label, (rows, schema, named) in refused.items():
            connection = FakeConnection([list(row) for row in rows], schema=schema)
            raised, *_ = self._install(connection)
            with self.subTest(label):
                self.assertRegex(str(raised), f"clean install of the {len(rows)} .*{named}")
                self.assertEqual(connection.steps, ["lock", "read"])
        connection = FakeConnection([first], extra={"table public.unpinned": "9" * 64})
        raised, *_ = self._install(connection)
        self.assertIsNone(raised, "an object no app migration makes (an overlay) is not the installer's to judge")
        self.assertIn("write 0055_second.sql", connection.steps)

    def test_pins_that_are_not_the_generated_pins_of_this_exact_manifest_refuse_before_connecting(self):
        objects = PINS["objects"]
        first = objects["table public.first"][0]
        gone = objects["function public.gone()"]

        def changed(versions):
            return dict(PINS, objects={**objects, "table public.first": versions})

        stale = manifest_text().replace(f'file = "0055_second.sql"\nsha256 = "{APP_SHA}"',
                                        f'file = "0055_second.sql"\nsha256 = "{"c" * 64}"')
        variants = {
            "a pin removed": dict(PINS, objects={k: v for k, v in objects.items() if k != "table public.second"}),
            "every pin removed": dict(PINS, objects={}),
            "a digest edited": changed([dict(first, sha256="9" * 64)]),
            "a migration changed": changed([dict(first, migration="0055_second.sql")]),
            "unknown migration": changed([dict(first, migration="0000_unknown.sql")]),
            "duplicate version": changed([first, first]),
            "missing checksum": changed([{"migration": first["migration"]}]),
            "reversed versions": dict(PINS, objects={**objects, "function public.gone()": gone[::-1]}),
            "removal omitted": dict(PINS, objects={**objects, "function public.gone()": gone[:1]}),
            "reversed manifest": dict(PINS, manifest=PINS["manifest"][::-1]),
            "modified seal": dict(PINS, digest="0" * 64),
            "duplicate field": '{"digest":"invalid",' + json.dumps(PINS)[1:],
            "sealed for a shorter manifest": sealed([["0054_first.sql", APP_SHA]],
                                                    {"table public.first": {"0054_first.sql": "1" * 64}}),
            "unsealed format": {"through": "0055_second.sql", "objects": objects},
            "not JSON": "{",
            "missing": None,
        }
        for label, pins in variants.items():
            connection = FakeConnection([])
            raised, *_ = self._install(connection, pins=pins)
            with self.subTest(label):
                self.assertRegex(str(raised), "is not the generated pins of this exact manifest")
                self.assertEqual(connection.opened, 0)
        connection = FakeConnection([])
        raised, *_ = self._install(connection, manifest=stale)
        self.assertRegex(str(raised), "is not the generated pins of this exact manifest",
                         "other bytes under the same last filename make the pins stale")
        self.assertEqual(connection.opened, 0)

    def test_only_trusted_migrator_executes_with_allowlisted_env(self):
        from unittest.mock import patch

        data, trusted, root = self._roots(manifest_text())
        (data / ".github/scripts").mkdir(parents=True, exist_ok=True)
        (data / ".github/scripts/apply_migration.py").write_text(
            "import pathlib; pathlib.Path('pwned.txt').write_text('x')\n")
        stub = trusted / ".github/scripts/apply_migration.py"
        stub.write_text(
            "import os, pathlib\n"
            "pathlib.Path('ran.txt').write_text('ok')\n"
            "pathlib.Path('env.txt').write_text(','.join(sorted(os.environ)))\n")
        output = root / "outputs.txt"
        output.write_text("")
        env = {"PLANETSCALE_MIGRATOR_URL_STAGING": URL_REQUIRE,
               "GITHUB_OUTPUT": str(output), "APPLY_PROGRESS": str(root / "progress"),
               "PATH": os.environ["PATH"], "HOME": "/tmp",
               "FAKE_SECRET": "spike-value", "GITHUB_TOKEN": "spike"}
        with patch.object(staging_apply, "recorded_prefix", return_value=0):
            staging_apply.apply_files(str(trusted), str(data),
                                      "0054_first.sql", "tester",
                                      "single", DB, env)
        self.assertTrue((trusted / "ran.txt").is_file())
        self.assertFalse((trusted / "pwned.txt").exists())
        self.assertFalse((data / "pwned.txt").exists())
        env_keys = (trusted / "env.txt").read_text()
        self.assertIn("DATABASE_URL", env_keys)
        self.assertNotIn("FAKE_SECRET", env_keys)
        self.assertNotIn("GITHUB_TOKEN", env_keys)
        self.assertNotIn("PLANETSCALE_MIGRATOR_URL_STAGING", env_keys)

    def test_driver_subprocess_reaches_its_one_connection_with_relative_roots(self):
        scripts_dir = pathlib.Path(__file__).resolve().parent
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        workspace = pathlib.Path(tmp.name)
        trusted_scripts = workspace / "trusted/.github/scripts"
        data_migrations = workspace / "data/migrations"
        trusted_scripts.mkdir(parents=True)
        data_migrations.mkdir(parents=True)
        for name in ("staging_apply.py", "apply_migration.py", "migration_history.py", "staging_api_schema_gate.py",
                     "staging_app_schema.py"):
            (trusted_scripts / name).write_bytes((scripts_dir / name).read_bytes())
        (trusted_scripts / "staging_app_schema.json").write_text(json.dumps(PINS))
        fake_bin = workspace / "bin"
        fake_bin.mkdir()
        # A psql that answers the pooler console's views, and the CLI's steps over its pipe: the reserved session's pid
        # and the lock, the ledger read from the rows it has recorded, and each step's closing SELECT with its own text,
        # as psql --tuples-only prints it.
        (fake_bin / "psql").write_text(
            "#!/usr/bin/env python3\nimport json, os, pathlib, re, sys\n"
            "pathlib.Path('psql-started').open('a').write(os.environ['PGDATABASE'] + '\\n')\n"
            "if os.environ['PGDATABASE'] == 'pgbouncer':\n"
            f"    sys.stdin.read(); print({json.dumps(console_output(RESERVATION))}, end=''); sys.exit(0)\n"
            f"clean, rows = {json.dumps(CLEAN)}, []\n"
            "for line in sys.stdin:\n"
            "    pathlib.Path('psql-input.log').open('a').write(line)\n"
            "    if line.startswith('SELECT pg_backend_pid()'):\n"
            "        pathlib.Path('lock-taken').touch()\n"
            f"        print('{RESERVED}|true', flush=True)\n"
            "    if (found := re.fullmatch(r\"    '(\\d{4}_\\w+[.]sql)',\\n\", line)):\n"
            "        rows.append([found.group(1), '" + APP_SHA + "'])\n"
            "    if line.startswith(\"SELECT json_build_object('database', current_database(), 'rows', COALESCE(\"):\n"
            f"        print(json.dumps({{'database': '{DB}', 'rows': rows, 'locked': True, 'untracked': [],"
            " 'schema': clean[len(rows)]}), flush=True)\n"
            "    if line.startswith(\"SELECT 'staging-apply-\"):\n"
            "        print(line.split(\"'\")[1], flush=True)\n")
        (fake_bin / "psql").chmod(0o755)
        (data_migrations / "manifest.toml").write_text(manifest_text())
        (data_migrations / "0054_first.sql").write_text(APP_SQL)
        output = workspace / "outputs.txt"
        output.write_text("")
        env = {"PLANETSCALE_MIGRATOR_URL_STAGING": URL_REQUIRE, staging_apply.RESERVATION_ENV: CONSOLE_URL,
               "GITHUB_OUTPUT": str(output),
               "APPLY_PROGRESS": str(workspace / "progress"),
               "PATH": f"{fake_bin}:{os.environ['PATH']}", "HOME": "/tmp"}
        result = subprocess.run(
            [sys.executable, "-E", "-s",
             "trusted/.github/scripts/staging_apply.py", "apply",
             "--trusted-root", "trusted", "--data-root", "data",
             "--file", "0054_first.sql", "--applied-by", "tester",
             "--mode", "single", "--expect-database", DB],
            cwd=str(workspace), env=env, capture_output=True, text=True,
            timeout=120)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("applied_files=0054_first.sql", output.read_text())
        self.assertTrue((workspace / "lock-taken").is_file(), "the CLI applies under the staging install lock")
        self.assertEqual((workspace / "psql-started").read_text(), f"pgbouncer\n{DB}\n",
                         "the pooler's console, then one connection for the whole run")
        sent = (workspace / "psql-input.log").read_text()
        self.assertIn("INSERT INTO public.schema_migrations", sent)
        self.assertIn(staging_apply.SCHEMA_CHANGED, sent)


if __name__ == "__main__":
    unittest.main()
