"""Compose the protected, opt-in programmatic ingest schema and grants."""

import hashlib
from pathlib import Path

import apply_migration as migrator
from staging_trial_ambient_acl import DATABASE_OID as ISOLATED_DATABASE_OID
from staging_trial_schema import BASELINE, read_source

SOURCES = (
    ".github/scripts/staging_programmatic_ingest_schema.py",
    "workers/api/src/ingest_session_part_schema.sql",
    "workers/api/src/ingest_session_completion_schema.sql",
    "scripts/programmatic_ingest_grants.sql",
)
TABLE = "public.ingest_session_completion_claims"


def compose(trusted_root, data_root, *, database):
    trusted, data = Path(trusted_root).resolve(), Path(data_root).resolve()
    sources = [read_source(trusted, name) for name in SOURCES]
    if [read_source(data, name) for name in SOURCES] != sources:
        raise migrator.ApplyError("pinned programmatic ingest schema differs from protected main")
    digest = hashlib.sha256(b"".join(hashlib.sha256(part).digest() for part in sources)).hexdigest()
    baseline = next((entry for entry in migrator.load_manifest(trusted / "migrations/manifest.toml")
                     if entry["file"] == BASELINE and entry["target"] == "app"), None)
    if baseline is None:
        raise migrator.ApplyError("programmatic ingest app baseline is missing")
    body = "\n".join(migrator.transaction_body(part.decode("utf-8")) for part in sources[1:])
    return f"""BEGIN;
{migrator.database_guard_sql(database)}
SELECT pg_catalog.pg_advisory_xact_lock({migrator.ADVISORY_LOCK_KEY});
DO $overlay$
DECLARE
    reader constant text := 'nntune_ingest_session_auth';
    writer constant text := 'nntune_ingest_session_writer';
BEGIN
    IF NOT EXISTS (SELECT FROM pg_catalog.pg_database
                   WHERE datname = pg_catalog.current_database() AND oid = {ISOLATED_DATABASE_OID}) THEN
        RAISE EXCEPTION '{migrator.WRONG_DATABASE}';
    END IF;
    IF NOT EXISTS (SELECT FROM public.schema_migrations
                   WHERE file = '{BASELINE}' AND sha256 = '{baseline['sha256']}') THEN
        RAISE EXCEPTION '{migrator.MISSING_PRIOR}';
    END IF;
    IF (SELECT count(*) FROM pg_catalog.pg_roles WHERE rolname IN (reader, writer)
          AND rolcanlogin AND NOT (rolinherit OR rolsuper OR rolcreaterole OR rolcreatedb
                                  OR rolreplication OR rolbypassrls)) <> 2
       OR pg_catalog.has_schema_privilege(reader, 'public', 'CREATE')
       OR pg_catalog.has_schema_privilege(writer, 'public', 'CREATE')
       OR NOT pg_catalog.has_schema_privilege(reader, 'public', 'USAGE')
       OR NOT pg_catalog.has_schema_privilege(writer, 'public', 'USAGE')
       OR EXISTS (SELECT FROM pg_catalog.pg_auth_members AS membership
                  JOIN pg_catalog.pg_roles AS login ON membership.member = login.oid
                  WHERE login.rolname IN (reader, writer)) THEN
        RAISE EXCEPTION 'programmatic roles require non-escalating dedicated staging logins';
    END IF;
    IF pg_catalog.to_regclass('public.ingest_session_part_checksums') IS NOT NULL
       AND pg_catalog.obj_description(pg_catalog.to_regclass('{TABLE}'), 'pg_class')
           = 'programmatic-ingest {digest}' THEN
        RAISE EXCEPTION '{migrator.ALREADY_SAME}';
    END IF;
    IF pg_catalog.to_regclass('{TABLE}') IS NOT NULL
       OR pg_catalog.to_regclass('public.ingest_session_part_checksums') IS NOT NULL THEN
        RAISE EXCEPTION 'programmatic schema exists without a matching receipt';
    END IF;
END
$overlay$;
{body}
COMMENT ON TABLE {TABLE} IS 'programmatic-ingest {digest}';
COMMIT;
""", digest
