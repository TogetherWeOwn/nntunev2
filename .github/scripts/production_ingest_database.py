"""Install and verify the production programmatic ingest overlay, logins and namespace.

Runs only from the protected production feature-arm workflow. The migrator URL,
login passwords and seed come from the protected `production` Environment.
Output is fixed text; provider and database errors are never echoed.
"""

import json
import os
import time
from pathlib import Path
import re
import sys
from urllib.parse import quote, urlsplit

from apply_migration import connection_env, psql, quote_literal
from staging_apply import normalize_url
from staging_programmatic_ingest_schema import PRODUCTION_DATABASE, TABLE, compose
from staging_trial_schema import install

ROOT = Path(__file__).resolve().parents[2]
UUID_V4 = r"[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}"
MAX_CREDENTIAL_TTL_SECS = 31_536_000
ROLES = {"auth": "nntune_ingest_session_auth_production", "writer": "nntune_ingest_session_writer_production"}
CONNECTION_PLAN = ROOT / "ci/production-ingest-connection-plan.json"
MIN_POOL = 5  # Hyperdrive's minimum origin_connection_limit


def database_oid(env):
    raw = env.get("PRODUCTION_DATABASE_OID", "")
    if not re.fullmatch(r"[1-9][0-9]{0,9}", raw) or int(raw) >= 2**32:
        raise ValueError("Invalid production database OID")
    return int(raw)


def seed(env):
    """One owner namespace and one ingest-only credential row, prepared in custody."""
    value = json.loads(env.get("PRODUCTION_PROGRAMMATIC_INGEST_SEED", ""))
    fields = {"environment": UUID_V4, "library": UUID_V4, "user_id": r"[A-Za-z0-9_-]{1,128}",
              "credential_id": r"[A-Za-z0-9_-]{1,64}", "key_prefix": r"[A-Za-z0-9_]{1,32}",
              "key_hmac": r"[0-9a-f]{64}", "pepper_version": r"[1-9][0-9]{0,5}",
              "expires_at": r"[1-9][0-9]{9}"}
    if not (isinstance(value, dict) and set(value) == set(fields)
            and all(isinstance(value[key], str) and re.fullmatch(pattern, value[key])
                    for key, pattern in fields.items())):
        raise ValueError("Invalid production ingest seed")
    # The Worker refuses rows that outlive the native credential ceiling.
    if not time.time() + 3600 < int(value["expires_at"]) <= time.time() + MAX_CREDENTIAL_TTL_SECS - 3600:
        raise ValueError("Production ingest credential lifetime is outside the native ceiling")
    return value


def checks_sql(q, oid, lock=True):
    """Target, owner and isolation checks shared by the read-only preflight and the seed."""
    return f"""DO $checks$
BEGIN
    IF NOT EXISTS (SELECT FROM pg_catalog.pg_database
                   WHERE datname = pg_catalog.current_database()
                     AND datname = '{PRODUCTION_DATABASE}' AND oid = {oid}) THEN
        RAISE EXCEPTION 'production ingest refused: database';
    END IF;
    -- Same fence as native credential issuance: a non-deleting owner, locked for the transaction.
    IF NOT EXISTS (SELECT FROM public.users WHERE id = {q['user_id']} AND deleting_at IS NULL{' FOR SHARE' if lock else ''}) THEN
        RAISE EXCEPTION 'production ingest refused: owner';
    END IF;
    -- PUBLIC must not reach the launch database, and no staging login may connect to it.
    IF EXISTS (SELECT FROM pg_catalog.pg_database d,
                   pg_catalog.aclexplode(coalesce(d.datacl, pg_catalog.acldefault('d', d.datdba))) a
               WHERE d.datname = '{PRODUCTION_DATABASE}' AND a.grantee = 0 AND a.privilege_type = 'CONNECT')
       OR EXISTS (SELECT FROM pg_catalog.pg_roles r
                  WHERE r.rolname IN ('nntune_ingest_session_auth', 'nntune_ingest_session_writer')
                    AND pg_catalog.has_database_privilege(r.oid, '{PRODUCTION_DATABASE}', 'CONNECT')) THEN
        RAISE EXCEPTION 'production ingest refused: database reach';
    END IF;
END
$checks$;"""


def credential_sql(q, value):
    """The exact row the Worker accepts: ingest-only, live, created in the past, within the native ceiling."""
    return f"""id = {q['credential_id']} AND user_id = {q['user_id']}
                        AND key_hmac = {q['key_hmac']} AND pepper_version = {int(value['pepper_version'])}
                        AND key_prefix = {q['key_prefix']} AND label = 'Programmatic ingest'
                        AND scopes = ARRAY['ingest:submit']::text[] AND revoked_at IS NULL
                        AND expires_at = {int(value['expires_at'])}
                        AND created_at <= extract(epoch FROM clock_timestamp())::bigint
                        AND expires_at <= created_at + {MAX_CREDENTIAL_TTL_SECS}"""


def owner_sql(value, oid):
    """Read-only migrator proof before arming: isolation, and one owner for the namespace and credential."""
    q = {key: quote_literal(text, key) for key, text in value.items()}
    return f"""BEGIN READ ONLY;
{checks_sql(q, oid, lock=False)}
DO $owner$
BEGIN
    -- Both rows are bound to the seed owner, so the credential principal owns the namespace.
    IF NOT EXISTS (SELECT FROM public.storage_library_namespaces
                   WHERE id = {q['library']}::uuid AND environment_id = {q['environment']}::uuid
                     AND owner_id = {q['user_id']})
       OR NOT EXISTS (SELECT FROM public.native_rest_credentials
                      WHERE {credential_sql(q, value)}
                        AND expires_at > extract(epoch FROM clock_timestamp())::bigint + 3600) THEN
        RAISE EXCEPTION 'production ingest refused: enrollment owner';
    END IF;
END
$owner$;
ROLLBACK;
"""


def preflight_sql(value, oid):
    q = {key: quote_literal(text, key) for key, text in value.items()}
    return f"BEGIN READ ONLY;\n{checks_sql(q, oid, lock=False)}\nROLLBACK;\n"


def seed_sql(value, oid):
    q = {key: quote_literal(text, key) for key, text in value.items()}
    expires = int(value["expires_at"])
    return f"""BEGIN;
{checks_sql(q, oid)}
DO $lifetime$
BEGIN
    IF {expires} <= extract(epoch FROM clock_timestamp())::bigint
       OR {expires} > extract(epoch FROM clock_timestamp())::bigint + {MAX_CREDENTIAL_TTL_SECS} THEN
        RAISE EXCEPTION 'production ingest seed refused: lifetime';
    END IF;
END
$lifetime$;
INSERT INTO public.storage_environments (id) VALUES ({q['environment']}::uuid) ON CONFLICT DO NOTHING;
INSERT INTO public.storage_library_namespaces (id, environment_id, owner_id)
    VALUES ({q['library']}::uuid, {q['environment']}::uuid, {q['user_id']}) ON CONFLICT DO NOTHING;
INSERT INTO public.native_rest_credentials
    (id, user_id, label, key_prefix, key_hmac, pepper_version, scopes, created_at, expires_at, created_from_ip)
    VALUES ({q['credential_id']}, {q['user_id']}, 'Programmatic ingest', {q['key_prefix']}, {q['key_hmac']},
            {int(value['pepper_version'])}, ARRAY['ingest:submit'],
            extract(epoch FROM clock_timestamp())::bigint, {expires}, 'protected-seed')
    ON CONFLICT DO NOTHING;
DO $verify$
BEGIN
    IF NOT EXISTS (SELECT FROM public.storage_library_namespaces
                   WHERE id = {q['library']}::uuid AND environment_id = {q['environment']}::uuid
                     AND owner_id = {q['user_id']})
       OR NOT EXISTS (SELECT FROM public.native_rest_credentials
                      WHERE {credential_sql(q, value)}) THEN
        RAISE EXCEPTION 'production ingest seed refused: existing rows differ';
    END IF;
END
$verify$;
COMMIT;
"""


def split_top(text):
    """Split on commas outside parentheses."""
    parts, depth, current = [], 0, ""
    for char in text:
        depth += (char == "(") - (char == ")")
        if char == "," and depth == 0:
            parts.append(current.strip())
            current = ""
        else:
            current += char
    return [part for part in (*parts, current.strip()) if part]


def grant_entries(kind):
    """(kind, target, privilege, column) for every grant the reviewed file gives this login."""
    grantee = {"auth": "nntune_ingest_session_auth", "writer": "nntune_ingest_session_writer"}[kind]
    text = re.sub(r"--[^\n]*", "", (ROOT / "scripts/programmatic_ingest_grants.sql").read_text())
    entries = []
    for statement in (part.strip() for part in text.split(";")):
        if not statement:
            continue
        match = re.fullmatch(r"GRANT\s+(.+?)\s+ON\s+(FUNCTION\s+)?(.+?)\s+TO\s+(\w+)", statement, re.S)
        if match is None:
            raise ValueError("Unrecognized grant statement")
        privileges, function, objects, role = match.groups()
        if role != grantee:
            continue
        for target in (" ".join(item.split()) for item in split_top(objects)):
            if function:
                entries.append(("function", target, "EXECUTE", None))
                continue
            for privilege in split_top(privileges):
                name, _, columns = privilege.partition("(")
                if columns:
                    entries += [("column", target, name.strip(), column.strip())
                                for column in columns.rstrip(")").split(",")]
                else:
                    entries.append(("table", target, name.strip(), None))
    if not entries:
        raise ValueError("No reviewed grants for this login")
    return entries


def required_grants(kind):
    """Every reviewed privilege of this login holds, as effective-privilege predicates."""
    checks = []
    for form, target, privilege, column in grant_entries(kind):
        if form == "function":
            checks.append(f"has_function_privilege(current_user, '{target}', 'EXECUTE')")
        elif form == "column":
            checks.append(f"has_column_privilege(current_user, '{target}', '{column}', '{privilege}')")
        else:
            checks.append(f"has_table_privilege(current_user, '{target}', '{privilege}')")
    return " AND ".join(checks)


TABLE_PRIVILEGES = ("SELECT", "INSERT", "UPDATE", "DELETE", "TRUNCATE", "REFERENCES", "TRIGGER")
COLUMN_PRIVILEGES = ("SELECT", "INSERT", "UPDATE", "REFERENCES")


def no_other_grants(kind):
    """No effective table or column privilege on any user relation beyond the reviewed grants.

    Columns are compared one by one, so a reviewed grant on one column never exempts another.
    MAINTAIN (PostgreSQL 17+) is checked whenever the server knows it.
    """
    entries = grant_entries(kind)
    tables = sorted({f"('{t}', '{p}')" for form, t, p, _ in entries if form == "table"})
    columns = sorted({f"('{t}', '{c}', '{p}')" for form, t, p, c in entries if form == "column"})
    table_privileges = ", ".join(f"'{p}'" for p in TABLE_PRIVILEGES)
    column_privileges = ", ".join(f"'{p}'" for p in COLUMN_PRIVILEGES)
    relations = """pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace"""
    user_relation = """n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname !~ '^pg_'
              AND c.relkind IN ('r', 'p', 'v', 'm', 'f')"""
    return f"""NOT EXISTS (
            SELECT FROM {relations}
            CROSS JOIN unnest(CASE WHEN current_setting('server_version_num')::int >= 170000
                                   THEN ARRAY[{table_privileges}, 'MAINTAIN']
                                   ELSE ARRAY[{table_privileges}] END) p
            WHERE {user_relation}
              AND has_table_privilege(current_user, c.oid, p)
              AND (n.nspname || '.' || c.relname, p) NOT IN ({', '.join(tables) or "('', '')"}))
          AND NOT EXISTS (
            SELECT FROM {relations}
            JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
            CROSS JOIN unnest(ARRAY[{column_privileges}]) p
            WHERE {user_relation}
              AND has_column_privilege(current_user, c.oid, a.attnum, p)
              AND (n.nspname || '.' || c.relname, p) NOT IN ({', '.join(tables) or "('', '')"})
              AND (n.nspname || '.' || c.relname, a.attname::text, p) NOT IN ({', '.join(columns) or "('', '', '')"}))"""


def role_connection_limit(kind, plan_path=CONNECTION_PLAN):
    """The login's reviewed CONNECTION LIMIT, refused unless its Hyperdrive pool fits below it with headroom.

    Hyperdrive's pool cap is soft, and its default of 60 exhausted a 4-connection login in the
    Window 3 rehearsal. The feature arm enforces the same rule on each live Hyperdrive config.
    """
    plan = json.loads(plan_path.read_text())
    login = plan["logins"][kind]
    # JSON numbers as the feature arm's JavaScript reads them: 5.0 is the integer 5, booleans are not numbers.
    role, pool, headroom = (int(value) if type(value) in (int, float) and float(value).is_integer() else None
                            for value in (login["role_connection_limit"], login["hyperdrive_origin_connection_limit"],
                                          plan["headroom"]))
    if None in (role, pool, headroom) or pool < MIN_POOL or headroom < 1 or pool + headroom > role \
            or role > 2**53 - 1:
        raise ValueError("Production ingest connection plan lacks headroom")
    return role


def login_connection(env, kind):
    host, user = env["PRODUCTION_DB_HOST"], env[f"PRODUCTION_PROGRAMMATIC_INGEST_{kind.upper()}_LOGIN"]
    password = env[f"PRODUCTION_PROGRAMMATIC_INGEST_{kind.upper()}_PASSWORD"]
    if (not re.fullmatch(r"[a-z0-9.-]+\.psdb\.cloud", host)
            or not re.fullmatch(re.escape(ROLES[kind]) + r"\.[a-z0-9]{10,12}", user) or not password):
        raise ValueError("Invalid production ingest login")
    return connection_env(f"postgresql://{quote(user, safe='')}:{quote(password, safe='')}@{host}:5432/"
                          f"{PRODUCTION_DATABASE}?sslmode=verify-full")


def overlay_receipt(oid):
    """The reviewed overlay's table-comment receipt, readable by any login."""
    _, digest = compose(ROOT, ROOT, database=PRODUCTION_DATABASE, production_oid=oid)
    return f"pg_catalog.obj_description(pg_catalog.to_regclass('{TABLE}'), 'pg_class') = 'programmatic-ingest {digest}'"


def verify_login(env, kind):
    """Connect as the dedicated login and prove its database, identity, isolation and exact reach."""
    role = ROLES[kind]
    observed = psql(login_connection(env, kind), f"""
        SELECT 'login' FROM pg_catalog.pg_database d, pg_catalog.pg_roles r
        WHERE d.datname = current_database() AND d.datname = '{PRODUCTION_DATABASE}' AND d.oid = {database_oid(env)}
          AND session_user = '{role}' AND current_user = '{role}' AND r.rolname = '{role}'
          AND NOT (r.rolinherit OR r.rolsuper OR r.rolcreaterole OR r.rolcreatedb OR r.rolreplication OR r.rolbypassrls)
          -- The exact reviewed limit its Hyperdrive pool is sized under; -1 (unlimited) never matches.
          AND r.rolconnlimit = {role_connection_limit(kind)}
          AND NOT EXISTS (SELECT FROM pg_catalog.pg_auth_members m WHERE m.member = r.oid)
          AND NOT EXISTS (SELECT FROM pg_catalog.pg_class c WHERE c.relowner = r.oid)
          AND NOT EXISTS (SELECT FROM pg_catalog.pg_proc p WHERE p.proowner = r.oid)
          AND NOT has_database_privilege(current_user, 'nntunev2_staging', 'CONNECT')
          AND NOT has_database_privilege(current_user, current_database(), 'CREATE')
          AND NOT has_schema_privilege(current_user, 'public', 'CREATE')
          -- Inbound isolation, rechecked whenever a login is verified: no PUBLIC or staging-login reach.
          AND NOT EXISTS (SELECT FROM pg_catalog.pg_database pd,
                              pg_catalog.aclexplode(coalesce(pd.datacl, pg_catalog.acldefault('d', pd.datdba))) a
                          WHERE pd.datname = '{PRODUCTION_DATABASE}' AND a.grantee = 0 AND a.privilege_type = 'CONNECT')
          AND NOT EXISTS (SELECT FROM pg_catalog.pg_roles s
                          WHERE s.rolname IN ('nntune_ingest_session_auth', 'nntune_ingest_session_writer')
                            AND pg_catalog.has_database_privilege(s.oid, '{PRODUCTION_DATABASE}', 'CONNECT'))
          -- The reviewed overlay, not a hand-built schema, is what these grants sit on.
          AND {overlay_receipt(database_oid(env))}
          -- Exactly the reviewed grants: every one present and nothing else on any relation.
          AND ({required_grants(kind)})
          AND {no_other_grants(kind)};""")
    if observed.strip() != "login":
        raise ValueError("Production ingest login did not match")


def verify_enrollment(env, value):
    """The live credential row and namespace match the seed, read through the dedicated logins."""
    q = {key: quote_literal(text, key) for key, text in value.items()}
    checks = {
        "auth": f"""SELECT 'enrolled' FROM public.native_rest_credentials
            WHERE {credential_sql(q, value)}
              AND expires_at > extract(epoch FROM clock_timestamp())::bigint + 3600;""",
        "writer": f"""SELECT 'enrolled' FROM public.storage_library_namespaces
            WHERE id = {q['library']}::uuid AND environment_id = {q['environment']}::uuid;""",
    }
    for kind, query in checks.items():
        if psql(login_connection(env, kind), query).strip() != "enrolled":
            raise ValueError("Production ingest enrollment differs from the seed")


def migrator(env):
    url = normalize_url(env.get("PRODUCTION_PROGRAMMATIC_INGEST_MIGRATOR_URL", ""), PRODUCTION_DATABASE)
    if urlsplit(url).hostname != env["PRODUCTION_DB_HOST"]:
        raise ValueError("Migrator host differs from the protected production host")
    return connection_env(url)


def main(argv):
    env = os.environ
    try:
        oid = database_oid(env)
        if argv == ["apply"]:
            value = seed(env)
            sql, digest = compose(ROOT, ROOT, database=PRODUCTION_DATABASE, production_oid=oid)
            child = migrator(env)
            # Refuse before any DDL if the target, owner or isolation is wrong.
            psql(child, preflight_sql(value, oid))
            outcome = install(child, sql)
            psql(child, seed_sql(value, oid))
            print(f"Programmatic ingest schema {outcome} on `{PRODUCTION_DATABASE}`. Bundle SHA-256 `{digest}`.")
            print("Production ingest namespace and credential row verified.")
        elif argv == ["verify-logins"]:
            for kind in ROLES:
                verify_login(env, kind)
            print("Both production ingest logins verified.")
            if env.get("PRODUCTION_PROGRAMMATIC_INGEST_SEED"):
                value = seed(env)
                verify_enrollment(env, value)
                # The logins cannot read the namespace owner; the migrator proves it read-only.
                psql(migrator(env), owner_sql(value, oid))
                print("Live credential row and namespace match the seed and share one owner.")
        else:
            raise ValueError("Unknown mode")
    except Exception:
        # Fixed text only: never print provider, database or secret-bearing detail.
        print("Production ingest database step refused. Reconcile before retrying.", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
