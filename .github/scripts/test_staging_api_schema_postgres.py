#!/usr/bin/env python3
import json
import os
import subprocess
from unittest.mock import patch

import staging_api_schema_gate as gate
import staging_apply


TEST_URL = "postgresql://postgres:ci-throwaway@localhost:5432/nntune_ci"
A_SHA, B_SHA = "a" * 64, "b" * 64
EXPECTED = [
    ("0002_alpha.sql", A_SHA, ()),
    ("0003_beta.sql", B_SHA, (("0001_beta_old.sql", B_SHA),)),
]
PUBLIC_TABLE = f"""
CREATE TABLE public.schema_migrations (
    file       TEXT PRIMARY KEY,
    sha256     TEXT NOT NULL,
    applied_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    applied_by TEXT NOT NULL
);
INSERT INTO public.schema_migrations (file, sha256, applied_by) VALUES
    ('0002_alpha.sql', '{A_SHA}', 'fixture'),
    ('0003_beta.sql', '{B_SHA}', 'fixture');
"""
DROP_TABLE = "DROP TABLE IF EXISTS public.schema_migrations;\n"


def shadow(ddl):
    return (
        "CREATE SCHEMA schema_gate_fixture;\n"
        "SET search_path = schema_gate_fixture, public;\n" + ddl,
        "DROP SCHEMA schema_gate_fixture CASCADE;\n",
    )


FIXTURES = {
    "public-only": ("", "", True),
    "other-name": (*shadow("CREATE TABLE schema_gate_fixture.other (id bigint);"), True),
    "table": (*shadow("CREATE TABLE schema_gate_fixture.schema_migrations (id bigint);"), False),
    "partitioned-table": (*shadow(
        "CREATE TABLE schema_gate_fixture.schema_migrations (id bigint) PARTITION BY RANGE (id);"
    ), False),
    "view": (*shadow("CREATE VIEW schema_gate_fixture.schema_migrations AS SELECT 1 AS id;"), False),
    "materialized-view": (*shadow(
        "CREATE MATERIALIZED VIEW schema_gate_fixture.schema_migrations AS SELECT 1 AS id;"
    ), False),
    "sequence": (*shadow("CREATE SEQUENCE schema_gate_fixture.schema_migrations;"), False),
    "index": (*shadow(
        "CREATE TABLE schema_gate_fixture.anchor (id bigint);\n"
        "CREATE INDEX schema_migrations ON schema_gate_fixture.anchor (id);"
    ), False),
    "partitioned-index": (*shadow(
        "CREATE TABLE schema_gate_fixture.anchor (id bigint) PARTITION BY RANGE (id);\n"
        "CREATE INDEX schema_migrations ON schema_gate_fixture.anchor (id);"
    ), False),
    "composite": (*shadow("CREATE TYPE schema_gate_fixture.schema_migrations AS (id bigint);"), False),
    "temp-exception": (
        "CREATE TEMP TABLE schema_migrations (id bigint);", "", True,
    ),
    "information-schema-exception": (
        "CREATE VIEW information_schema.schema_migrations AS SELECT 1 AS id;",
        "DROP VIEW information_schema.schema_migrations;", True,
    ),
    "catalog-exception": (
        "SET allow_system_table_mods = on;\n"
        "CREATE VIEW pg_catalog.schema_migrations AS SELECT 1 AS id;",
        "DROP VIEW pg_catalog.schema_migrations;", True,
    ),
    "missing-table": (DROP_TABLE, "", False),
    "missing-column": ("ALTER TABLE public.schema_migrations DROP COLUMN sha256;", "", False),
    "wrong-type": (
        "ALTER TABLE public.schema_migrations DROP COLUMN sha256;\n"
        "ALTER TABLE public.schema_migrations ADD COLUMN sha256 bigint;", "", False),
    "missing-row": (
        "DELETE FROM public.schema_migrations WHERE file = '0003_beta.sql';", "", False),
    "extra-row": (
        f"INSERT INTO public.schema_migrations (file, sha256, applied_by) "
        f"VALUES ('0004_extra.sql', '{'d' * 64}', 'fixture');", "", False),
    "sha-mismatch": (
        f"UPDATE public.schema_migrations SET sha256 = '{'e' * 64}' "
        "WHERE file = '0002_alpha.sql';", "", False),
    "renamed-row": (
        "DELETE FROM public.schema_migrations WHERE file = '0003_beta.sql';\n"
        f"INSERT INTO public.schema_migrations (file, sha256, applied_by) "
        f"VALUES ('0001_beta_old.sql', '{B_SHA}', 'fixture');", "", True),
    "double-apply": (
        f"INSERT INTO public.schema_migrations (file, sha256, applied_by) "
        f"VALUES ('0001_beta_old.sql', '{B_SHA}', 'fixture');", "", False),
    "non-owner-write-grant": (
        "GRANT INSERT ON public.schema_migrations TO PUBLIC;",
        "REVOKE INSERT ON public.schema_migrations FROM PUBLIC;", False),
    "non-owner-read-grant": (
        "GRANT SELECT ON public.schema_migrations TO PUBLIC;",
        "REVOKE SELECT ON public.schema_migrations FROM PUBLIC;", True),
    "non-owner-column-write-grant": (
        "CREATE ROLE column_gate_sneak;\n"
        "GRANT INSERT (file, sha256, applied_by) "
        "ON public.schema_migrations TO column_gate_sneak;",
        "REVOKE INSERT (file, sha256, applied_by) "
        "ON public.schema_migrations FROM column_gate_sneak;\n"
        "DROP ROLE column_gate_sneak;", False),
    "non-owner-column-read-grant": (
        "CREATE ROLE column_gate_reader;\n"
        "GRANT SELECT (file, sha256) "
        "ON public.schema_migrations TO column_gate_reader;",
        "REVOKE SELECT (file, sha256) "
        "ON public.schema_migrations FROM column_gate_reader;\n"
        "DROP ROLE column_gate_reader;", True),
}

ARGS = ["psql", "--no-psqlrc", "--no-password", "--quiet", "--tuples-only",
        "--no-align", "--set", "ON_ERROR_STOP=1"]


def psql(args, **kwargs):
    result = subprocess.run(args, **kwargs)
    if result.returncode != 0:
        raise RuntimeError("schema fixture PostgreSQL execution failed")
    return result


def exec_sql(env, sql):
    psql(ARGS, input=sql, env=env, text=True, capture_output=True, timeout=15)


def assert_verdict(env, name):
    setup, cleanup, expected = FIXTURES[name]
    synthetic = {
        "CLOUDFLARE_API_TOKEN": "synthetic-token",
        "CLOUDFLARE_ACCOUNT_ID": "a" * 32,
        "HYPERDRIVE_ID_STAGING": "b" * 32,
        "PLANETSCALE_MIGRATOR_URL_STAGING":
            "postgresql://fixture:synthetic-password@database.example.test/nntunev2_staging",
    }
    payload = {"success": True, "result": {"origin": {
        "scheme": "postgres", "host": "database.example.test", "port": 5432,
        "database": "nntunev2_staging",
    }}}

    def run(args, **options):
        options["env"] = env
        if name == "temp-exception" and "pg_class" in options.get("input", ""):
            options["input"] = setup + "\n" + options["input"]
        return psql(args, **options)

    exec_sql(env, PUBLIC_TABLE + ("" if name == "temp-exception" else setup))
    try:
        try:
            gate.check(synthetic, fetch=lambda _: payload, run=run, expected=EXPECTED)
            actual = True
        except gate.CategorizedFailure:
            actual = False
    finally:
        exec_sql(env, cleanup + DROP_TABLE)
    assert actual == expected, f"{name}: expected verdict {expected}, got {actual}"


def assert_audit_snapshot(env):
    exec_sql(env, PUBLIC_TABLE + """
        CREATE ROLE audit_fixture_reader;
        GRANT SELECT ON public.schema_migrations TO audit_fixture_reader;
        ALTER TABLE public.schema_migrations ENABLE ROW LEVEL SECURITY;
        CREATE POLICY audit_fixture_filter ON public.schema_migrations
            FOR SELECT TO audit_fixture_reader USING (file = '0002_alpha.sql');
    """)
    try:
        prefix = "SET ROLE audit_fixture_reader; SET DateStyle = 'SQL, DMY';\n"
        filtered = psql(ARGS, input=prefix + "SELECT count(*) FROM public.schema_migrations;",
                        env=env, text=True, capture_output=True, timeout=15)
        assert filtered.stdout.strip() == "1", "RLS fixture did not filter rows"
        refused = subprocess.run(ARGS, input=prefix + staging_apply.AUDIT_SQL,
                                 env=env, text=True, capture_output=True, timeout=15)
        assert refused.returncode != 0, "audit accepted row-filtered evidence"
        exec_sql(env, "ALTER TABLE public.schema_migrations DISABLE ROW LEVEL SECURITY;")
        result = psql(ARGS, input=prefix + staging_apply.AUDIT_SQL,
                      env=env, text=True, capture_output=True, timeout=15)
        payload = json.loads(result.stdout)
        assert payload['plain_table'] is True and len(payload['rows']) == 2
        for row in payload['rows']:
            assert staging_apply.re.fullmatch(r"[0-9 :.+TZ-]+", row[2]), row[2]
    finally:
        exec_sql(env, DROP_TABLE + "DROP ROLE audit_fixture_reader;")
    print("staging-ledger-audit-postgres: passed RLS refusal and DateStyle")


def assert_purge_census(env):
    exec_sql(env, """
        CREATE TABLE public.users (id int, role text, deleting_at timestamptz,
            legacy_vault_established bool, created_at timestamptz);
        INSERT INTO public.users SELECT i, CASE WHEN i = 8 THEN 'admin' ELSE 'member' END,
            CASE WHEN i = 5 THEN now() END, i = 4, now() FROM generate_series(1, 10) AS i;
        CREATE TABLE public.providers (user_id int);
        INSERT INTO public.providers VALUES (1), (1), (2), (3), (4), (6), (7), (10);
        CREATE TABLE public.user_cache_grants AS SELECT i FROM generate_series(1, 2) AS i;
        CREATE TABLE public.sessions (user_id int, revoked bool);
        INSERT INTO public.sessions VALUES (6, true), (10, false);
        CREATE TABLE public.webauthn_credentials AS SELECT 7 AS user_id;
        CREATE TABLE public.auth_challenges AS SELECT 2 AS user_id, now() + interval '1h' AS expires_at;
        CREATE TABLE public.magic_link_tokens AS SELECT 3 AS user_id, now() + interval '1h' AS expires_at;
    """)
    options = dict(input=staging_apply.CENSUS_SQL, text=True, capture_output=True, timeout=15)
    for added_owner, expected in ((None, 3), (8, 4), (5, 5)):
        if added_owner is not None:
            exec_sql(env, f"INSERT INTO public.providers VALUES ({added_owner});")
        output = psql(ARGS + ["-F", "\t"], env=env, **options).stdout
        assert staging_apply.re.fullmatch(rf"2\t{expected}\t[0-9T:Z-]+\n", output), "unexpected census aggregates"
    wrong_db = psql(ARGS, env={**env, "PGDATABASE": "nntune_ci"}, **options)
    assert not wrong_db.stdout, "census counted rows without verifying the database"
    print("staging-purge-census-postgres: passed exact query and database refusal")


def run_off_runner_refusals():
    ci = {"GITHUB_ACTIONS": "true", "RUNNER_ENVIRONMENT": "github-hosted",
          "SCHEMA_GATE_TEST_DATABASE_URL": TEST_URL}
    off_runner = [{}, {**ci, "RUNNER_ENVIRONMENT": "self-hosted"},
                  *({k: v for k, v in ci.items() if k != missing} for missing in ci)]
    for environment in off_runner:
        with patch.dict(os.environ, environment, clear=True), \
                patch.object(subprocess, "run") as started:
            try:
                main()
            except RuntimeError as error:
                assert str(error) == "requires the exact disposable PostgreSQL CI service", error
            else:
                raise AssertionError(f"started off the runner with {sorted(environment)}")
        started.assert_not_called()
    print("staging-schema-postgres: passed off-runner-refused")


def main():
    if (os.environ.get("GITHUB_ACTIONS") != "true"
            or os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted"
            or os.environ.get("SCHEMA_GATE_TEST_DATABASE_URL") != TEST_URL):
        raise RuntimeError("requires the exact disposable PostgreSQL CI service")
    env = {k: v for k, v in os.environ.items() if k in ("PATH", "HOME", "LANG", "LC_ALL")}
    env.update({
        "PGHOST": "localhost", "PGPORT": "5432", "PGUSER": "postgres",
        "PGPASSWORD": "ci-throwaway", "PGDATABASE": "nntune_ci",
        "PGSSLMODE": "disable", "PGCONNECT_TIMEOUT": "5",
        "PGOPTIONS": "-c statement_timeout=5000 -c lock_timeout=1000",
    })
    exec_sql(env, "CREATE DATABASE nntunev2_staging;")
    fixture_env = {**env, "PGDATABASE": "nntunev2_staging"}
    try:
        assert_audit_snapshot(fixture_env)
        assert_purge_census(fixture_env)
        for name in FIXTURES:
            assert_verdict(fixture_env, name)
            print(f"staging-schema-postgres: passed {name}")

        mutations = (
            ("inverted exclusion", "AND NOT EXISTS (SELECT 1 FROM pg_class c JOIN",
             "AND EXISTS (SELECT 1 FROM pg_class c JOIN", "public-only"),
            ("dropped pg_temp exclusion",
             "AND n.nspname NOT LIKE 'pg\\_temp\\_%'", "AND true", "temp-exception"),
            ("dropped write-grant exclusion",
             "AND a.privilege_type IN ('INSERT','UPDATE','DELETE','TRUNCATE','REFERENCES','TRIGGER')\n"
             "                 AND a.grantee <> c.relowner",
             "AND a.privilege_type IN ('INSERT','UPDATE','DELETE','TRUNCATE','REFERENCES','TRIGGER')\n"
             "                 AND false",
             "non-owner-write-grant"),
            ("dropped column write-grant exclusion",
             "AND a.privilege_type IN ('INSERT','UPDATE','REFERENCES')\n"
             "                 AND a.grantee <> c.relowner",
             "AND a.privilege_type IN ('INSERT','UPDATE','REFERENCES')\n"
             "                 AND false",
             "non-owner-column-write-grant"),
            *((f"omitted {fixture} kind", "WHERE c.relname='schema_migrations'",
               "WHERE c.relname='schema_migrations' AND c.relkind IN ('r','p','v','m','f','S')", fixture)
              for fixture in ("index", "partitioned-index", "composite")),
        )
        for name, before, after, fixture in mutations:
            assert gate.GUARD_SQL.count(before) == 1, f"{name}: mutation anchor changed"
            with patch.object(gate, "GUARD_SQL", gate.GUARD_SQL.replace(before, after, 1)):
                try:
                    assert_verdict(fixture_env, fixture)
                except AssertionError as error:
                    assert str(error).startswith(f"{fixture}: expected verdict "), error
                else:
                    raise AssertionError(f"{name}: mutant survived")
            assert_verdict(fixture_env, fixture)
            print(f"staging-schema-postgres: killed {name} (verdict assertion; source restored)")
    finally:
        exec_sql(env, "DROP DATABASE nntunev2_staging;")


if __name__ == "__main__":
    run_off_runner_refusals()
    main()
