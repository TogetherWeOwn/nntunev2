import hashlib
import re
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
STAGING_DATABASE = "nntunev2_staging"
PRODUCTION_DATABASE = "nntunev2_production"
# Roles are cluster-wide, so production keeps its own dedicated logins.
ROLE = re.compile(r"\bnntune_ingest_session_(?:auth|writer)\b")
# Receipts of the earlier staged bundles, whose SQL is this schema without the part etag; they upgrade in place.
PRE_ETAG = ("60f60adad09d012026589a5ba7478c94be9a38b8b233fc7a9f399c5feaf72b1d",
            "9a4e234d111a1c1572ca0943cc07fb422a2af6e04ffd1cf5e6d3ddcfac46bf0c",
            "fd8efa3f609f452ce3f0641261992a599ba2d05411995e4f2a7d6bb215334954")
ETAG = ('ALTER TABLE public.ingest_session_part_checksums ADD COLUMN etag TEXT COLLATE "C" '
        "CHECK (octet_length(etag) BETWEEN 1 AND 1024)")


def compose(trusted_root, data_root, *, database, production_oid=None):
    if database == PRODUCTION_DATABASE:
        if type(production_oid) is not int or not 0 < production_oid < 2**32:
            raise migrator.ApplyError("production programmatic ingest needs the pinned database OID")
        database_oid, suffix = production_oid, "_production"
    elif production_oid is None:
        database_oid, suffix = ISOLATED_DATABASE_OID, ""
    else:
        raise migrator.ApplyError("a production database OID needs the production database")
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
    body = ROLE.sub(lambda role: role.group(0) + suffix, body)
    return f"""BEGIN;
{migrator.database_guard_sql(database)}
SELECT pg_catalog.pg_advisory_xact_lock({migrator.ADVISORY_LOCK_KEY});
DO $overlay$
DECLARE
    reader constant text := 'nntune_ingest_session_auth{suffix}';
    writer constant text := 'nntune_ingest_session_writer{suffix}';
BEGIN
    IF NOT EXISTS (SELECT FROM pg_catalog.pg_database
                   WHERE datname = pg_catalog.current_database() AND oid = {database_oid}) THEN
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
        RAISE EXCEPTION 'programmatic roles require non-escalating dedicated logins';
    END IF;
    IF pg_catalog.to_regclass('public.ingest_session_part_checksums') IS NOT NULL
       AND pg_catalog.obj_description(pg_catalog.to_regclass('{TABLE}'), 'pg_class')
           = 'programmatic-ingest {digest}' THEN
        RAISE EXCEPTION '{migrator.ALREADY_SAME}';
    END IF;
    IF pg_catalog.to_regclass('{TABLE}') IS NULL
       AND pg_catalog.to_regclass('public.ingest_session_part_checksums') IS NULL THEN
        EXECUTE $programmatic_bundle${body}$programmatic_bundle$;
    ELSIF pg_catalog.obj_description(pg_catalog.to_regclass('{TABLE}'), 'pg_class')
              IN ({", ".join(f"'programmatic-ingest {receipt}'" for receipt in PRE_ETAG)}) THEN
        -- App migration 0109 adds the same column where it runs first.
        IF NOT EXISTS (SELECT FROM pg_catalog.pg_attribute
                       WHERE attrelid = 'public.ingest_session_part_checksums'::regclass
                         AND attname = 'etag' AND NOT attisdropped) THEN
            EXECUTE '{ETAG}';
        END IF;
        EXECUTE pg_catalog.format('GRANT UPDATE (etag) ON public.ingest_session_part_checksums TO %I', writer);
    ELSE
        RAISE EXCEPTION 'programmatic schema exists without a matching receipt';
    END IF;
END
$overlay$;
COMMENT ON TABLE {TABLE} IS 'programmatic-ingest {digest}';
COMMIT;
""", digest
