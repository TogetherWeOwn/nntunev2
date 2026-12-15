#!/usr/bin/env python3
"""Sweep NNTune test sites, including their owned PlanetScale databases."""

import argparse
import datetime as dt
import hashlib
import hmac
import json
import os
import re
import sys
import time
import urllib.parse
import urllib.request
import xml.etree.ElementTree as ET
from pathlib import Path

from apply_migration import ApplyError, connection_env
from apply_migration import psql as apply_psql

sys.path.insert(0, str(Path(__file__).with_name("vendor") / "test_site_sweep"))
import test_site_sweep as sweep


PROJECT = "nntunev2"
DATABASE = re.compile(r"ts-nntunev2-[a-z0-9]{1,32}-db", re.ASCII)
MARKER = "nntune-test-site:"
FIXTURE_NAMES = ("tone-a.flac", "tone-b.flac")


# A refusal window on the shared cluster is usually short, so wait it out for under a minute.
RETRY_DELAYS = (2, 4, 8, 16)
RETRYABLE = {"connect-too-many-connections", "connect-refused", "connect-timeout", "connect-unavailable", "connect-other"}


def psql(child, sql, single_transaction=False, *, sleep=time.sleep):
    """apply_migration.psql, retrying a failed first connection. That ran no statement, so a retry is safe."""
    for delay in (*RETRY_DELAYS, None):
        try:
            return apply_psql(child, sql, single_transaction)
        except ApplyError as exc:
            if delay is None or exc.reason not in RETRYABLE:
                raise
            sleep(delay)


class MissingCredential(Exception):
    """A required secret reached the job blank; carries only its name."""


def credential(name):
    value = os.environ.get(name, "")
    if not value.strip():
        raise MissingCredential(name)
    return value


def missing_credential_exit(exc):
    return (f"{exc} is empty; set it as a staging environment secret. "
            "No test-site resources were touched.")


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


PREVIEW_BUCKET = "nntunev2-preview-private"
PREVIEW_SITE = re.compile(r"ts-nntunev2-pr([1-9][0-9]{0,8})-db", re.ASCII)
S3_NS = "{http://s3.amazonaws.com/doc/2006-03-01/}"


class PreviewStorage:
    """A preview's objects in the shared preview bucket, reached only under its own pr<N>/ prefix."""

    def __init__(self, endpoint, access_key, secret_key, send=None):
        self.host = urllib.parse.urlsplit(endpoint).netloc
        self.access_key, self.secret_key = access_key, secret_key
        self.send = send or self._send

    @classmethod
    def from_env(cls):
        keys = [os.environ.get(name, "") for name in ("PREVIEW_STORAGE_ACCESS_KEY_ID", "PREVIEW_STORAGE_SECRET_ACCESS_KEY")]
        account = os.environ.get("CLOUDFLARE_ACCOUNT_ID", "")
        if not all(keys) or not re.fullmatch(r"[a-f0-9]{32}", account):
            return None
        return cls(f"https://{account}.r2.cloudflarestorage.com", *keys)

    def _send(self, method, path, query):
        now = dt.datetime.now(dt.timezone.utc)
        stamp, day = now.strftime("%Y%m%dT%H%M%SZ"), now.strftime("%Y%m%d")
        canonical_query = "&".join(f"{urllib.parse.quote(k, safe='-_.~')}={urllib.parse.quote(v, safe='-_.~')}"
                                   for k, v in sorted(query.items()))
        empty = hashlib.sha256(b"").hexdigest()
        headers = {"host": self.host, "x-amz-content-sha256": empty, "x-amz-date": stamp}
        names = ";".join(sorted(headers))
        canonical = "\n".join([method, urllib.parse.quote(path, safe="/-_.~"), canonical_query,
                               *(f"{k}:{headers[k]}" for k in sorted(headers)), "", names, empty])
        scope = f"{day}/auto/s3/aws4_request"
        to_sign = "\n".join(["AWS4-HMAC-SHA256", stamp, scope, hashlib.sha256(canonical.encode()).hexdigest()])
        key = ("AWS4" + self.secret_key).encode()
        for part in (day, "auto", "s3", "aws4_request"):
            key = hmac.new(key, part.encode(), hashlib.sha256).digest()
        signature = hmac.new(key, to_sign.encode(), hashlib.sha256).hexdigest()
        headers["authorization"] = (f"AWS4-HMAC-SHA256 Credential={self.access_key}/{scope}, "
                                    f"SignedHeaders={names}, Signature={signature}")
        url = f"https://{self.host}{urllib.parse.quote(path, safe='/-_.~')}" + (f"?{canonical_query}" if query else "")
        request = urllib.request.Request(url, method=method, headers={k: v for k, v in headers.items() if k != "host"})
        with urllib.request.urlopen(request, timeout=30) as response:
            return response.status, response.read()

    def _list(self, prefix):
        keys, token = [], None
        while True:
            query = {"list-type": "2", "prefix": prefix, **({"continuation-token": token} if token else {})}
            status, body = self.send("GET", f"/{PREVIEW_BUCKET}", query)
            if status != 200:
                raise RuntimeError("preview storage listing failed")
            root = ET.fromstring(body)
            for entry in root.iter(f"{S3_NS}Contents"):
                name = entry.findtext(f"{S3_NS}Key") or ""
                if not name.startswith(prefix) or "/../" in name:
                    raise RuntimeError("preview storage listed a key outside the preview's prefix")
                keys.append(name)
            if root.findtext(f"{S3_NS}IsTruncated") != "true":
                return keys
            token = root.findtext(f"{S3_NS}NextContinuationToken")

    def count(self, number):
        """How many objects this preview holds, from a listing that refuses any key outside its pr<N>/."""
        return len(self._list(f"pr{number}/"))

    def delete_prefix(self, database):
        """Delete every object under this preview's pr<N>/, then prove none is left."""
        site = PREVIEW_SITE.fullmatch(database)
        if not site:
            return True
        prefix = f"pr{site.group(1)}/"
        for name in self._list(prefix):
            status, _ = self.send("DELETE", f"/{PREVIEW_BUCKET}/{name}", {})
            if status not in (200, 204):
                return False
        return not self._list(prefix)


class Databases:
    def __init__(self, query, storage=None):
        self.query = query
        self.storage = storage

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
                comment = MARKER + now.isoformat()
                ddl = self.database_ddl(oid, name, f"""COMMENT ON DATABASE "{name}" IS '{comment}'""",
                                        "AND shobj_description(oid, 'pg_database') IS NULL")
                self.locked(name, ddl)
            if not comment.startswith(MARKER):
                continue
            try:
                created = sweep.ts(comment[len(MARKER):])
            except ValueError:
                continue
            if created is not None:
                yield {"kind": "postgres", "name": name, "id": oid,
                       "created": created, "modified": None}

    @staticmethod
    def database_ddl(oid, name, ddl, condition=""):
        # \gexec lets DROP DATABASE run outside a transaction after the identity check.
        if not DATABASE.fullmatch(name) or type(oid) is not int or oid <= 0:
            raise ValueError("unsafe test-site database identity")
        return f"""
            SELECT $test_site${ddl}$test_site$ FROM pg_database
            WHERE oid = {oid} AND datname = '{name}' AND pg_get_userbyid(datdba) = current_user {condition}
            \\gexec
        """

    def locked(self, name, sql):
        if not DATABASE.fullmatch(name):
            raise ValueError("unsafe test-site database identity")
        return self.query(f"SELECT pg_advisory_lock(hashtextextended('{name}', 0));\n{sql}")

    def remove(self, item):
        oid, name = item["id"], item["name"]
        runtime = name.removesuffix('-db') + '-runtime'
        # The database holds the only record of what the preview stored, so it outlives its objects.
        if self.storage and not self.storage.delete_prefix(name):
            return False, "preview storage prefix retained", {}
        try:
            database_drop = ""
            if oid is not None:
                database_drop = self.database_ddl(oid, name, f'DROP DATABASE "{name}" WITH (FORCE)')
            absent = self.locked(name, f"""{database_drop}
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
    return Databases(query, PreviewStorage.from_env())


def assert_absent(site, cloud, databases):
    if not DATABASE.fullmatch(f"{site}-db"):
        raise ValueError("Invalid site name")
    identities = (("workers/scripts", "id"), ("r2/buckets", "name"), ("queues", "queue_name"),
                  ("storage/kv/namespaces", "title"), ("hyperdrive/configs", "name"))
    if any(row[field].startswith(site + "-") for path, field in identities for row in cloud.get_all(path)):
        raise RuntimeError("Selected disposable Cloudflare site is still present")
    absent = databases.query(f"""SELECT NOT EXISTS (SELECT FROM pg_database WHERE datname = '{site}-db')
        AND NOT EXISTS (SELECT FROM pg_roles WHERE rolname = '{site}-runtime');""").strip()
    if absent != "t":
        raise RuntimeError("Selected disposable site is still present")


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--apply", action="store_true")
    parser.add_argument("--only", help="site name, without a role suffix")
    parser.add_argument("--expire-now", action="store_true", help="clean the selected site immediately")
    parser.add_argument("--verify-absent", action="store_true", help="verify the selected site has been removed")
    args = parser.parse_args(argv)
    if args.only and not DATABASE.fullmatch(f"{args.only}-db"):
        parser.error("--only must be a complete NNTune site name")
    if args.expire_now and not args.only:
        parser.error("--expire-now requires --only")
    if args.verify_absent and (not args.only or args.apply or args.expire_now):
        parser.error("--verify-absent requires --only without a deletion request")
    sweep_args = ["--project", PROJECT]
    if args.apply:
        sweep_args.append("--apply")
    if args.only:
        sweep_args.extend(("--only", args.only))
    if args.expire_now:
        sweep_args.extend(("--max-hours", "-1"))
    cloud = NNTuneCloudflare(credential("CLOUDFLARE_API_TOKEN"), credential("CLOUDFLARE_ACCOUNT_ID"))
    databases = connect()
    if args.verify_absent:
        assert_absent(args.only, cloud, databases)
        print(json.dumps({"cleanup": "absent", "site": args.only}))
        return 0
    return sweep.main(sweep_args, cf=cloud,
                      extra_inventory=databases.inventory, remove_extra=databases.remove)


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except MissingCredential as exc:
        sys.exit(missing_credential_exit(exc))
    except ApplyError as exc:
        sys.exit(f"NNTune test-site sweep failed ({exc.reason or 'ApplyError'}); provider details redacted")
    except (KeyError, ValueError, RuntimeError):
        sys.exit("NNTune test-site sweep failed; provider details redacted")
