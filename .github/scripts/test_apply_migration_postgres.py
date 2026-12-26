#!/usr/bin/env python3
from concurrent.futures import ThreadPoolExecutor
import contextlib
import hashlib
import io
import os
import pathlib
import subprocess
import tempfile
import time
from unittest.mock import patch

import apply_migration


TEST_URL = "postgresql://postgres:ci-throwaway@localhost:5432/nntune_ci"
TEST_DB = "nntune_apply_test"
OTHER_DB = "nntune_ci"

ARGS = ["psql", "--no-psqlrc", "--no-password", "--quiet", "--tuples-only",
        "--no-align", "--set", "ON_ERROR_STOP=1"]


def require_ci_service():
    if (os.environ.get("GITHUB_ACTIONS") != "true"
            or os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted"
            or os.environ.get("APPLY_MIGRATION_TEST_DATABASE_URL") != TEST_URL):
        raise RuntimeError("requires the exact disposable PostgreSQL CI service")


def run_psql(env, sql):
    result = subprocess.run(ARGS, input=sql, env=env, text=True,
                            capture_output=True, timeout=15)
    if result.returncode != 0:
        raise RuntimeError("apply fixture PostgreSQL execution failed")
    return result.stdout.strip()


def scalar(env, sql):
    return run_psql(env, sql)


def assert_psql_fails(env, sql):
    result = subprocess.run(ARGS, input=sql, env=env, text=True,
                            capture_output=True, timeout=15)
    assert result.returncode != 0, "expected psql to fail, but it succeeded"


MIGRATIONS = {
    "0002_alpha.sql": "CREATE TABLE alpha (id int);\n",
    "0003_beta.sql": (
        "CREATE TABLE beta (id int);\n"
        "CREATE TABLE lock_probe (held boolean NOT NULL);\n"
        "INSERT INTO lock_probe SELECT EXISTS (\n"
        "    SELECT 1 FROM pg_locks\n"
        "    WHERE locktype = 'advisory' AND granted AND pid = pg_backend_pid());\n"
    ),
    "0004_broken.sql": "CREATE TABLE should_not_exist (id int);\nSELECT 1 / 0;\n",
    "0005_own_txn.sql": "BEGIN;\nCREATE TABLE own_txn (id int);\nCOMMIT;\n",
}


class Fixture:
    def __init__(self, root):
        self.root = root
        manifest = ""
        for name in sorted(MIGRATIONS):
            (root / name).write_text(MIGRATIONS[name], encoding="utf-8")
            sha = hashlib.sha256(MIGRATIONS[name].encode()).hexdigest()
            manifest += (f'[[migration]]\nfile = "{name}"\ntarget = "app"\n'
                         f'sha256 = "{sha}"\n')
        self.manifest = root / "manifest.toml"
        self.manifest.write_text(manifest, encoding="utf-8")

    def apply(self, name, expect_database=TEST_DB, record_only=False, database=TEST_DB):
        require_ci_service()
        old = os.environ.get("DATABASE_URL")
        os.environ["DATABASE_URL"] = (
            f"postgresql://postgres:ci-throwaway@localhost:5432/{database}")
        argv = ["--file", str(self.root / name),
                "--manifest", str(self.manifest),
                "--applied-by", "apply-fixture",
                "--expect-database", expect_database]
        if record_only:
            argv.append("--record-only")
        try:
            return apply_migration.main(argv)
        finally:
            if old is None:
                del os.environ["DATABASE_URL"]
            else:
                os.environ["DATABASE_URL"] = old


def recorded_files(env):
    return scalar(env, "SELECT string_agg(file, ',' ORDER BY file) "
                       "FROM public.schema_migrations;")


HISTORY_MIGRATIONS = {
    "0010_hist.sql": "CREATE TABLE hist_current (id int);\n",
    "0011_first.sql": "CREATE TABLE hist_first (id int);\n",
    "0012_second.sql": "CREATE TABLE hist_second (id int);\n",
}
BAD_SHA = "f" * 64


def history_manifest(root):
    edges = {
        "0010_hist.sql": [("0010_hist_hop.sql", "0010_hist_prior.sql"),
                          ("0010_hist_prior.sql", "0010_hist.sql")],
        "0011_first.sql": [("0011_first_old.sql", "0011_first.sql")],
    }
    manifest = ""
    for name in sorted(HISTORY_MIGRATIONS):
        (root / name).write_text(HISTORY_MIGRATIONS[name], encoding="utf-8")
        sha = hashlib.sha256(HISTORY_MIGRATIONS[name].encode()).hexdigest()
        manifest += (f'[[migration]]\nfile = "{name}"\ntarget = "app"\n'
                     f'sha256 = "{sha}"\n')
        if name == "0010_hist.sql":
            manifest += (f'renamed_from = [{{ file = "0010_hist_old.sql", '
                         f'sha256 = "{sha}" }}]\n')
        for old, new in edges.get(name, []):
            manifest += ("[[migration.source_rename_history]]\n"
                         f'parent = "{"a" * 40}"\ncommit = "{"b" * 40}"\n'
                         f'old_path = "migrations/{old}"\n'
                         f'new_path = "migrations/{new}"\n'
                         f'old_sha256 = "{"c" * 64}"\nnew_sha256 = "{"d" * 64}"\n')
    path = root / "history-manifest.toml"
    path.write_text(manifest, encoding="utf-8")
    return path


def history_sha(name):
    return hashlib.sha256(HISTORY_MIGRATIONS[name].encode()).hexdigest()


def all_rows(env):
    return scalar(env, "SELECT coalesce(string_agg(file || ':' || sha256, ',' "
                       "ORDER BY file), '') FROM public.schema_migrations;")


def run_history_cases(fixture, manifest, test_env):
    def apply(name, record_only=False):
        saved = fixture.manifest
        fixture.manifest = manifest
        try:
            return fixture.apply(name, record_only=record_only)
        finally:
            fixture.manifest = saved

    def seed(*rows):
        run_psql(test_env, "".join(
            "INSERT INTO public.schema_migrations (file, sha256, applied_by) "
            f"VALUES ('{file}', '{sha}', 'seed');\n" for file, sha in rows))

    def clear():
        run_psql(test_env, "DELETE FROM public.schema_migrations "
                           "WHERE file >= '0010';")

    CONFLICT = "recorded history conflicts with the manifest"

    def refused(name, table, rows, record_only=False, diagnostic=CONFLICT):
        seed(*rows)
        before = all_rows(test_env)
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            code = apply(name, record_only=record_only)
        assert code == 1, (name, rows)
        assert diagnostic in stderr.getvalue(), (name, rows, stderr.getvalue())
        assert all_rows(test_env) == before, "refusal changed recorded rows"
        assert scalar(test_env, f"SELECT to_regclass('public.{table}') IS NULL;") == "t"
        clear()

    base = all_rows(test_env)
    good = history_sha("0010_hist.sql")

    refused("0010_hist.sql", "hist_current", [("0010_hist_prior.sql", BAD_SHA)])
    print("apply-migration-postgres: passed history-different-bytes-refused")

    refused("0010_hist.sql", "hist_current",
            [("0010_hist.sql", good), ("0010_hist_prior.sql", BAD_SHA)])
    print("apply-migration-postgres: passed good-current-bad-history-refused")

    refused("0010_hist.sql", "hist_current",
            [("0010_hist_prior.sql", BAD_SHA)], record_only=True)
    refused("0010_hist.sql", "hist_current",
            [("0010_hist.sql", good), ("0010_hist_prior.sql", BAD_SHA)],
            record_only=True)
    print("apply-migration-postgres: passed history-record-only-refused")

    refused("0010_hist.sql", "hist_current",
            [("0010_hist.sql", good), ("0010_hist_old.sql", good)])
    print("apply-migration-postgres: passed current-and-alias-duplicate-refused")

    refused("0010_hist.sql", "hist_current", [("0010_hist_hop.sql", BAD_SHA)])

    refused("0010_hist.sql", "hist_current", [("0010_hist_prior.sql", good)])

    first = history_sha("0011_first.sql")
    prior_0010 = ("0010_hist.sql", good)
    refused("0012_second.sql", "hist_second",
            [prior_0010, ("0011_first.sql", first),
             ("0011_first_old.sql", BAD_SHA)])
    refused("0012_second.sql", "hist_second",
            [prior_0010, ("0011_first_old.sql", first)])
    print("apply-migration-postgres: passed prior-not-supplied-by-history")
    refused("0012_second.sql", "hist_second",
            [("0010_hist.sql", good), ("0010_hist_old.sql", good),
             ("0011_first.sql", first)])
    print("apply-migration-postgres: passed duplicate-prior-refused")

    assert all_rows(test_env) == base
    assert apply("0010_hist.sql") == 0
    assert apply("0011_first.sql") == 0
    assert apply("0012_second.sql") == 0
    assert scalar(test_env, "SELECT to_regclass('public.hist_second') IS NOT NULL;") == "t"
    clear()
    run_psql(test_env, "DROP TABLE hist_current, hist_first, hist_second;")
    seed(("0010_hist_old.sql", good))
    assert apply("0010_hist.sql") == 0, "alias-recorded identity is an already-recorded no-op"
    assert all_rows(test_env).endswith(f"0010_hist_old.sql:{good}")
    clear()
    print("apply-migration-postgres: passed history-positive-controls")


def run_concurrent_apply(root, env):
    from threading import Barrier

    name = "0020_concurrent.sql"
    body = "SELECT pg_sleep(0.25);\nCREATE TABLE concurrent_probe (id int);\n"
    (root / name).write_text(body, encoding="utf-8")
    sha = hashlib.sha256(body.encode()).hexdigest()
    manifest = root / "concurrent.toml"
    manifest.write_text(f'[[migration]]\nfile = "{name}"\ntarget = "app"\nsha256 = "{sha}"\n')
    sql, *_ = apply_migration.compose(root / name, manifest, "concurrency-fixture",
                                      expect_database=TEST_DB)
    start = Barrier(2, timeout=10)

    def apply(_index):
        start.wait()
        try:
            apply_migration.psql(env, sql, single_transaction=True)
            return "applied"
        except apply_migration._AlreadyRecorded as recorded:
            assert recorded.same
            return "same"

    with ThreadPoolExecutor(max_workers=2) as pool:
        assert sorted(pool.map(apply, range(2))) == ["applied", "same"]
    assert scalar(env, "SELECT count(*) FROM public.schema_migrations "
                       f"WHERE file = '{name}' AND sha256 = '{sha}';") == "1"
    assert scalar(env, "SELECT to_regclass('public.concurrent_probe') IS NOT NULL;") == "t"
    print("apply-migration-postgres: passed concurrent-apply-exactly-once")


def run_off_runner_refusals():
    ci = {"GITHUB_ACTIONS": "true", "RUNNER_ENVIRONMENT": "github-hosted",
          "APPLY_MIGRATION_TEST_DATABASE_URL": TEST_URL}
    off_runner = [{}, {**ci, "RUNNER_ENVIRONMENT": "self-hosted"},
                  *({k: v for k, v in ci.items() if k != missing} for missing in ci)]
    with tempfile.TemporaryDirectory() as tmp:
        fixture = Fixture(pathlib.Path(tmp))
        for environment in off_runner:
            for entry in (main, lambda: fixture.apply("0002_alpha.sql")):
                with patch.dict(os.environ, environment, clear=True), \
                        patch.object(subprocess, "run") as started:
                    try:
                        entry()
                    except RuntimeError as error:
                        assert str(error) == "requires the exact disposable PostgreSQL CI service", error
                    else:
                        raise AssertionError(f"started off the runner with {sorted(environment)}")
                started.assert_not_called()
    print("apply-migration-postgres: passed off-runner-refused")


def main():
    require_ci_service()
    env = {k: v for k, v in os.environ.items() if k in ("PATH", "HOME", "LANG", "LC_ALL")}
    env.update({
        "PGHOST": "localhost", "PGPORT": "5432", "PGUSER": "postgres",
        "PGPASSWORD": "ci-throwaway", "PGDATABASE": "nntune_ci",
        "PGSSLMODE": "disable", "PGCONNECT_TIMEOUT": "5",
    })
    run_psql(env, f"CREATE DATABASE {TEST_DB};")
    test_env = {**env, "PGDATABASE": TEST_DB}
    try:
        with tempfile.TemporaryDirectory() as tmp:
            fixture = Fixture(pathlib.Path(tmp))

            assert fixture.apply("0002_alpha.sql", expect_database=OTHER_DB) == 1
            assert scalar(test_env, "SELECT to_regclass('public.schema_migrations') IS NULL;") == "t"
            assert scalar(test_env, "SELECT to_regclass('public.alpha') IS NULL;") == "t"
            print("apply-migration-postgres: passed wrong-database-ddl")

            assert fixture.apply("0003_beta.sql") == 1
            assert scalar(test_env, "SELECT to_regclass('public.beta') IS NULL;") == "t"
            assert recorded_files(test_env) == ""
            print("apply-migration-postgres: passed out-of-order-refused")

            assert fixture.apply("0002_alpha.sql") == 0
            assert fixture.apply("0003_beta.sql") == 0
            assert recorded_files(test_env) == "0002_alpha.sql,0003_beta.sql"
            assert scalar(test_env, "SELECT held FROM lock_probe;") == "t"
            print("apply-migration-postgres: passed in-order-and-lock-held")

            assert fixture.apply("0002_alpha.sql") == 0
            assert recorded_files(test_env) == "0002_alpha.sql,0003_beta.sql"
            print("apply-migration-postgres: passed already-recorded-noop")

            assert fixture.apply("0004_broken.sql") == 1
            assert scalar(test_env, "SELECT to_regclass('public.should_not_exist') IS NULL;") == "t"
            assert recorded_files(test_env) == "0002_alpha.sql,0003_beta.sql"
            print("apply-migration-postgres: passed mid-migration-failure-atomic")

            sql, *_ = apply_migration.compose(
                fixture.root / "0004_broken.sql", fixture.manifest, "apply-fixture",
                record_only=True, expect_database=OTHER_DB)
            try:
                apply_migration.psql(test_env, sql, single_transaction=True)
            except apply_migration.ApplyError as exc:
                assert "does not match --expect-database" in str(exc), exc
            else:
                raise AssertionError("record-only against wrong database was accepted")
            assert recorded_files(test_env) == "0002_alpha.sql,0003_beta.sql"
            print("apply-migration-postgres: passed record-only-wrong-database")

            run_psql(test_env, MIGRATIONS["0005_own_txn.sql"])
            assert fixture.apply("0005_own_txn.sql", record_only=True) == 1, \
                "0005 must refuse while 0004 is unrecorded"
            assert fixture.apply("0004_broken.sql", record_only=True) == 0
            assert fixture.apply("0005_own_txn.sql", record_only=True) == 0
            assert recorded_files(test_env) == (
                "0002_alpha.sql,0003_beta.sql,0004_broken.sql,0005_own_txn.sql")
            print("apply-migration-postgres: passed record-only-in-order")

            run_psql(test_env, "GRANT INSERT, SELECT ON public.schema_migrations TO PUBLIC;")
            apply_migration.psql(
                test_env, apply_migration.ddl_sql(TEST_DB), single_transaction=True)
            grants = scalar(test_env, """
                SELECT string_agg(a.privilege_type, ',' ORDER BY a.privilege_type)
                FROM pg_class c CROSS JOIN aclexplode(c.relacl) a
                WHERE c.oid = to_regclass('public.schema_migrations')
                  AND a.grantee = 0;""")
            assert grants == "SELECT", f"expected only SELECT for PUBLIC, got {grants!r}"
            print("apply-migration-postgres: passed write-privileges-pinned")

            run_psql(test_env, "CREATE ROLE apply_column_sneak;")
            try:
                run_psql(test_env, """
                    GRANT INSERT (file, sha256, applied_by)
                        ON public.schema_migrations TO apply_column_sneak;
                    GRANT SELECT (file)
                        ON public.schema_migrations TO apply_column_sneak;
                    GRANT UPDATE (applied_by)
                        ON public.schema_migrations TO PUBLIC;""")
                forged = ("SET ROLE apply_column_sneak;\n"
                          "INSERT INTO public.schema_migrations "
                          "(file, sha256, applied_by) VALUES "
                          f"('0006_forged.sql', '{'f' * 64}', 'sneak');")
                run_psql(test_env, forged)
                run_psql(test_env, "DELETE FROM public.schema_migrations "
                                   "WHERE file = '0006_forged.sql';")
                apply_migration.psql(
                    test_env, apply_migration.ddl_sql(TEST_DB),
                    single_transaction=True)
                write_grants = scalar(test_env, """
                    SELECT count(*) FROM pg_class c
                    JOIN pg_attribute t ON t.attrelid = c.oid
                    CROSS JOIN aclexplode(t.attacl) a
                    WHERE c.oid = to_regclass('public.schema_migrations')
                      AND a.privilege_type IN ('INSERT', 'UPDATE', 'REFERENCES')
                      AND a.grantee <> c.relowner;""")
                assert write_grants == "0", \
                    f"expected no non-owner column write grants, got {write_grants!r}"
                sneak_grants = scalar(test_env, """
                    SELECT string_agg(DISTINCT a.privilege_type, ',')
                    FROM pg_attribute t CROSS JOIN aclexplode(t.attacl) a
                    WHERE t.attrelid = to_regclass('public.schema_migrations')
                      AND a.grantee = (SELECT oid FROM pg_roles
                                       WHERE rolname = 'apply_column_sneak');""")
                assert sneak_grants == "SELECT", \
                    f"expected only SELECT for the sneak role, got {sneak_grants!r}"
                assert_psql_fails(test_env, forged)
                assert recorded_files(test_env) == (
                    "0002_alpha.sql,0003_beta.sql,0004_broken.sql,0005_own_txn.sql")
            finally:
                run_psql(test_env, "DROP OWNED BY apply_column_sneak;\n"
                                   "DROP ROLE apply_column_sneak;")
            print("apply-migration-postgres: passed column-write-privileges-pinned")

            # The cases below each bring a manifest that lists none of these rows, and the runner refuses a
            # ledger holding rows its manifest does not list, so they start from an empty ledger.
            run_psql(test_env, "DELETE FROM public.schema_migrations;")
            run_history_cases(fixture, history_manifest(fixture.root), test_env)
            run_concurrent_apply(fixture.root, test_env)

        import apply_migration_runtime_cases
        apply_migration_runtime_cases.run(env, test_env)
    finally:
        run_psql(env, f"DROP DATABASE {TEST_DB};")


if __name__ == "__main__":
    run_off_runner_refusals()
    main()
