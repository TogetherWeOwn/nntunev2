import os
from pathlib import Path
import re
import sys

from apply_migration import connection_env, psql
from staging_apply import normalize_url

ROOT = Path(__file__).resolve().parents[2]
TARGETS = {
    "staging": ("nntunev2_staging", "nntune_fulfilment_ingest"),
    "production": ("nntunev2_production", "nntune_fulfilment_ingest_production"),
}
# New FLAC imports are withdrawn unless switched on, so a withdrawal holds on every later deploy.
NEW_IMPORTS = {
    "": "request_fulfilment_import_grants_revert.sql",
    "false": "request_fulfilment_import_grants_revert.sql",
    "true": "request_fulfilment_import_grants.sql",
}
FLAC_ENTRY_POINTS = (
    "public.flac_import_record(TEXT, UUID, UUID, UUID, TEXT, UUID, INTEGER, INTEGER, UUID, BYTEA, BIGINT, JSONB, JSONB, "
    "BYTEA, TEXT, BYTEA, BIGINT, BYTEA, INTEGER, SMALLINT, SMALLINT, INTEGER, BIGINT, TEXT, BYTEA)",
    "public.flac_import_publish(TEXT, UUID, UUID, TIMESTAMPTZ)",
    "public.flac_import_record_picture(TEXT, UUID, SMALLINT, BYTEA, BIGINT)",
    "public.flac_import_link_artwork(TEXT, UUID, SMALLINT, TIMESTAMPTZ)",
    "public.flac_import_unlink(TEXT, UUID, UUID, UUID)",
)
RECEIPTS = "public.nntune_publication_receipts_v1"
PLAYBACK_LOCK = "public.lock_storage_digest_winner(UUID, UUID, BYTEA, BIGINT, UUID, UUID, UUID)"
# Migrations 0076, 0109 and 0122 grant these only in production, so on staging only this step gives them:
# (name, login, privilege, object, column).
STAGING_RIGHTS = tuple((entry.split("(")[0].removeprefix("public."), "app", "EXECUTE", entry, None)
                       for entry in (PLAYBACK_LOCK, *FLAC_ENTRY_POINTS)) + (
    ("receipts_select", "writer", "SELECT", RECEIPTS, None),
    ("receipts_insert_claim", "writer", "INSERT", RECEIPTS, "claim"),
    ("receipts_insert_publisher", "writer", "INSERT", RECEIPTS, "publisher"),
)


def target(stage, oid, runtime_login):
    """The checked target and the opening of a transaction that refuses any other database or unsafe roles."""
    database, writer = TARGETS[stage]
    opposite_db, opposite_writer = TARGETS["staging" if stage == "production" else "production"]
    app = runtime_login.partition(".")[0]
    if not re.fullmatch(r"[a-z][a-z0-9_]{0,62}", app) or app in ("postgres", "public", writer, opposite_writer):
        raise ValueError("Invalid app runtime role")
    if not re.fullmatch(r"[1-9][0-9]{0,9}", oid) or int(oid) >= 2**32:
        raise ValueError("Invalid database OID")
    return database, writer, app, f"""BEGIN;
SET LOCAL search_path = pg_catalog;
SET LOCAL lock_timeout = '5s';
DO $target$
BEGIN
    IF NOT EXISTS (SELECT FROM pg_database WHERE datname = current_database()
                   AND datname = '{database}' AND oid = {oid})
       OR NOT EXISTS (SELECT FROM pg_roles WHERE rolname = '{writer}' AND rolcanlogin
                      AND NOT (rolsuper OR rolinherit OR rolcreaterole OR rolcreatedb
                               OR rolreplication OR rolbypassrls) AND rolconnlimit = 6)
       OR EXISTS (SELECT FROM pg_auth_members WHERE member = '{writer}'::regrole
                  OR (roleid = '{writer}'::regrole AND (inherit_option OR set_option)))
       OR has_database_privilege('{writer}', current_database(), 'CREATE')
       OR has_schema_privilege('{writer}', 'public', 'CREATE')
       OR EXISTS (SELECT FROM pg_database WHERE datname = '{opposite_db}'
                  AND has_database_privilege('{writer}', oid, 'CONNECT'))
       OR EXISTS (SELECT FROM pg_roles WHERE rolname = '{opposite_writer}'
                  AND has_database_privilege(oid, current_database(), 'CONNECT'))
       OR NOT has_database_privilege('{app}', current_database(), 'CONNECT')
    THEN RAISE EXCEPTION 'request fulfilment database or roles refused'; END IF;
END
$target$;
"""


def staging_rights(app, writer):
    """A query for each staging right's name and its key, `object|column|login|privilege` (NULL if the object is
    missing)."""
    login = {"app": app, "writer": writer}
    return "\nUNION ALL ".join(
        f"SELECT '{name}' AS name, {'to_regprocedure' if privilege == 'EXECUTE' else 'to_regclass'}('{obj}')::text"
        f" || '|{column or ''}|{login[who]}|{privilege}' AS key" for name, who, privilege, obj, column in STAGING_RIGHTS)


def staging_privileges(app, writer):
    """A query for every privilege the two logins hold directly on the objects the staging rights name, each as
    `object|column|login|privilege|grantable|grantor`."""
    functions = ", ".join(f"to_regprocedure('{obj}')" for _, _, privilege, obj, _ in STAGING_RIGHTS if privilege == "EXECUTE")
    tables = ", ".join(sorted({f"to_regclass('{obj}')" for _, _, privilege, obj, _ in STAGING_RIGHTS
                               if privilege != "EXECUTE"}))
    item = "'|' || a.grantee::regrole || '|' || a.privilege_type || '|' || a.is_grantable || '|' || a.grantor::regrole"
    logins = f"a.grantee IN ('{app}'::regrole, '{writer}'::regrole)"
    return f"""SELECT p.oid::regprocedure::text || '|' || {item} AS item FROM pg_proc p, aclexplode(p.proacl) a
WHERE p.oid IN ({functions}) AND {logins}
UNION ALL
SELECT c.oid::regclass::text || '|' || {item} FROM pg_class c, aclexplode(c.relacl) a
WHERE c.oid IN ({tables}) AND {logins}
UNION ALL
SELECT t.attrelid::regclass::text || '|' || t.attname || {item} FROM pg_attribute t, aclexplode(t.attacl) a
WHERE t.attrelid IN ({tables}) AND NOT t.attisdropped AND {logins}"""


def staging_held(app, writer):
    """Report the staging rights the logins already hold, by name, so a reversal can keep them."""
    return f"""SELECT 'held: ' || coalesce(string_agg(r.name, ',' ORDER BY r.name), 'none') FROM ({staging_rights(app, writer)}) r
WHERE EXISTS (SELECT FROM ({staging_privileges(app, writer)}) p WHERE starts_with(p.item, r.key || '|'));
"""


def held_names(value):
    names = [] if value == "none" else value.split(",")
    if not value or len(set(names)) != len(names) or not set(names) <= {name for name, *_ in STAGING_RIGHTS}:
        raise ValueError("List the staging rights held before exactly as the grants step reported them")
    return names


def reverse(oid, runtime_login, held_before):
    """Revoke the staging rights one grants step added, keeping those it reported as already held.

    Every other privilege the two logins hold on those objects stays. Revoking a table privilege also revokes it on
    the table's columns, so any such column privilege is granted back. A right already gone stays gone, so a second
    reversal changes nothing. Nothing changes, and the step refuses, when the result would be anything other than
    the privileges held before less the revoked rights, as when another role also granted one of them."""
    _, writer, app, guard = target("staging", oid, runtime_login)
    kept = held_names(held_before)
    login = {"app": app, "writer": writer}
    revokes = "".join(
        f"""
    IF NOT '{name}' = ANY (kept) THEN
        REVOKE {privilege}{f' ({column})' if column else ''} ON {'FUNCTION ' if privilege == 'EXECUTE' else ''}{obj}
            FROM "{login[who]}";
    END IF;""" for name, who, privilege, obj, column in STAGING_RIGHTS)
    return f"""{guard}DO $reverse$
DECLARE
    kept CONSTANT TEXT[] := ARRAY[{", ".join(f"'{name}'" for name in kept)}]::TEXT[];
    privileges CONSTANT TEXT := $privileges$SELECT coalesce(array_agg(item ORDER BY item), '{{}}') FROM (
{staging_privileges(app, writer)}) s$privileges$;
    taken TEXT[];
    before TEXT[];
    expected TEXT[];
    after TEXT[];
    item TEXT[];
BEGIN
    SELECT coalesce(array_agg(key), '{{}}') INTO taken FROM ({staging_rights(app, writer)}) r WHERE NOT name = ANY (kept);
    IF array_position(taken, NULL) IS NOT NULL THEN
        RAISE EXCEPTION 'staging rights reversal refused: a right names a missing object';
    END IF;
    EXECUTE privileges INTO before;
    expected := ARRAY(SELECT b FROM unnest(before) b
                      WHERE NOT EXISTS (SELECT FROM unnest(taken) t WHERE starts_with(b, t || '|')) ORDER BY b);
    IF expected = before THEN
        RETURN;
    END IF;{revokes}
    EXECUTE privileges INTO after;
    FOR item IN SELECT string_to_array(e, '|') FROM unnest(expected) e EXCEPT SELECT string_to_array(a, '|') FROM unnest(after) a LOOP
        IF item[2] = '' OR item[6] <> current_user THEN
            RAISE EXCEPTION 'staging rights reversal refused: it would take another privilege';
        END IF;
        EXECUTE format('GRANT %s (%I) ON %s TO %s%s', item[4], item[2], item[1], item[3],
                       CASE WHEN item[5]::boolean THEN ' WITH GRANT OPTION' ELSE '' END);
    END LOOP;
    EXECUTE privileges INTO after;
    IF after IS DISTINCT FROM expected THEN
        RAISE EXCEPTION 'staging rights reversal refused: another role granted a right this step adds';
    END IF;
END
$reverse$;
{staging_held(app, writer)}COMMIT;"""


def grants(stage, oid, runtime_login, imports):
    database, writer, app, guard = target(stage, oid, runtime_login)
    base = (ROOT / "scripts/programmatic_ingest_grants.sql").read_text()
    base = re.sub(r"--[^\n]*", "", base)
    upload = ";\n".join(part.strip().replace("nntune_ingest_session_writer", writer)
                         for part in base.split(";") if part.strip().endswith("TO nntune_ingest_session_writer"))
    if not upload:
        raise ValueError("Missing canonical programmatic writer grants")
    if imports not in NEW_IMPORTS:
        raise ValueError("Invalid new-import setting")
    publication = "".join((ROOT / "scripts" / name).read_text()
                          for name in ("request_fulfilment_grants.sql", NEW_IMPORTS[imports]))
    publication = publication.replace("__FULFILMENT_ROLE__", writer)
    # On staging the API login resolves every play through the lock 0076 grants, and records pinned originals
    # through 0109's entry points. The writer adds a receipt, never its transaction, and reads receipts to settle.
    # The rights already held are reported first.
    held = staging_held(app, writer) if stage == "staging" else ""
    staging = "" if stage != "staging" else (
        f'GRANT EXECUTE ON FUNCTION {PLAYBACK_LOCK} TO "{app}";\n'
        f'GRANT EXECUTE ON FUNCTION {", ".join(FLAC_ENTRY_POINTS)} TO "{app}";\n'
        f'GRANT SELECT, INSERT (claim, publisher) ON {RECEIPTS} TO "{writer}";\n')
    return f"""{guard}{held}GRANT CONNECT ON DATABASE "{database}" TO "{writer}";
GRANT USAGE ON SCHEMA public TO "{writer}";
{upload};
{publication}
GRANT SELECT (source_job_id) ON public.catalogue_s3_sources TO "{app}";
GRANT SELECT (id, accepted_seq, user_id, status) ON public.ingest_jobs TO "{app}";
GRANT SELECT, INSERT, DELETE, UPDATE (status, resolved_at, resolved_by, revision)
    ON public.track_requests TO "{app}";
GRANT SELECT, INSERT, UPDATE (request_id) ON public.track_request_supporters TO "{app}";
GRANT SELECT, INSERT (request_id, job, holds_slot), UPDATE (job, holds_slot)
    ON public.fulfilment_jobs TO "{app}";
GRANT SELECT, INSERT ON public.fulfilment_job_requests, public.track_request_notices TO "{app}";
GRANT SELECT, INSERT, DELETE, UPDATE (holder, expires_at) ON public.fulfilment_run_locks TO "{app}";
GRANT SELECT ON public.plan_features TO "{app}";
{staging}COMMIT;"""


def main(argv, env):
    try:
        stage, *action = argv
        if action not in ([], ["reverse"]) or (action and stage != "staging"):
            raise ValueError("Only staging's own rights can be reversed")
        url = normalize_url(env["REQUEST_FULFILMENT_MIGRATOR_URL"], TARGETS[stage][0])
        child = connection_env(url)
        if child["PGHOST"] != env["REQUEST_FULFILMENT_DB_HOST"]:
            raise ValueError("Migrator host differs from the protected database host")
        oid, runtime = env["REQUEST_FULFILMENT_DB_OID"], env["REQUEST_FULFILMENT_RUNTIME_LOGIN"]
        imports = env.get("REQUEST_FULFILMENT_IMPORTS", "")
        sql = reverse(oid, runtime, env.get("REQUEST_FULFILMENT_HELD_BEFORE", "")) if action else grants(
            stage, oid, runtime, imports)
        held = re.findall(r"^held: (\S+)$", psql(child, sql), re.M)
        if stage == "staging" and len(held) != 1:
            raise ValueError("The staging step must report the rights held exactly once")
    except Exception:
        print("Request fulfilment grants refused. Reconcile before retrying.", file=sys.stderr)
        return 1
    if action:
        print(f"Staging rights this step added are reversed; the logins now hold {held[0]}.")
        return 0
    print(f"Request fulfilment database grants applied; new imports {'on' if imports == 'true' else 'withdrawn'}.")
    if stage == "staging":
        print(f"Staging rights already held before this run: {held[0]}. To reverse this run, run this step as "
              f"'staging reverse' with REQUEST_FULFILMENT_HELD_BEFORE={held[0]}.")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:], os.environ))
