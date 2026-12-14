#!/usr/bin/env python3
"""Run the preview session release as a non-superuser admin against a real server."""

import os
import subprocess
import time
from unittest.mock import patch

import apply_migration
from database_sessions import census
import preview_sessions
from nntune_test_site_sweep import Databases

PASSWORD = "ci-throwaway"
ADMIN = "ts_nntunev2_admin"
OWNED = ("ts-nntunev2-pr1-runtime", "ts-nntunev2-pr2-runtime")
STRANGERS = ("ts-nntunev2-pr3-runtime", "preview_sessions_app")


def main():
    url = os.environ.get("APPLY_MIGRATION_TEST_DATABASE_URL")
    if not url:
        raise SystemExit("APPLY_MIGRATION_TEST_DATABASE_URL is required")
    superuser = apply_migration.connection_env(url)
    child = lambda user: {**superuser, "PGUSER": user, "PGPASSWORD": PASSWORD}
    run = lambda env, sql: apply_migration.psql(env, sql)
    roles = (*OWNED, *STRANGERS, ADMIN)
    drop = "".join(f'DROP ROLE IF EXISTS "{role}";' for role in roles)
    run(superuser, drop + f"CREATE ROLE {ADMIN} LOGIN CREATEROLE PASSWORD '{PASSWORD}';")
    sessions = {}
    try:
        # The deploy creates each site's login this way; the admin has no membership in the strangers.
        for role in OWNED:
            run(child(ADMIN), f"""CREATE ROLE "{role}" LOGIN PASSWORD '{PASSWORD}' NOINHERIT;
                GRANT "{role}" TO CURRENT_USER WITH INHERIT TRUE, SET FALSE;""")
        for role in STRANGERS:
            run(superuser, f"""CREATE ROLE "{role}" LOGIN PASSWORD '{PASSWORD}';""")
        for role in (*OWNED, *STRANGERS):
            sessions[role] = subprocess.Popen(
                ["psql", "--no-psqlrc", "--no-password", "--quiet", "--tuples-only", "--no-align"],
                env=child(role), stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
            sessions[role].stdin.write("SELECT 1;\n")
            sessions[role].stdin.flush()
            assert sessions[role].stdout.readline().strip() == "1"

        databases = Databases(lambda sql: run(child(ADMIN), "SET search_path TO pg_catalog;\n" + sql))
        alive = lambda: set(run(superuser, "SELECT usename FROM pg_stat_activity "
                                f"WHERE usename IN ({', '.join(repr(r) for r in sessions)});").split())
        time.sleep(0.5)
        line = census(databases.query)
        assert "previews [ts-nntunev2-pr1=1 ts-nntunev2-pr2=1 ts-nntunev2-pr3=1]" in line, line
        assert "preview_sessions_app" not in line, line
        # The production deploy reads the same counts as a login with no privileges over anyone.
        plain = census(lambda sql: run(child("preview_sessions_app"), sql))
        assert "previews [ts-nntunev2-pr1=1 ts-nntunev2-pr2=1 ts-nntunev2-pr3=1]" in plain, plain

        assert preview_sessions.release(databases) == 0, "a session idle for under a minute was closed"
        assert preview_sessions.release(databases, "ts-nntunev2-pr1") == 1
        assert alive() == set(sessions) - {OWNED[0]}, alive()
        with patch.object(preview_sessions, "OTHERS_IDLE_SECONDS", 0):
            assert preview_sessions.release(databases) == 1
        assert alive() == set(STRANGERS), alive()
    finally:
        for process in sessions.values():
            process.kill()
            process.wait()
        for _ in range(50):
            if not run(superuser, "SELECT 1 FROM pg_stat_activity "
                       f"WHERE usename IN ({', '.join(repr(r) for r in roles)});").strip():
                break
            time.sleep(0.1)
        run(superuser, drop)
    print("preview session release PostgreSQL rehearsal passed")


if __name__ == "__main__":
    main()
