#!/usr/bin/env python3
"""Sweep NNTune test sites, including their owned PlanetScale databases."""

import argparse
import datetime as dt
import json
import os
import re
import sys
from pathlib import Path

from apply_migration import ApplyError, connection_env, psql

sys.path.insert(0, str(Path(__file__).with_name("vendor") / "test_site_sweep"))
import test_site_sweep as sweep


PROJECT = "nntunev2"
DATABASE = re.compile(r"ts-nntunev2-[a-z0-9]{1,32}-db", re.ASCII)
MARKER = "nntune-test-site:"
FIXTURE_NAMES = ("tone-a.flac", "tone-b.flac")


class NNTuneCloudflare(sweep.Cloudflare):
    def get_all(self, path, key=None):
        # NNTune has no D1 sites and its deployment token has no D1 permission.
        return [] if path == "d1/database" else super().get_all(path, key)

    def delete(self, path):
        if re.fullmatch(r"r2/buckets/ts-nntunev2-[a-z0-9]{1,32}-audio", path):
            for name in FIXTURE_NAMES:
                result = super().delete(f"{path}/objects/{name}")
                if not result[0]:
                    return result
        return super().delete(path)


class Databases:
    def __init__(self, query):
        self.query = query

    def inventory(self, now):
        for line in self.query("""
            SELECT json_build_array(oid::bigint, datname, shobj_description(oid, 'pg_database'))
            FROM pg_database
            WHERE pg_get_userbyid(datdba) = current_user AND datname LIKE 'ts-nntunev2-%-db'
            UNION ALL
            SELECT json_build_array(NULL, replace(rolname, '-runtime', '-db'), shobj_description(oid, 'pg_authid'))
            FROM pg_roles WHERE rolname LIKE 'ts-nntunev2-%-runtime'
            AND shobj_description(oid, 'pg_authid') LIKE 'nntune-test-site:%'
            AND NOT EXISTS (SELECT FROM pg_database WHERE datname = replace(rolname, '-runtime', '-db'));
        """).splitlines():
            oid, name, comment = json.loads(line)
            if not DATABASE.fullmatch(name) or (oid is not None and (type(oid) is not int or oid <= 0)):
                continue
            if comment is None:
                # Recover databases created just before a deployment stopped.
                comment = MARKER + now.isoformat()
                self.guarded(oid, name, f"""COMMENT ON DATABASE "{name}" IS '{comment}'""",
                             "AND shobj_description(oid, 'pg_database') IS NULL")
            if not comment.startswith(MARKER):
                continue
            try:
                created = sweep.ts(comment[len(MARKER):])
            except ValueError:
                continue
            if created is not None:
                yield {"kind": "postgres", "name": name, "id": oid,
                       "created": created, "modified": None}

    def guarded(self, oid, name, ddl, condition=""):
        # \gexec executes each selected statement outside a transaction. The
        # same psql session holds the site lock through the catalog change.
        if not DATABASE.fullmatch(name) or type(oid) is not int or oid <= 0:
            raise ValueError("unsafe test-site database identity")
        self.query(f"""
            SELECT pg_advisory_lock(hashtextextended('{name}', 0));
            SELECT $test_site${ddl}$test_site$ FROM pg_database
            WHERE oid = {oid} AND datname = '{name}' AND pg_get_userbyid(datdba) = current_user {condition}
            \\gexec
        """)

    def remove(self, item):
        oid, name = item["id"], item["name"]
        if not DATABASE.fullmatch(name):
            raise ValueError("unsafe test-site database identity")
        runtime = name.removesuffix('-db') + '-runtime'
        try:
            # Keep the absence check and role drop under the site's provisioning lock.
            if oid is not None:
                self.guarded(oid, name, f'DROP DATABASE "{name}" WITH (FORCE)')
            absent = self.query(f"""
                SELECT pg_advisory_lock(hashtextextended('{name}', 0));
                SELECT 'DROP ROLE "{runtime}"' FROM pg_roles
                WHERE rolname = '{runtime}' AND shobj_description(oid, 'pg_authid') LIKE '{MARKER}%'
                AND NOT EXISTS (SELECT FROM pg_database WHERE datname = '{name}')
                \\gexec
                SELECT NOT EXISTS (SELECT FROM pg_database WHERE datname = '{name}')
                   AND NOT EXISTS (SELECT FROM pg_roles WHERE rolname = '{runtime}');
            """)
            if absent.strip() == "t":
                return True, "absent", {}
        except ApplyError:
            pass
        return False, "database or runtime role retained", {}


def connect():
    env = connection_env(os.environ["TEST_SITE_DATABASE_ADMIN_URL"])
    if env["PGDATABASE"] != "postgres" or env["PGHOST"] != os.environ["TEST_SITE_DATABASE_HOST"]:
        raise ValueError("test-site maintenance connection does not match the pinned cluster")

    def query(statement):
        return psql(env, "SET search_path TO pg_catalog;\n" + statement)

    if query("SELECT current_user = 'ts_nntunev2_admin' "
             "AND NOT rolsuper FROM pg_roles WHERE rolname = current_user;").strip() != "t":
        raise ValueError("test-site maintenance role is not the scoped owner")
    return Databases(query)


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--apply", action="store_true")
    parser.add_argument("--only", help="site name, without a role suffix")
    parser.add_argument("--expire-now", action="store_true", help="clean the selected site immediately")
    args = parser.parse_args(argv)
    if args.only and not DATABASE.fullmatch(f"{args.only}-db"):
        parser.error("--only must be a complete NNTune site name")
    if args.expire_now and not args.only:
        parser.error("--expire-now requires --only")
    sweep_args = ["--project", PROJECT]
    if args.apply:
        sweep_args.append("--apply")
    if args.only:
        sweep_args.extend(("--only", args.only))
    if args.expire_now:
        sweep_args.extend(("--max-hours", "-1"))
    databases = connect()
    cloud = NNTuneCloudflare(os.environ["CLOUDFLARE_API_TOKEN"], os.environ["CLOUDFLARE_ACCOUNT_ID"])
    return sweep.main(sweep_args, cf=cloud,
                      extra_inventory=databases.inventory, remove_extra=databases.remove)


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except (ApplyError, KeyError, ValueError, RuntimeError):
        sys.exit("NNTune test-site sweep failed; provider details redacted")
