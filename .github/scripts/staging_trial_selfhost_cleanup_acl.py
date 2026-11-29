"""Grant and audit the isolated stock fixture cleanup login."""

import argparse
from pathlib import Path

from apply_migration import ADVISORY_LOCK_KEY
from staging_trial_isolated import CLEANUP_ROLE, selfhost_target_config
from staging_trial_role_acl import ROUTINES, audit, change, identities, isolated_extensions, require
from staging_trial_role_lifecycle import baseline, target
from staging_trial_role_preflight import DATABASE, oid
from staging_trial_selfhost import CONTROL, VERSION
from staging_trial_selfhost_app_acl import BOOTSTRAP

READ = {
    "storage_validated_digest_winners": (
        "object_id environment_id library_id plaintext_bytes plaintext_sha256 root_version_id "
        "quarantined retain_until read_until upload_until delete_until deleting_at"
    ),
    "storage_object_intents": "object_id generation_id provider_configuration_version_id",
    "storage_s3_locator_intents": "object_id root_version_id s3_bucket s3_key s3_version_id",
    "storage_digest_map_intents": "object_id map_id",
    "storage_digest_inventory_intents": "map_id media_version page_versions",
    "ingest_session_reservations": (
        "id library_id principal_id idempotency_key terminal_reason completed_map_id multipart_object_id multipart_bucket"
    ),
    "invite_codes": "id kind issued_by email used redeemed_by",
    "ingest_jobs": "id user_id status accepted_seq",
    "catalogue_s3_sources": "track_id source_job_id accepted_seq object_id",
    "storage_library_namespaces": "id environment_id owner_id",
    "private_library_admissions": "invite_id recipient_id track_id accepted_seq object_id",
    "storage_validated_digest_references": "environment_id library_id reference_id object_id",
}
ADMIT_DELETE = "public.admit_storage_digest_delete(uuid,uuid,bytea,bigint,uuid,uuid,uuid)"
LOCK_WINNER, _ = ROUTINES


def cleanup_acl_sql(pins, cleanup_oid, *, install):
    if not oid(cleanup_oid) or cleanup_oid in pins["role_oids"].values():
        raise ValueError("invalid stock cleanup role pin")
    cleanup = (CLEANUP_ROLE, cleanup_oid)
    entries = [(*cleanup, "DATABASE", DATABASE, "CONNECT", ""), (*cleanup, "SCHEMA", "public", "USAGE", "")]
    entries.extend((*cleanup, "TABLE", f"public.{table}", "SELECT", columns) for table, columns in READ.items())
    entries.extend((*cleanup, "TABLE", f"public.{table}", "DELETE", "") for table in (
        "catalogue_s3_sources", "private_library_admissions", "storage_validated_digest_references",
    ))
    entries.extend([
        # The source lookup locks the row before it checks for other links.
        (*cleanup, "TABLE", "public.catalogue_s3_sources", "UPDATE", "accepted_seq"),
        (*cleanup, "TABLE", "public.storage_validated_digest_winners", "UPDATE", "deleting_at"),
        (*cleanup, "FUNCTION", LOCK_WINNER, "EXECUTE", ""),
        (*cleanup, "FUNCTION", ADMIT_DELETE, "EXECUTE", ""),
    ])
    mode = "WRITE" if install else "ONLY"
    sql = f"BEGIN READ {mode};\nSET LOCAL search_path = pg_catalog;\nSET LOCAL statement_timeout = '15s';\n"
    sql += target(pins, BOOTSTRAP, False)
    sql += require(f"({CONTROL}) = {pins['system_identifier']} AND current_setting('server_version_num')::int = {VERSION}")
    sql += f"SELECT pg_advisory_xact_lock({ADVISORY_LOCK_KEY});\n" + baseline() + isolated_extensions()
    sql += identities({"cleanup": cleanup, "issuer_oid": 0}, keys=("cleanup",))
    sql += require("NOT EXISTS (SELECT FROM public.users WHERE email IS NULL OR email !~* '@example[.]test$')")
    sql += require(f"SELECT NOT prosecdef AND prokind = 'f' AND proconfig = ARRAY['search_path=pg_catalog, public'] "
                   f"FROM pg_proc WHERE oid = '{ADMIT_DELETE}'::regprocedure")
    if install:
        sql += audit(entries, exact=False, include_closed=True)
        sql += change(entries, "GRANT") + "\n"
    return sql + audit(entries, exact=True, include_closed=True) + "COMMIT;\n"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pins", type=Path)
    parser.add_argument("cleanup_role_oid", type=int)
    parser.add_argument("--install", action="store_true")
    args = parser.parse_args()
    pins = selfhost_target_config(args.pins.read_text(encoding="utf-8"))
    print(cleanup_acl_sql(pins, args.cleanup_role_oid, install=args.install), end="")
