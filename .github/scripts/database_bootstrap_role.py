"""SQL and verified connection handling for a protected database custodian."""

import base64
import copy
import hashlib
import hmac
import re
import secrets
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path

from database_bootstrap_preflight import catalog_probe_sql
from database_bootstrap_setup import run_sql, setup_plan, tls_environment


def scram_verifier(password):
    # PostgreSQL accepts a precomputed verifier. Keep the login password out
    # of SQL text, including statement diagnostics and activity snapshots.
    salt = secrets.token_bytes(16)
    iterations = 4096
    salted = hashlib.pbkdf2_hmac("sha256", password.encode("ascii"), salt, iterations)
    client = hmac.digest(salted, b"Client Key", "sha256")
    stored = hashlib.sha256(client).digest()
    server = hmac.digest(salted, b"Server Key", "sha256")
    salt64, stored64, server64 = (base64.b64encode(value).decode("ascii") for value in (salt, stored, server))
    return f"SCRAM-SHA-256${iterations}:{salt64}${stored64}:{server64}"


def role_oid(oid):
    if type(oid) is not int or not 0 < oid <= 4294967295:
        raise ValueError("invalid issuance receipt")
    return f"{oid}::oid"


DRAIN_SESSIONS = """
    PERFORM pg_stat_clear_snapshot();
    FOR session_pid IN SELECT pid FROM pg_stat_activity WHERE usesysid = target LOOP
        IF NOT pg_terminate_backend(session_pid, 2000) THEN
            RAISE EXCEPTION 'session termination failed';
        END IF;
    END LOOP;
    PERFORM pg_stat_clear_snapshot();
    IF EXISTS (SELECT FROM pg_stat_activity WHERE usesysid = target) THEN
        RAISE EXCEPTION 'session closure unconfirmed';
    END IF;
"""


class RoleLifecycle:
    _require_backend_tls = True
    _client_issuer = None
    _operations = ()

    def run_planetscale(self, operation, *args, login, password, custody, database=None):
        """Run one lifecycle statement over pinned, hostname-verified libpq TLS.

        PlanetScale's proxy terminates client TLS. A backend pg_stat_ssl
        flag is therefore not a transport check for this execution path.
        """
        plan = self.plan
        database = self.maintenance if database is None else database
        custody = Path(custody)
        if (operation not in self._operations or plan.port != 5432
                or not plan.host.endswith(".psdb.cloud")
                or not isinstance(login, str)
                or not re.fullmatch(r"[A-Za-z0-9_-]+\." + re.escape(plan.branch_id), login)
                or not isinstance(password, str) or not password.isprintable()
                or not 0 < len(password.encode("utf-8")) <= 1024
                or database not in (plan.maintenance, plan.launch)
                or not custody.is_dir() or custody.stat().st_mode & 0o077):
            raise ValueError("invalid PlanetScale custodian scope")
        managed = copy.copy(self)
        managed._require_backend_tls = False
        managed._client_issuer = login.split(".", 1)[0]
        sql = getattr(managed, operation)(*args).encode("ascii")
        if not 0 < len(sql) <= 16 * 1024:
            raise ValueError("invalid lifecycle statement size")
        with tempfile.TemporaryDirectory(prefix="database-role-", dir=custody) as scratch:
            env = tls_environment(scratch, plan, database, login, password)
            env["PATH"] = "/usr/bin:/bin"
            env.pop("PGPASSWORD")
            passfile = Path(scratch) / "pgpass"
            with passfile.open("x", encoding="utf-8") as out:
                passfile.chmod(0o600)
                fields = (plan.host, str(plan.port), database, login, password)
                out.write(":".join(value.replace("\\", "\\\\").replace(":", "\\:") for value in fields) + "\n")
            env["PGPASSFILE"] = str(passfile)
            return run_sql(sql, env, time.monotonic() + 30)

    def _transaction(self, body, result="", *, database=None, guard=""):
        tls_guard = "" if not self._require_backend_tls else (
            "OR NOT EXISTS (SELECT FROM pg_stat_ssl WHERE pid = pg_backend_pid() AND ssl)"
        )
        issuer_guard = f"OR current_user <> '{self._client_issuer}'" if self._client_issuer else ""
        return f"""BEGIN;
SET LOCAL search_path = pg_catalog;
SET LOCAL statement_timeout = '10s';
SET LOCAL lock_timeout = '2s';
DO $lifecycle$
DECLARE
    target oid;
    session_pid integer;
    item record;
BEGIN
    IF current_database() <> '{database or self.maintenance}' OR session_user <> current_user
       OR current_user = '{self.name}'
       {tls_guard} {issuer_guard} {guard} THEN
        RAISE EXCEPTION 'wrong custodian session';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('{self.name}', 0));
    SELECT oid INTO target FROM pg_roles WHERE rolname = '{self.name}';
    {body}
END
$lifecycle$;
{result}
COMMIT;
"""


class SetupRoleLifecycle(RoleLifecycle):
    """Use verified direct TLS and exclusive custody for a single approved plan.

    Require successful SQL completion as well as the expected result. Keep the
    issuance OID private and reconcile an ambiguous commit before any mutation.
    """

    _operations = ("issue", "fence", "retire")

    def __init__(self, raw_plan):
        plan = setup_plan(raw_plan)
        self.plan = plan
        catalog_probe_sql(plan.maintenance, plan.launch, plan.setup_role)
        self.maintenance = plan.maintenance
        self.name = plan.setup_role
        self.role = f'"{self.name}"'
        self.owner = plan.owner_role
        self.fenced = "NOT rolcanlogin AND NOT rolcreatedb AND rolvaliduntil = 'epoch'::timestamptz"

    def issue(self, expiry, password):
        # A generated 192-bit hex password fits the setup caller's secret contract.
        if (type(expiry) is not int or not 0 < expiry <= 253402300799
                or not re.fullmatch(r"[0-9a-f]{48}", password)):
            raise ValueError("invalid issuance inputs")
        # VALID UNTIL accepts a literal, unlike the timestamp comparison below.
        until = datetime.fromtimestamp(expiry, timezone.utc).isoformat()
        exact = f"""rolcanlogin AND rolcreatedb AND NOT rolinherit AND rolconnlimit = 1
           AND NOT (rolsuper OR rolcreaterole OR rolreplication OR rolbypassrls)
           AND rolvaliduntil = to_timestamp({expiry})"""
        return self._transaction(f"""
    IF target IS NOT NULL OR to_timestamp({expiry}) <= clock_timestamp()
       OR to_timestamp({expiry}) > clock_timestamp() + interval '2 hours'
       OR NOT EXISTS (
           SELECT FROM pg_roles r WHERE rolname = '{self.owner}'
             AND NOT (rolcanlogin OR rolsuper OR rolcreatedb OR rolcreaterole OR rolreplication OR rolbypassrls)
             AND NOT EXISTS (SELECT FROM pg_auth_members WHERE member = r.oid)
       ) THEN
        RAISE EXCEPTION 'issuance refused';
    END IF;
    SET LOCAL createrole_self_grant = '';
    CREATE ROLE {self.role} LOGIN CREATEDB NOINHERIT NOSUPERUSER NOCREATEROLE
        NOREPLICATION NOBYPASSRLS CONNECTION LIMIT 1 PASSWORD '{scram_verifier(password)}' VALID UNTIL '{until}';
    GRANT "{self.owner}" TO {self.role} WITH ADMIN FALSE, INHERIT FALSE, SET TRUE;
    SELECT oid INTO STRICT target FROM pg_roles WHERE rolname = '{self.name}' AND {exact};
    IF (SELECT count(*) FROM pg_auth_members WHERE member = target) <> 1
       OR NOT EXISTS (
           SELECT FROM pg_auth_members m JOIN pg_roles r ON r.oid = m.roleid
           WHERE m.member = target AND r.rolname = '{self.owner}'
             AND m.set_option AND NOT (m.inherit_option OR m.admin_option)
       ) OR EXISTS (
           SELECT FROM pg_auth_members WHERE roleid = target
             AND (member <> (SELECT oid FROM pg_roles WHERE rolname = current_user)
                  OR NOT admin_option OR inherit_option OR set_option)
       ) THEN
        RAISE EXCEPTION 'issuance readback failed';
    END IF;
""", f"SELECT oid FROM pg_roles WHERE rolname = '{self.name}';")

    def _cleanup(self, oid, action, *, require_fence=True, result=""):
        receipt = role_oid(oid)
        fence_check = f"OR NOT EXISTS (SELECT FROM pg_roles WHERE oid = target AND {self.fenced})"
        return self._transaction(f"""
    IF target IS NOT NULL THEN
        IF target <> {receipt} {fence_check if require_fence else ''} THEN
            RAISE EXCEPTION 'cleanup refused';
        END IF;
        {action}
    END IF;
""", result)

    def fence(self, oid):
        # Commit before trying to terminate sessions. A later failure must leave
        # new logins disabled, even if the role still owns a fenced database.
        return self._cleanup(oid, f"""ALTER ROLE {self.role} NOLOGIN NOCREATEDB
            PASSWORD NULL VALID UNTIL 'epoch';""", require_fence=False)

    def retire(self, oid):
        # Signalling survives rollback. DROP ROLE refuses outstanding database
        # dependencies and removes memberships only when it succeeds.
        return self._cleanup(oid, f"""
        {DRAIN_SESSIONS}
        DROP ROLE {self.role};
""", result=f"""
SELECT 'retired' WHERE NOT EXISTS (SELECT FROM pg_roles WHERE oid = {oid}::oid OR rolname = '{self.name}')
  AND NOT EXISTS (SELECT FROM pg_stat_activity WHERE usesysid = {oid}::oid);
""")
