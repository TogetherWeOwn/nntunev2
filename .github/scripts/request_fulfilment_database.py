"""Install the request queue and publication ACLs in a protected database phase."""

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


def grants(stage, oid, runtime_login):
    database, writer = TARGETS[stage]
    opposite_db, opposite_writer = TARGETS["staging" if stage == "production" else "production"]
    app = runtime_login.partition(".")[0]
    if not re.fullmatch(r"[a-z][a-z0-9_]{0,62}", app) or app in ("postgres", "public", writer, opposite_writer):
        raise ValueError("Invalid app runtime role")
    if not re.fullmatch(r"[1-9][0-9]{0,9}", oid) or int(oid) >= 2**32:
        raise ValueError("Invalid database OID")
    base = (ROOT / "scripts/programmatic_ingest_grants.sql").read_text()
    base = re.sub(r"--[^\n]*", "", base)
    upload = ";\n".join(part.strip().replace("nntune_ingest_session_writer", writer)
                         for part in base.split(";") if part.strip().endswith("TO nntune_ingest_session_writer"))
    if not upload:
        raise ValueError("Missing canonical programmatic writer grants")
    publication = (ROOT / "scripts/request_fulfilment_grants.sql").read_text().replace("__FULFILMENT_ROLE__", writer)
    return f"""BEGIN;
SET LOCAL search_path = pg_catalog;
SET LOCAL lock_timeout = '5s';
DO $target$
BEGIN
    IF NOT EXISTS (SELECT FROM pg_database WHERE datname = current_database()
                   AND datname = '{database}' AND oid = {oid})
       OR NOT EXISTS (SELECT FROM pg_roles WHERE rolname = '{writer}' AND rolcanlogin
                      AND NOT (rolsuper OR rolinherit OR rolcreaterole OR rolcreatedb
                               OR rolreplication OR rolbypassrls) AND rolconnlimit = 6)
       OR EXISTS (SELECT FROM pg_auth_members WHERE member = '{writer}'::regrole)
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
GRANT CONNECT ON DATABASE "{database}" TO "{writer}";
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
COMMIT;"""


def main(argv, env):
    try:
        stage, = argv
        url = normalize_url(env["REQUEST_FULFILMENT_MIGRATOR_URL"], TARGETS[stage][0])
        child = connection_env(url)
        if child["PGHOST"] != env["REQUEST_FULFILMENT_DB_HOST"]:
            raise ValueError("Migrator host differs from the protected database host")
        psql(child, grants(stage, env["REQUEST_FULFILMENT_DB_OID"], env["REQUEST_FULFILMENT_RUNTIME_LOGIN"]))
    except Exception:
        print("Request fulfilment grants refused. Reconcile before retrying.", file=sys.stderr)
        return 1
    print("Request fulfilment database grants applied.")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:], os.environ))
