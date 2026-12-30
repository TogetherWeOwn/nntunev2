"""Qualify the Stage A stock PostgreSQL target on disposable Docker projects."""

import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import select
import shutil
import subprocess
import sys
import tempfile
from typing import TypedDict
import unittest
import unittest.mock
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[4]
OPS = ROOT / "ops/staging-trial-pg"
sys.path[:0] = [str(ROOT / ".github/scripts"), str(OPS)]
from create_tls import create_tls
from private_trial_catalog import apply_catalog, create_catalog
from staging_api_identity import Unavailable
from staging_api_schema_gate import load_expected
from staging_apply import StagingApplyError
from staging_trial_ambient_acl import SELFHOST_CATALOG, compose_selfhost
from staging_trial_identity import verify
from staging_trial_isolated import APP_ROLE, CLEANUP_ROLE, FIXTURE_HOSTS, HOSTS, KIND, NAMES, ROLES, SERVING, selfhost_target_config, target_config
from staging_stream_config import api_vars, trial_db_bindings
from staging_trial_role_preflight import BASELINE, BINDINGS, DATABASE
from staging_trial_selfhost_grants import install_sql
from staging_trial_selfhost_app_acl import app_acl_sql
from staging_trial_selfhost_cleanup_acl import SOURCE_GUARD, cleanup_acl_sql
from staging_trial_selfhost_withdrawal import withdrawal_sql
from staging_trial_selfhost import (
    CONTROL, LOGIN_ROLES, check_catalog, check_session, fingerprint, tls_connection,
)

BOOTSTRAP = "nntune_trial_bootstrap"
SERVICE = "nntune-trial-pg"
PASSWORD = "ci-throwaway"
PSQL = ["psql", "-XqAtw", "-v", "ON_ERROR_STOP=1"]
HBA = "pg_hba.conf"
EXTRA_DB = "trial_fixture_other"
PROBE_ATTEMPTS = 3
ECR_PUBLIC = "public.ecr.aws/docker/library/"


class TrialPins(TypedDict):
    role_oids: dict[str, int | None]


class Disposable:
    def __init__(self, path, certs, wrong_ca, pull, loopback, ecr_public=False):
        self.path = path
        self.loopback = loopback
        self.pull = pull
        self.env = {"PATH": os.environ["PATH"], "HOME": os.environ["HOME"],
                    "DOCKER_HOST": "unix:///var/run/docker.sock", "TRIAL_PG_DIR": str(path),
                    "TRIAL_PG_UID": str(os.getuid()), "TRIAL_PG_GID": str(os.getgid())}
        project = f"nntune-stage-a-{secrets.token_hex(8)}"
        self.command = ["docker", "compose", "--env-file", "/dev/null", "-f", str(OPS / "compose.yml"), "-p", project]
        for name in ("config", "data", "tls"):
            (path / name).mkdir(mode=0o700, parents=True)
        for name in (HBA, "postgresql.conf"):
            shutil.copyfile(OPS / name, path / "config" / name)
        for name in ("server.crt", "server.key"):
            shutil.copy(certs / "server" / name, path / "tls" / name)
        self.ca = path / "tls" / "ca.crt"
        self.wrong_ca = path / "tls" / "wrong-ca.crt"
        shutil.copyfile(certs / "ca/ca.crt", self.ca)
        shutil.copyfile(wrong_ca, self.wrong_ca)
        (path / "init-password").write_text(secrets.token_hex(16), encoding="ascii")
        (path / "init-password").chmod(0o600)
        (path / "passwd").write_text(f"{BOOTSTRAP}:x:{os.getuid()}:{os.getgid()}::/tmp:/bin/false\n", encoding="ascii")
        if ecr_public:
            self.use_ecr_public()

    def config(self):
        return json.loads(subprocess.check_output(self.command + ["config", "--format", "json"],
                                                  env=self.env, timeout=10))

    def use_ecr_public(self):
        # The shared compose file also runs the staging trial, so only this
        # disposable project gets the other registry name for the same digest.
        expected = self.config()
        service = expected["services"][SERVICE]
        if not re.fullmatch(r"postgres@sha256:[0-9a-f]{64}", service["image"]):
            raise AssertionError("shared PostgreSQL image is not a digest-pinned official image")
        service["image"] = ECR_PUBLIC + service["image"]
        if self.pull != "never":
            service["image"] = subprocess.check_output(
                ["bash", str(ROOT / ".github/scripts/ci_image.sh"), "pull", service["image"]],
                text=True, timeout=600).strip()
        override = self.path / "image.json"
        override.write_text(json.dumps({"services": {SERVICE: {"image": service["image"]}}}), encoding="ascii")
        self.command += ["-f", str(override)]
        if self.config() != expected:
            raise AssertionError("image override changed more than the registry")

    @contextmanager
    def running(self):
        config = self.config()
        service, = config["services"].values()
        network, = config["networks"].values()
        if not (network["internal"] and not service.get("ports") and len(service["networks"]) == 1
                and service["cap_drop"] == ["ALL"] and service["read_only"] and service["cpus"] == 2
                and int(service["mem_limit"]) == 2 * 1024**3 and service["user"] == f"{os.getuid()}:{os.getgid()}"):
            raise AssertionError("unsafe disposable PostgreSQL configuration")
        try:
            self.up()
            yield self
        finally:
            subprocess.run(self.command + ["down", "--volumes", "--timeout", "5"],
                           check=True, timeout=30, env=self.env)
            result = subprocess.check_output(self.command + ["ps", "--all", "-q"], env=self.env, timeout=10)
            if result.strip():
                raise RuntimeError("disposable PostgreSQL containers remain")

    def up(self, *options):
        subprocess.run(self.command + ["up", "--wait", "--wait-timeout", "40", "--pull", self.pull, *options],
                       check=True, timeout=150, env=self.env)

    def client_invocation(self, argv, env):
        child = {key: value for key, value in env.items() if key.startswith("PG")}
        args = [item.replace(str(self.path / "tls"), "/trial/tls") for item in argv]
        if "PGSSLROOTCERT" in child:
            child["PGSSLROOTCERT"] = child["PGSSLROOTCERT"].replace(str(self.path / "tls"), "/trial/tls")
        if self.loopback and child.get("PGHOST") in FIXTURE_HOSTS.values():
            child["PGHOSTADDR"] = "127.0.0.1"
        if self.loopback and args[0] == "openssl":
            destination = args.index("-connect") + 1
            args[destination] = "127.0.0.1:5432"
        options = [item for key in child for item in ("-e", key)]
        return self.command + ["exec", "-T", *options, SERVICE, *args], self.env | child

    def run(self, argv, *, env, **kwargs):
        command, child = self.client_invocation(argv, env)
        if argv[0] != "openssl":
            return subprocess.run(command, env=child, **kwargs)
        # The certificate-identity probe is a read-only handshake that the
        # caller re-checks against the pins, so a hung exec session is safe to
        # repeat. A bounded retry absorbs it; persistent hangs fail loudly.
        for attempt in range(1, PROBE_ATTEMPTS + 1):
            try:
                return subprocess.run(command, env=child, **kwargs)
            except subprocess.TimeoutExpired as hung:
                print(f"TLS identity probe attempt {attempt}/{PROBE_ATTEMPTS} timed out after {hung.timeout}s",
                      file=sys.stderr)
        raise AssertionError(f"TLS identity probe timed out on all {PROBE_ATTEMPTS} attempts "
                             f"({kwargs.get('timeout')}s each) against {argv[argv.index('-connect') + 1]}")

    def psql(self, env, sql):
        return self.run(PSQL, env=env, input=sql, capture_output=True, text=True, timeout=30)

    @contextmanager
    def held_session(self, env):
        command, child = self.client_invocation(PSQL, env)
        with subprocess.Popen(command, env=child, text=True, stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE) as client:
            try:
                client.stdin.write("SELECT pg_backend_pid();\n")
                client.stdin.flush()
                if not select.select([client.stdout], [], [], 10)[0]:
                    raise AssertionError("held app session did not open")
                yield client, int(client.stdout.readline())
            finally:
                if client.poll() is None:
                    client.stdin.close()
                    try:
                        client.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        client.kill()
                        client.wait(timeout=5)

    def query(self, env: dict[str, str], sql: str, stage: str) -> str:
        result = self.psql(env, sql)
        if result.returncode:
            raise StagingApplyError(f"{stage}: {result.stderr.strip()}")
        return result.stdout

    def admin(self, sql, *, database=DATABASE):
        result = self.psql({"PGUSER": BOOTSTRAP, "PGDATABASE": database, "PGHOST": "/var/run/postgresql"}, sql)
        if result.returncode:
            raise AssertionError(result.stderr)
        return result.stdout.strip()

    def setup(self):
        version = self.admin("SHOW server_version_num;", database="postgres")
        if version != "180006":
            raise AssertionError("expected PostgreSQL 18.6")
        owner, executor = ROLES["owner"], ROLES["executor"]
        create_catalog(self.admin, "postgres", owner, executor, PASSWORD)
        self.admin(f"""
            CREATE DATABASE {EXTRA_DB} OWNER {owner} TEMPLATE template0;
            ALTER DATABASE postgres OWNER TO {owner};
            ALTER DATABASE template1 OWNER TO {owner};
            ALTER DATABASE template0 OWNER TO {owner};
        """, database="postgres")
        entries = apply_catalog(self.admin, ROOT, executor)
        self.admin(f"GRANT SELECT (file, sha256) ON public.schema_migrations TO {owner};"
                   "REVOKE EXECUTE ON FUNCTION pg_catalog.pg_control_system() FROM PUBLIC;"
                   f"GRANT EXECUTE ON FUNCTION pg_catalog.pg_control_system() TO {owner};")
        if self.admin("SELECT file || ':' || sha256 FROM public.schema_migrations ORDER BY file;").splitlines() != [
                f"{entry['file']}:{entry['sha256']}" for entry in entries]:
            raise AssertionError("unexpected catalog ledger")
        return next(entry["sha256"] for entry in entries if entry["file"] == BASELINE)

    def pins(self):
        control = subprocess.check_output(self.command + ["exec", "-T", SERVICE, "pg_controldata"],
                                          env=self.env, text=True, timeout=10)
        instance = int(re.search(r"^Database system identifier:\s+([0-9]+)$", control, re.MULTILINE)[1])
        db_oid = int(self.admin("SELECT oid FROM pg_database WHERE datname = current_database();"))
        owners = {key: self.role_oid(ROLES[key]) for key in ("owner", "executor")}
        return {"kind": KIND, "system_identifier": instance, "database_oid": db_oid,
                "ca_sha256": fingerprint(self.ca.read_text(encoding="ascii")),
                "server_sha256": fingerprint((self.path / "tls/server.crt").read_text(encoding="ascii")),
                "routes": {key: [host, 5432] for key, host in FIXTURE_HOSTS.items()},
                "role_oids": owners | dict.fromkeys(SERVING)}

    def role_oid(self, login):
        return int(self.admin(f"SELECT oid FROM pg_roles WHERE rolname = '{login}';"))

    def connect(self, pins, route, role, *, mode="verify-full", ca=None) -> dict[str, str]:
        host, port = pins["routes"][route]
        login = LOGIN_ROLES[role]
        url = f"postgresql://{login}:{PASSWORD}@{host}:{port}/{DATABASE}?sslmode={mode}"
        return tls_connection(url, pins, route, role, ca or self.ca, run=self.run)


class Qualification(unittest.TestCase):
    pull = "never"
    loopback = False
    ecr_public = False

    def check_hba(self, cluster):
        self.assertEqual(cluster.admin("""
            SELECT type || ':' || array_to_string(database, ',') || ':' || array_to_string(user_name, ',')
                || ':' || coalesce(address, '') || ':' || auth_method
            FROM pg_hba_file_rules ORDER BY rule_number;
        """).splitlines(), [
            f"local:all:{BOOTSTRAP}::peer",
            f"hostssl:{DATABASE}:{','.join(LOGIN_ROLES.values())}:all:scram-sha-256",
            "host:all:all:all:reject",
        ])
        self.assertEqual(cluster.admin("SELECT count(*) FROM pg_hba_file_rules WHERE error IS NOT NULL OR options IS NOT NULL;"), "0")
        self.assertEqual(cluster.admin("SHOW max_connections;"), "40")

    def exercise_catalog(self, cluster, pins, baseline_digest):
        owner = cluster.connect(pins, "direct", "owner")
        executor = cluster.connect(pins, "direct", "executor")
        check_catalog(pins, owner, executor, query=cluster.query)
        for changed in ({"database_oid": pins["database_oid"] + 1},
                        {"role_oids": pins["role_oids"] | {"executor": pins["role_oids"]["executor"] + 100}}):
            with self.assertRaises(StagingApplyError):
                check_catalog(pins | changed, owner, executor, query=cluster.query)
        cluster.admin(f"UPDATE public.schema_migrations SET sha256 = repeat('0',64) WHERE file = '{BASELINE}';")
        with self.assertRaisesRegex(StagingApplyError, "migration baseline"):
            check_catalog(pins, owner, executor, query=cluster.query)
        cluster.admin(f"UPDATE public.schema_migrations SET sha256 = '{baseline_digest}' WHERE file = '{BASELINE}';")
        before = cluster.admin(SELFHOST_CATALOG)
        cluster.admin("CREATE SCHEMA pscale_extensions; CREATE EXTENSION btree_gin WITH SCHEMA pscale_extensions;")
        with self.assertRaisesRegex(StagingApplyError, "extensions differ"):
            check_catalog(pins, owner, executor, query=cluster.query)
        self.assertEqual(cluster.admin("SELECT extname FROM pg_extension ORDER BY extname;"), "btree_gin\nplpgsql")
        self.assertEqual(cluster.admin(SELFHOST_CATALOG), before)
        cluster.admin("DROP EXTENSION btree_gin; DROP SCHEMA pscale_extensions;")
        check_catalog(pins, owner, executor, query=cluster.query)
        return owner

    def exercise_tls(self, cluster, pins, owner):
        for mode in ("disable", "require", "verify-ca"):
            with self.subTest(mode=mode), self.assertRaises(ValueError):
                cluster.connect(pins, "direct", "owner", mode=mode)
        with self.assertRaisesRegex(StagingApplyError, "certificate identity"):
            wrong = pins | {"ca_sha256": fingerprint(cluster.wrong_ca.read_text(encoding="ascii"))}
            cluster.connect(wrong, "direct", "owner", ca=cluster.wrong_ca)
        with self.assertRaisesRegex(StagingApplyError, "certificate identity"):
            cluster.connect(pins | {"server_sha256": "0" * 64}, "direct", "owner")
        self.assertNotEqual(cluster.psql(owner | {"PGSSLROOTCERT": str(cluster.wrong_ca)}, "SELECT 1;").returncode, 0)
        for invalid in ({"PGSSLMODE": "disable", "PGCHANNELBINDING": "disable"},
                        {"PGHOST": "incorrect.trial.invalid", "PGHOSTADDR": "127.0.0.1"}):
            self.assertNotEqual(cluster.psql(owner | invalid, "SELECT 1;").returncode, 0)

    def exercise_acl(self, cluster, pins, owner):
        self.assertEqual(cluster.admin("SELECT datistemplate AND NOT datallowconn "
                                       "FROM pg_database WHERE datname = 'template0';"), "t")
        before = json.loads(cluster.admin(SELFHOST_CATALOG))
        postgres_id = next(entry[0] for entry in before["databases"] if entry[1] == "postgres")
        template_id = next(entry[0] for entry in before["databases"] if entry[1] == "template0")
        template_connect = [template_id, 0, pins["role_oids"]["owner"], "CONNECT", False]
        self.assertIn(template_connect, before["acl"])
        plan = {"kind": KIND, "system_identifier": pins["system_identifier"], "database_oid": pins["database_oid"],
                "baseline": before, "consumers": [[postgres_id, pins["role_oids"]["executor"], ROLES["executor"], "CONNECT"]]}
        raw = json.dumps(plan)
        digest = hashlib.sha256(raw.encode()).hexdigest()
        with self.assertRaises(ValueError):
            compose_selfhost("restrict-ambient", raw, digest, pins | {"system_identifier": 1})
        with self.assertRaises(ValueError):
            compose_selfhost("restrict-ambient", raw, "0" * 64, pins)
        statements = {action: compose_selfhost(action, raw, digest, pins) for action in
                      ("check-ambient", "restrict-ambient", "restore-ambient")}
        cluster.query(owner, statements["check-ambient"], "check ambient")
        cluster.admin(f"GRANT CREATE ON DATABASE {DATABASE} TO PUBLIC;")
        drifted = json.loads(cluster.admin(SELFHOST_CATALOG))
        with self.assertRaises(StagingApplyError):
            cluster.query(owner, statements["restrict-ambient"], "restrict ambient")
        self.assertEqual(json.loads(cluster.admin(SELFHOST_CATALOG)), drifted)
        cluster.admin(f"REVOKE CREATE ON DATABASE {DATABASE} FROM PUBLIC;")
        for _ in range(2):
            cluster.query(owner, statements["restrict-ambient"], "restrict ambient")
        self.assertNotIn(template_connect, json.loads(cluster.admin(SELFHOST_CATALOG))["acl"])
        self.assertEqual(cluster.admin(f"SELECT has_database_privilege('{ROLES['executor']}', 'postgres', 'CONNECT');"), "t")
        for key in SERVING:
            role = ROLES[key]
            cluster.admin(f"CREATE ROLE {role} LOGIN NOINHERIT PASSWORD '{PASSWORD}'; GRANT CONNECT ON DATABASE {DATABASE} TO {role};")
            pins["role_oids"][key] = cluster.role_oid(role)
            env = cluster.connect(pins, "routed", key)
            check_session(pins, key, cluster.connect(pins, "direct", key), query=cluster.query)
            check_session(pins, key, env, query=cluster.query)
            self.assertEqual(cluster.query(env, "SELECT has_function_privilege('pg_catalog.pg_control_system()', 'EXECUTE');",
                                           "runtime control file privilege"), "f\n")
            for database in ("postgres", "template0", "template1", EXTRA_DB):
                self.assertNotEqual(cluster.psql(env | {"PGDATABASE": database}, "SELECT 1;").returncode, 0)
                cluster.admin(f"GRANT CONNECT ON DATABASE {database} TO {role};")
                with self.assertRaises(StagingApplyError):
                    check_session(pins, key, env, query=cluster.query)
                cluster.admin(f"REVOKE CONNECT ON DATABASE {database} FROM {role};")
            check_session(pins, key, env, query=cluster.query)
        with self.assertRaises(StagingApplyError):
            cluster.query(owner, statements["restore-ambient"], "restore ambient with roles present")
        executor = cluster.connect(pins, "direct", "executor")
        recipe = install_sql(ROOT, pins)
        for _ in range(2):
            cluster.query(executor, recipe, "install stock caller ACLs")
        for key, statement in {
            "auth": "SELECT key_hmac FROM public.native_rest_credentials;",
            "enroll": "SELECT id FROM public.ingest_jobs WHERE false FOR SHARE; "
                      "SELECT public.reserve_storage_digest(NULL::uuid, 3600);",
            "publish": "PREPARE guarded AS " + (ROOT / "workers/api/src/handlers/private_trial/lock.sql").read_text()
                       + "; EXECUTE guarded(NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL);",
            "upload": "SELECT wrapped_record FROM public.storage_object_envelope_intents;",
        }.items():
            child = cluster.connect(pins, "routed", key)
            cluster.query(child, "BEGIN READ WRITE;\n" + statement + "\nROLLBACK;", f"{key} positive caller grants")
        query = (ROOT / "workers/api/src/handlers/private_trial/identity.sql").read_text()
        rows = [[binding, json.loads(cluster.query(cluster.connect(pins, "routed", key),
                                                  "BEGIN READ ONLY;\n" + query + "\nROLLBACK;", "identity query"))]
                for binding, key in zip(BINDINGS, SERVING, strict=True)]
        deploy = {"identity": "matched", "build_sha": "a" * 40, "version_id": "version", "deployment_id": "deployment"}
        self.assertEqual(verify("all", pins, deploy, {**deploy, "rows": rows})["bindings"],
                         dict.fromkeys(BINDINGS, "matched"))
        app_pins = self.exercise_app_acl(cluster, pins)

        environment = "a0000000-0000-4000-8000-000000000001"
        library = "b0000000-0000-4000-8000-000000000001"
        obj = "c0000000-0000-4000-8000-000000000001"
        root = "f0000000-0000-4000-8000-000000000001"
        cluster.admin(f"""
            INSERT INTO public.storage_environments VALUES ('{environment}');
            INSERT INTO public.storage_library_namespaces VALUES ('{library}', '{environment}', NULL);
        """)
        inserted = cluster.query(cluster.connect(pins, "routed", "enroll"), f"""
            BEGIN READ WRITE;
            INSERT INTO public.storage_object_intents VALUES
                ('{obj}', 'd0000000-0000-4000-8000-000000000001', '{environment}', '{library}',
                 'e0000000-0000-4000-8000-000000000001', 1, 65, decode(repeat('ab', 48), 'hex'));
            INSERT INTO public.storage_object_envelope_intents
            SELECT object_id, '{root}', decode('4e4e544d454430310002', 'hex') || uuid_send('{root}')
                 || uuid_send(environment_id) || uuid_send(library_id) || uuid_send(object_id) || uuid_send(generation_id)
                 || uuid_send(provider_configuration_version_id) || int8send(plaintext_bytes) || int8send(envelope_bytes)
                 || header_tag || decode(repeat('00', 60), 'hex')
              FROM public.storage_object_intents WHERE object_id = '{obj}' RETURNING 1;
            ROLLBACK;
        """, "enrollment executes the wrapped-envelope trigger")
        self.assertEqual(inserted.strip(), "1")
        for key, denied in {
            "auth": "INSERT INTO public.ingest_session_cleanup_intents (session_id, kind, due_at) SELECT NULL, NULL, NULL WHERE false",
            "enroll": "UPDATE public.ingest_jobs SET id = id WHERE false",
            "publish": "UPDATE public.ingest_jobs SET id = id WHERE false",
            "upload": "SELECT key_hmac FROM public.native_rest_credentials",
        }.items():
            child = cluster.connect(pins, "routed", key)
            result = cluster.psql(child, "BEGIN READ WRITE;\n" + denied + ";")
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("may only lock this relation" if key in ("enroll", "publish") else "permission denied",
                          result.stderr)
        cluster.admin(f"GRANT CONNECT ON DATABASE template0 TO {ROLES['auth']};")
        with self.assertRaises(StagingApplyError):
            cluster.query(executor, recipe, "reject closed-template CONNECT drift")
        cluster.admin(f"REVOKE CONNECT ON DATABASE template0 FROM {ROLES['auth']};")
        self.exercise_stock_withdrawal(cluster, app_pins)
        for _ in range(2):
            cluster.query(owner, statements["restore-ambient"], "restore ambient")
        self.assertEqual(json.loads(cluster.admin(SELFHOST_CATALOG)), before)

    def exercise_app_acl(self, cluster: Disposable, pins: TrialPins):
        cluster.admin(f"CREATE ROLE {APP_ROLE} LOGIN NOINHERIT PASSWORD '{PASSWORD}';")
        pins = pins | {"role_oids": pins["role_oids"] | {"app": cluster.role_oid(APP_ROLE)}}
        install = app_acl_sql(pins, install=True)
        readback = app_acl_sql(pins, install=False)
        with self.assertRaisesRegex(AssertionError, "contract refused"):
            cluster.admin(app_acl_sql(pins | {"system_identifier": 1}, install=True))
        with self.assertRaisesRegex(AssertionError, "contract refused"):
            cluster.admin(readback)
        cluster.admin("INSERT INTO users (id, email, created_at) VALUES ('outside', 'fixture@example.invalid', 1);")
        with self.assertRaisesRegex(AssertionError, "contract refused"):
            cluster.admin(install)
        cluster.admin("DELETE FROM users WHERE id = 'outside';")
        cluster.admin(install)
        cluster.admin(install)
        cluster.admin(readback)
        app = cluster.connect(pins, "routed", "app")
        check_session(pins, "app", app, query=cluster.query)
        # Operator evidence sessions use pg_catalog only and default to read-only.
        # Exercise the application's transaction and public-schema access here.
        app = app | {"PGOPTIONS": "-c search_path=pg_catalog,public -c statement_timeout=30000"}
        source = ROOT / "workers/api/src"
        link = cluster.query(app, f"""
            BEGIN READ WRITE;
            INSERT INTO users (id, email, created_at) VALUES ('trial-qa', 'trial-qa@example.test', 1);
            PREPARE issue(text, text, text, bigint, bigint, text) AS {(source / "insert_magic.sql").read_text()};
            EXECUTE issue('trial-hash', 'trial-qa', 'trial-qa@example.test', 1, 901, '/track/song?t=9');
            PREPARE lookup(text) AS {(source / "magic_by_hash.sql").read_text()};
            EXECUTE lookup('trial-hash');
            ROLLBACK;
        """, "stock app magic link round trip")
        self.assertEqual(link.strip(), "trial-hash|trial-qa|trial-qa@example.test|1|901|f|/track/song?t=9")
        projection = (source / "private_library_projection.sql").read_text()
        statements = (
            ("private_catalogue(text, text, text, bigint, text, text, text, text)",
             (source / "private_catalogue_read.sql").read_text(),
             "private_catalogue(NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL)"),
            ("legacy_library(text, bigint)", (source / "library_page.sql").read_text(), "legacy_library('trial-qa', 50)"),
            ("protect_read(text, text, bytea, bigint, text, text, text, text, timestamptz, text, timestamptz)",
             (source / "storage_digest_read_lookup.sql").read_text(),
             "protect_read(NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL)"),
            ("custody(text, text, text, text, text, text)", (source / "storage_digest_read/custody.sql").read_text(),
             "custody(NULL, NULL, NULL, NULL, NULL, NULL)"),
            ("observe_expiry(bigint)", (source / "observe_invite_expiry.sql").read_text(), "observe_expiry(NULL)"),
        )
        for signature, sql, invocation in statements:
            with self.subTest(statement=signature):
                cluster.query(app, f"PREPARE {signature} AS {sql.strip()};\nEXPLAIN EXECUTE {invocation};",
                              "stock app caller grants")
        access = (source / "private_listening_access.sql").read_text()
        page_end = (source / "private_library_page_end.sql").read_text()
        page = (source / "private_library_page.sql").read_text()
        denied = cluster.query(app, f"""
            PREPARE private_library(text, text, bigint[], text, text, bigint, text, bigint, int) AS
            WITH access(allowed) AS ({access}), page AS (
            {projection}, a.accepted_seq, a.track_id {page}{page_end};
            EXECUTE private_library('outside', 'owner', ARRAY[1::bigint], NULL, NULL, 9999999999, NULL, 1, 8192);
        """, "stock app private library caller grants")
        self.assertEqual(denied.strip().split("|"), [""] * 9 + ["f"])
        widths = cluster.query(app, f"""
            PREPARE title_width(int, int, int, int, int, int, int, int, int) AS
            SELECT json_agg(octet_length(p.title) ORDER BY p.track_no)
            FROM (
              {projection}
              FROM (VALUES (NULL, NULL, NULL, repeat('é', 4096), NULL, 1, 1),
                           (NULL, NULL, NULL, repeat('é', 4096) || 'x', NULL, 2, 1))
                   AS t(id, mbid, release_id, title, duration_ms, track_no, medium_no)
            ) p;
            EXECUTE title_width(NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, 8192);
            EXECUTE title_width(NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL);
        """, "private catalogue title widths before transfer")
        self.assertEqual([json.loads(line) for line in widths.splitlines()],
                         [[8192, None], [8192, 8193]])
        with self.subTest(statement="invoker winner lock"):
            cluster.query(app, "SELECT * FROM public.lock_storage_digest_winner(NULL, NULL, NULL, NULL, NULL, NULL, NULL);",
                          "stock app winner lock executes with caller grants")
        with self.subTest(statement="invite defaults"):
            cluster.query(app, "SELECT key, value FROM app_settings;", "stock app invite defaults")
        cluster.query(app, "BEGIN; INSERT INTO users (id, email, created_at) VALUES ('trial-qa', 'trial-qa@example.test', 1);"
                      "INSERT INTO sessions (id, user_id, created_at, expires_at, rotation_counter, revoked) "
                      "VALUES ('trial-session', 'trial-qa', 1, 2, 0, false);"
                      "INSERT INTO audit_log (user_id, action, ok, source_ip, at) VALUES ('trial-qa', 'test', true, '', 1);"
                      "INSERT INTO stream_play_ledger (idempotency_key, user_id, track_id, period_month, stream_seconds, "
                      "bytes_served, recorded_at) VALUES ('trial-play', 'trial-qa', 'trial-track', '2026-11', 1, 10, 1) "
                      "ON CONFLICT (idempotency_key) DO UPDATE SET bytes_served = EXCLUDED.bytes_served;"
                      "ROLLBACK;", "stock synthetic authentication and settlement")
        result = cluster.query(app, """
            BEGIN;
            INSERT INTO users (id, email, created_at) VALUES ('trial-qa', 'trial-qa@example.test', 1);
            INSERT INTO playback_leases (user_id, session_id, track_id, play_id, epoch, expires_at, updated_at)
            VALUES ('trial-qa', 'trial-session', 'trial-track', 'trial-play', 1, 2, 1);
            UPDATE public.playback_leases SET browser_receipt = '{"fixture": true}'::text::jsonb WHERE user_id = 'trial-qa';
            SELECT browser_receipt::text FROM public.playback_leases
            WHERE user_id = 'trial-qa' AND play_id = 'trial-play' AND epoch = 1;
            ROLLBACK;
        """, "stock app playback receipt")
        self.assertEqual(json.loads(result), {"fixture": True})
        probe = (source / "handlers/private_trial/app_identity_ledger.sql").read_text()
        self.assertTrue(json.loads(cluster.query(app, probe, "app ledger probe")))
        for denied in ("UPDATE schema_migrations SET sha256 = NULL WHERE false",
                       "UPDATE users SET role = 'admin' WHERE false", "SELECT key_hmac FROM native_rest_credentials",
                       "INSERT INTO private_library_admissions (invite_id) VALUES (1)",
                       "UPDATE storage_validated_digest_winners SET deleting_at = NULL WHERE false",
                       "UPDATE storage_validated_digest_references SET object_id = NULL WHERE false",
                       "SELECT public.attach_storage_digest_reference(NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL)"):
            refusal = cluster.psql(app, denied)
            self.assertNotEqual(refusal.returncode, 0)
            self.assertIn("permission denied", refusal.stderr)
        cluster.admin(f"GRANT UPDATE (sha256) ON schema_migrations TO {APP_ROLE};")
        with self.assertRaisesRegex(AssertionError, "contract refused"):
            cluster.admin(install)
        cluster.admin(f"REVOKE UPDATE (sha256) ON schema_migrations FROM {APP_ROLE};")
        return pins

    def exercise_stock_withdrawal(self, cluster, pins):
        cluster.admin(f"CREATE ROLE {CLEANUP_ROLE} LOGIN NOINHERIT PASSWORD '{PASSWORD}';")
        cleanup_oid = cluster.role_oid(CLEANUP_ROLE)
        self.exercise_cleanup_acl(cluster, pins, cleanup_oid)
        stages = {step: withdrawal_sql(pins, step, cleanup_oid) for step in ("fence", "drain", "withdraw", "verify")}
        for statement in (withdrawal_sql(pins, "fence"),
                          withdrawal_sql(pins | {"system_identifier": 1}, "fence", cleanup_oid),
                          stages["drain"], stages["withdraw"], stages["verify"]):
            with self.assertRaisesRegex(AssertionError, "contract refused"):
                cluster.admin(statement)
        login = cluster.connect(pins, "routed", "app")
        self.assertEqual(cluster.query(login, "SELECT 1;", "app is still live after rejected withdrawal"), "1\n")

        cluster.admin(f"CREATE TABLE withdrawal_control (id int); ALTER TABLE withdrawal_control OWNER TO {APP_ROLE};")
        # Simulate an unexpected route in the disposable cluster only. A
        # restart applies the HBA fixture before either held session opens.
        hba = cluster.path / "config" / HBA
        original = hba.read_text(encoding="ascii")
        extra_rule = f"hostssl {EXTRA_DB} {APP_ROLE} all scram-sha-256\n"
        hba.write_text(extra_rule + original, encoding="ascii")
        try:
            cluster.admin(f"GRANT CONNECT ON DATABASE {EXTRA_DB} TO {APP_ROLE};")
            cluster.up("--force-recreate")
            self.exercise_stock_drain(cluster, stages, login)
        finally:
            hba.write_text(original, encoding="ascii")
            cluster.admin(f"REVOKE CONNECT ON DATABASE {EXTRA_DB} FROM {APP_ROLE}; SELECT pg_reload_conf();")
        with self.assertRaisesRegex(AssertionError, "contract refused"):
            cluster.admin(stages["withdraw"])
        cluster.admin("DROP TABLE withdrawal_control;")
        self.exercise_admission_blocks_withdrawal(cluster, stages["withdraw"], login)
        for _ in range(2):
            for sql in stages.values():
                cluster.admin(sql)

    def exercise_cleanup_acl(self, cluster, pins, role_oid):
        install = cleanup_acl_sql(pins, role_oid, install=True)
        verify = cleanup_acl_sql(pins, role_oid, install=False)
        with self.assertRaisesRegex(AssertionError, "contract refused"):
            cluster.admin(verify)
        cluster.admin("INSERT INTO invite_codes (code_hash, used, created_at, expires_at, email) "
                      "VALUES ('outside-cleanup-fixture', false, 1, 20, 'invitee@example.invalid');")
        with self.assertRaisesRegex(AssertionError, "contract refused"):
            cluster.admin(install)
        cluster.admin("DELETE FROM invite_codes WHERE code_hash = 'outside-cleanup-fixture';")
        cluster.admin(install)
        cluster.admin(install)
        cluster.admin(verify)
        env = cluster.connect(pins, "routed", "cleanup")
        check_session(pins | {"role_oids": pins["role_oids"] | {"cleanup": role_oid}}, "cleanup", env, query=cluster.query)
        env = env | {"PGOPTIONS": "-c search_path=pg_catalog,public -c statement_timeout=30000"}
        source = ROOT / "workers/api/src/handlers/private_trial"
        cases = (
            ("cleanup_preflight", "cleanup_runner.sql", ["text"] * 13 + ["bigint", "text", "bytea"]),
            ("cleanup_lock", "cleanup.sql", ["text"] * 7 + ["bigint", "text", "bigint", "bytea"]),
        )
        for name, path, types in cases:
            sql = (source / path).read_text().strip()
            cluster.query(env, f"PREPARE {name}({', '.join(types)}) AS {sql}; "
                          f"EXPLAIN EXECUTE {name}({', '.join(['NULL'] * len(types))});",
                          "stock cleanup caller grants")
        cluster.query(env, "BEGIN; SELECT public.admit_storage_digest_delete(NULL, NULL, NULL, NULL, NULL, NULL, NULL);"
                      "DELETE FROM private_library_admissions WHERE invite_id = 0; "
                      "DELETE FROM storage_validated_digest_references WHERE reference_id IS NULL; "
                      "DELETE FROM catalogue_s3_sources WHERE source_job_id = ''; ROLLBACK;",
                      "stock cleanup retirement authority")
        track = self.seed_cleanup_publication(cluster, 156)
        source = f"WHERE track_id = '{track}'::uuid"
        locked = cluster.query(env, f"BEGIN; SELECT track_id FROM catalogue_s3_sources {source} FOR UPDATE; ROLLBACK;",
                               "stock cleanup source lock")
        self.assertEqual(locked.strip(), str(track))
        rewritten = cluster.psql(env, f"UPDATE catalogue_s3_sources SET accepted_seq = accepted_seq + 1 {source};")
        self.assertNotEqual(rewritten.returncode, 0)
        self.assertIn("private trial writer may only lock this relation", rewritten.stderr)
        cluster.admin("DELETE FROM private_library_admissions WHERE invite_id = 156;")
        cluster.admin(f"ALTER TABLE catalogue_s3_sources DISABLE TRIGGER {SOURCE_GUARD};")
        with self.assertRaisesRegex(AssertionError, "contract refused"):
            cluster.admin(verify)
        cluster.admin(f"ALTER TABLE catalogue_s3_sources ENABLE ALWAYS TRIGGER {SOURCE_GUARD};")
        cluster.admin(verify)
        for statement in ("SELECT id FROM users", "UPDATE storage_validated_digest_winners SET read_until = NULL WHERE false",
                          "INSERT INTO private_library_admissions (invite_id) VALUES (1)",
                          "SELECT public.attach_storage_digest_reference(NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL)"):
            refused = cluster.psql(env, statement)
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn("permission denied", refused.stderr)
        cluster.admin(f"GRANT SELECT (id) ON users TO {CLEANUP_ROLE};")
        with self.assertRaisesRegex(AssertionError, "contract refused"):
            cluster.admin(install)
        cluster.admin(f"REVOKE SELECT (id) ON users FROM {CLEANUP_ROLE};")

    def exercise_admission_blocks_withdrawal(self, cluster, withdraw, login):
        invite = 155
        self.seed_cleanup_publication(cluster, invite)
        self.assertEqual(cluster.admin(f"SELECT count(*) FROM private_library_admissions WHERE invite_id = {invite};"), "1")
        with self.assertRaisesRegex(AssertionError, "contract refused"):
            cluster.admin(withdraw)
        self.assertEqual(cluster.admin(f"SELECT rolcanlogin FROM pg_roles WHERE rolname = '{APP_ROLE}';"), "f")
        refused = cluster.psql(login, "SELECT 1;")
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn("not permitted to log in", refused.stderr)
        cluster.admin(f"DELETE FROM private_library_admissions WHERE invite_id = {invite};")

    def seed_cleanup_publication(self, cluster, invite):
        identifiers = {key: uuid4() for key in ("env", "lib", "object", "generation", "config", "map",
                                                 "root", "session", "track")}
        variables = identifiers | {
            "issuer": f"cleanup-owner-{invite}", "listener": f"cleanup-listener-{invite}", "invite": invite,
            "job": f"cleanup-job-{invite}", "bucket": "nntunev2-private-fixtures-staging",
            "media_key": f"media/{identifiers['object'].hex}/{identifiers['generation'].hex}",
            "media_version": "withdrawal-media-v1", "page_version": "withdrawal-page-v1",
        }
        fixture = Path(__file__).with_name("private_trial_cleanup_publication.sql").read_text(encoding="ascii")
        cluster.admin("\n".join(f"\\set {key} {value}" for key, value in variables.items()) + "\n" + fixture)
        return identifiers["track"]

    def exercise_stock_drain(self, cluster, stages, login):
        def sessions(*pids):
            values = ",".join(map(str, pids))
            return int(cluster.admin(f"SELECT count(*) FROM pg_stat_activity WHERE pid IN ({values});"))

        with cluster.held_session(login) as (client, pid):
            with cluster.held_session(login | {"PGDATABASE": EXTRA_DB}) as (_, other_pid):
                cluster.admin(stages["fence"])
                refused = cluster.psql(login, "SELECT 1;")
                self.assertNotEqual(refused.returncode, 0)
                self.assertIn("not permitted to log in", refused.stderr)
                for stage in ("withdraw", "drain"):
                    with self.assertRaisesRegex(AssertionError, "contract refused"):
                        cluster.admin(stages[stage])
                self.assertEqual(sessions(pid, other_pid), 2)
            cluster.admin(stages["drain"])
            self.assertEqual(sessions(pid), 0)
            client.communicate("SELECT 1;\n", timeout=10)
            self.assertNotEqual(client.returncode, 0)

    def exercise_restart_and_channel_binding(self, cluster, pins, owner):
        # An empty mounted file is sufficient after initialization. Give this
        # disposable alternate TLS server password auth to isolate channel binding.
        (cluster.path / "init-password").write_bytes(b"")
        hba = cluster.path / "config" / HBA
        hba.write_text(hba.read_text(encoding="ascii").replace("scram-sha-256", "password"), encoding="ascii")
        cluster.up("--force-recreate")
        self.assertEqual(int(cluster.admin(CONTROL + ";")), pins["system_identifier"])
        unbound = owner | {"PGCHANNELBINDING": "disable"}
        self.assertEqual(cluster.query(unbound, "SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid();",
                                       "verified TLS control without channel binding"), "t\n")
        denied = cluster.psql(owner, "SELECT 1;")
        self.assertNotEqual(denied.returncode, 0)
        self.assertIn("channel binding required", denied.stderr)

    def test_catalog_and_continuity(self):
        with tempfile.TemporaryDirectory(prefix="nntune-stage-a-") as directory:
            root = Path(directory)
            certs, wrong_certs = root / "identity", root / "wrong-identity"
            create_tls(certs, fixture=True)
            create_tls(wrong_certs, fixture=True)
            args = certs, wrong_certs / "ca/ca.crt", self.pull, self.loopback, self.ecr_public
            with (Disposable(root / "primary", *args).running() as primary,
                  Disposable(root / "alternate", *args).running() as alternate):
                digest = primary.setup()
                alternate.setup()
                pins = selfhost_target_config(json.dumps(primary.pins()), fixture=True)
                alternate_pins = alternate.pins()
                self.assertEqual(pins | {"system_identifier": alternate_pins["system_identifier"]}, alternate_pins)
                self.assertNotEqual(pins["system_identifier"], alternate_pins["system_identifier"])
                self.assertEqual(int(primary.admin(CONTROL + ";")), pins["system_identifier"])
                self.assertEqual(int(alternate.admin(CONTROL + ";")), alternate_pins["system_identifier"])
                self.check_hba(primary)
                hba = primary.path / "config" / HBA
                original = hba.read_text(encoding="ascii")
                try:
                    hba.write_text(original.replace("peer", "trust"), encoding="ascii")
                    with self.assertRaises(AssertionError):
                        self.check_hba(primary)
                finally:
                    hba.write_text(original, encoding="ascii")
                self.check_hba(primary)
                owner = self.exercise_catalog(primary, pins, digest)
                self.exercise_tls(primary, pins, owner)
                check_session(pins, "owner", primary.connect(pins, "routed", "owner"), query=primary.query)
                check_session(pins, "executor", primary.connect(pins, "routed", "executor"), query=primary.query)
                alternate_owner = alternate.connect(pins, "routed", "owner")
                with self.assertRaisesRegex(StagingApplyError, "session continuity"):
                    check_session(pins, "owner", alternate_owner, query=alternate.query)
                check_session(alternate_pins, "owner", alternate_owner, query=alternate.query)
                self.exercise_acl(primary, pins, owner)
                self.exercise_restart_and_channel_binding(alternate, alternate_pins, alternate_owner)

    def test_tunnel_overlay_keeps_postgres_internal(self):
        with tempfile.TemporaryDirectory() as directory:
            config = json.loads(subprocess.check_output([
                "docker", "compose", "--env-file", "/dev/null", "-f", str(OPS / "compose.yml"),
                "-f", str(OPS / "compose.tunnel.yml"), "config", "--format", "json",
            ], env={"PATH": os.environ["PATH"], "HOME": os.environ["HOME"], "TRIAL_PG_DIR": directory,
                    "TRIAL_TUNNEL_ID": "12345678-0000-4000-8000-123456789abc"}, timeout=10))
        pg, tunnel = (config["services"][name] for name in (SERVICE, "nntune-trial-tunnel"))
        self.assertEqual(set(pg["networks"]), {"trial"})
        self.assertEqual(set(tunnel["networks"]), {"trial", "egress"})
        self.assertEqual(config["networks"]["trial"]["name"], "nntune-trial-pg-net")
        self.assertTrue(config["networks"]["trial"]["internal"])
        self.assertEqual(config["networks"]["egress"]["driver"], "bridge")
        self.assertFalse(config["networks"]["egress"].get("internal"))
        self.assertFalse(pg.get("ports") or tunnel.get("ports"))
        self.assertRegex(tunnel["image"], r"^cloudflare/cloudflared@sha256:[0-9a-f]{64}$")
        ingress = (OPS / "tunnel.yml").read_text().split("ingress:\n", 1)[1]
        self.assertEqual(ingress.splitlines(), [
            line for host in HOSTS.values() for line in (
                f"  - hostname: {host}", "    service: tcp://nntune-trial-pg:5432",
            )
        ] + ["  - service: http_status:404"])

    def test_disarmed_identity_rejects_drift(self):
        pins = {"database_oid": 20000, "role_oids": {key: 20001 + n for n, key in enumerate(ROLES)}}
        deploy = {"identity": "matched", "build_sha": "a" * 40, "version_id": "version", "deployment_id": "deployment"}
        rows = [[binding, [DATABASE, pins["database_oid"], ROLES[key], pins["role_oids"][key],
                          ROLES[key], pins["role_oids"][key]]]
                for binding, key in zip(BINDINGS, SERVING, strict=True)]
        reply = {**deploy, "rows": rows}
        self.assertEqual(verify("all", pins, deploy, reply)["bindings"], dict.fromkeys(BINDINGS, "matched"))
        self.assertEqual(verify("upload", pins, deploy, reply | {"rows": rows[:1]})["bindings"], {BINDINGS[0]: "matched"})
        for changed in ({"version_id": "other"}, {"rows": rows[:3]}, {"rows": rows[:3] + [rows[0]]}):
            with self.assertRaises(Unavailable):
                verify("all", pins, deploy, reply | changed)
        env = {"PRIVATE_TRIAL_IDENTITY_MODE": "all", **{
            binding + "_STAGING_ID": f"{index:032x}" for index, binding in enumerate(BINDINGS, 1)
        }}
        self.assertEqual(api_vars(env), ['PRIVATE_TRIAL_IDENTITY_MODE = "all"'])
        self.assertEqual(trial_db_bindings(env).count("[[env.staging.hyperdrive]]"), 4)
        for arm in ("PRIVATE_TRIAL_UPLOAD_STAGING_ENABLED", "PRIVATE_MUSIC_STAGING_JOURNEY",
                    "PRIVATE_PLAYBACK_STAGING_ENABLED"):
            with self.assertRaises(ValueError):
                api_vars(env | {arm: "true"})

    def test_disarmed_app_requires_the_pinned_role_and_complete_ledger(self):
        pins = {"database_oid": 20000, "role_oids": {"app": 20001}}
        deploy = {"identity": "matched", "build_sha": "a" * 40, "version_id": "version", "deployment_id": "deployment"}
        binding = "PRIVATE_TRIAL_APP_DB"
        identity = [DATABASE, 20000, "nntune_trial_app", 20001, "nntune_trial_app", 20001]
        ledger = [[file, digest] for file, digest, _ in load_expected()]

        def reply(proof):
            return {**deploy, "rows": [[binding, proof]]}

        proof = {"identity": identity, "ledger": ledger}
        self.assertEqual(verify("app", pins, deploy, reply(proof))["app_schema"], "matched")
        with self.assertRaises(Unavailable):
            verify("app", pins | {"role_oids": {}}, deploy, reply(proof))
        for changed in ({"identity": [*identity[:-1], 20002]}, {"ledger": ledger[:-1]},
                        {"ledger": [*ledger, ledger[0]]}, {"ledger": [["wrong", "a" * 64]]}):
            with self.subTest(changed=list(changed)), self.assertRaises(Unavailable):
                verify("app", pins, deploy, reply(proof | changed))

        env = {"PRIVATE_TRIAL_IDENTITY_MODE": "app", binding + "_STAGING_ID": "a" * 32}
        rendered = "\n".join(trial_db_bindings(env))
        self.assertIn(f'binding = "{binding}"', rendered)
        self.assertEqual(rendered.count("[[env.staging.hyperdrive]]"), 1)
        for arm in ("PRIVATE_TRIAL_UPLOAD_STAGING_ENABLED", "PRIVATE_MUSIC_STAGING_JOURNEY",
                    "PRIVATE_PLAYBACK_STAGING_ENABLED"):
            with self.assertRaises(ValueError):
                trial_db_bindings(env | {arm: "true"})

    def probe_cluster(self, outcomes):
        cluster = object.__new__(Disposable)
        cluster.client_invocation = lambda argv, env: (["exec", *argv], env)
        calls = []

        def fake_run(command, **kwargs):
            calls.append(command)
            outcome = outcomes[len(calls) - 1]
            if isinstance(outcome, BaseException):
                raise outcome
            return outcome
        return cluster, calls, fake_run

    def test_target_kind_pins_are_disjoint(self):
        cfg = {"database_oid": 16494, "executor_oid": 20001, "direct": "direct.fixture.psdb.cloud",
               "direct_port": 5432, "routed": "routed.fixture.psdb.cloud", "routed_port": 6432,
               "owner": "postgres.fixture", "executor": "executor.fixture", "reader": NAMES[0],
               "writer": NAMES[1]}
        self.assertEqual(target_config(json.dumps(cfg), None, False), cfg)
        stock = {"kind": KIND, "database_oid": 20000, "system_identifier": 30000, "ca_sha256": "a" * 64,
                 "server_sha256": "b" * 64, "routes": {key: [host, 5432] for key, host in HOSTS.items()},
                 "role_oids": {key: 20001 + n for n, key in enumerate(ROLES)}}
        self.assertEqual(selfhost_target_config(json.dumps(stock)), stock)
        app_stock = stock | {"role_oids": stock["role_oids"] | {"app": 20100}}
        self.assertEqual(selfhost_target_config(json.dumps(app_stock)), app_stock)
        for bad in (None, stock["role_oids"]["owner"]):
            with self.assertRaises(ValueError):
                selfhost_target_config(json.dumps(stock | {"role_oids": stock["role_oids"] | {"app": bad}}))
        with self.assertRaises(ValueError):
            selfhost_target_config(json.dumps(cfg))
        with self.assertRaises(ValueError):
            target_config(json.dumps(stock), None, False)
        with self.assertRaises(ValueError):
            selfhost_target_config((OPS / "pins.example.json").read_text(encoding="ascii"))

    def test_tls_identity_refuses_existing_paths_and_keeps_the_ca_key_apart(self):
        with tempfile.TemporaryDirectory(prefix="nntune-tls-") as directory:
            root = Path(directory)
            (root / "taken").mkdir()
            (root / "linked").symlink_to(root / "elsewhere")
            for existing in ("taken", "linked"):
                with self.assertRaises(FileExistsError):
                    create_tls(root / existing, fixture=True)
            create_tls(root / "identity", fixture=True)
            self.assertEqual(sorted(p.relative_to(root).as_posix() for p in root.rglob("*")), [
                "identity", "identity/ca", "identity/ca/ca.crt", "identity/ca/ca.key", "identity/server",
                "identity/server/server.crt", "identity/server/server.key", "linked", "taken"])


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--pull", choices=("never", "missing"), default="never")
    cli.add_argument("--loopback", action="store_true", help="use 127.0.0.1 in each disposable namespace")
    cli.add_argument("--ecr-public", action="store_true", help="use the pinned image's ECR Public copy")
    opts, unittest_argv = cli.parse_known_args()
    Qualification.pull, Qualification.loopback = opts.pull, opts.loopback
    Qualification.ecr_public = opts.ecr_public
    unittest.main(argv=[sys.argv[0], *unittest_argv], verbosity=2)
