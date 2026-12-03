"""Grant and audit the temporary stock trial application's SQL privileges."""

import argparse
import re
from pathlib import Path

from apply_migration import ADVISORY_LOCK_KEY
from staging_trial_isolated import APP_ROLE, selfhost_target_config
from staging_trial_role_acl import ROUTINES, audit, change, identities, isolated_extensions, require
from staging_trial_role_lifecycle import baseline, target
from staging_trial_role_preflight import DATABASE
from staging_trial_selfhost import CONTROL, VERSION

BOOTSTRAP = "nntune_trial_bootstrap"

# Signup, step-up, QA synthetic sessions and admin invite issuance.
# UPDATE on invite_windows.id admits the invite claim's row lock.
AUTH = {
    "users": {
        "SELECT": "id email created_at deleting_at role invite_code_hash legacy_vault_established",
        "INSERT": "id email created_at",
        "UPDATE": "invited_by invite_code_hash",
        "DELETE": "",
    },
    "webauthn_credentials": {
        "SELECT INSERT": "cred_id user_id public_key sign_count registered_at",
        "UPDATE": "sign_count",
    },
    "auth_challenges": {
        "SELECT INSERT": "id user_id rp_id origin expires_at consumed purpose",
        "UPDATE": "consumed",
        "DELETE": "",
    },
    "magic_link_tokens": {
        "SELECT INSERT": "token_hash user_id email issued_at expires_at used",
        "UPDATE": "used",
        "DELETE": "",
    },
    "sessions": {
        "SELECT": "id user_id created_at expires_at rotation_counter revoked refresh_retry_hash refresh_issued_at refresh_claimed_at",
        "INSERT": "id user_id created_at expires_at rotation_counter revoked",
        "UPDATE": "expires_at rotation_counter revoked refresh_retry_hash refresh_issued_at refresh_claimed_at",
    },
    "qa_issued_codes": {"SELECT INSERT": "email token issued_at", "UPDATE": "token issued_at"},
    "auth_rate_limit_slots": {
        "SELECT INSERT": "scope_key action slot expires_at", "UPDATE": "expires_at", "DELETE": "",
    },
    "invite_codes": {
        "SELECT": "id code_hash used created_at issued_by kind email expires_at redeemed_by redeemed_at revoked_at revoked_by window_id expiry_observed_at",
        "INSERT": "code_hash used created_at issued_by kind email expires_at",
        "UPDATE": "used redeemed_by redeemed_at revoked_at revoked_by expiry_observed_at",
    },
    "invite_windows": {"SELECT": "id starts_at ends_at", "UPDATE": "id"},
    "audit_log": {"INSERT": "user_id action ok source_ip at subject_user_id details", "SELECT": "at"},
}

# Private Library and media relay lookups, including the settlement metadata query.
READ = {
    "app_settings": "key value",
    "library": "job_id release_mbid recording_mbids user_id idempotency_key",
    "private_library_admissions": "invite_id recipient_id track_id accepted_seq object_id",
    "catalogue_s3_sources": "track_id accepted_seq object_id",
    "tracks": "id mbid release_id title duration_ms track_no medium_no",
    "track_media": "track_id user_id bitrate verified_at content_hash",
    "cache_objects": "content_hash byte_size",
    # The invoker lock routine selects the complete winner row.
    "storage_validated_digest_winners": "object_id environment_id library_id root_version_id plaintext_sha256 plaintext_bytes quarantined deleting_at retain_until read_until upload_until delete_until",
    "storage_validated_digest_references": "environment_id library_id reference_id object_id",
    "storage_library_namespaces": "id environment_id owner_id",
    "storage_object_intents": "object_id generation_id provider_configuration_version_id environment_id library_id plaintext_bytes header_tag",
    "storage_object_envelope_intents": "object_id root_version_id wrapped_record",
    "storage_s3_locator_intents": "object_id root_version_id s3_key s3_bucket s3_version_id",
    "storage_digest_map_intents": "object_id map_id",
    "storage_digest_inventory_intents": "map_id media_version page_versions",
    "storage_digest_map_page_intents": "map_id page_index expected_hash",
    "schema_migrations": "file sha256",
}

PLAYBACK = {
    "playback_leases": {
        "SELECT INSERT": "user_id session_id track_id play_id epoch expires_at updated_at continuation_deadline continuation_epoch",
        "SELECT": "browser_receipt",
        "UPDATE": "session_id track_id play_id epoch expires_at updated_at continuation_deadline continuation_epoch browser_receipt",
    },
    # Lease slots 1 and up for plans with more than one concurrent stream.
    "playback_lease_slots": {
        "SELECT INSERT": "user_id slot session_id track_id play_id epoch expires_at updated_at continuation_deadline",
        "UPDATE": "session_id track_id play_id epoch expires_at updated_at continuation_deadline",
    },
    "private_plays": {"SELECT": "user_id play_key", "INSERT": "user_id play_key marked_at"},
    "private_sessions": {
        "SELECT INSERT": "user_id session_id expires_at", "UPDATE": "expires_at", "DELETE": "",
    },
    "stream_play_ledger": {
        "SELECT": "idempotency_key user_id track_id period_month stream_seconds bytes_served recorded_at file_bytes duration_ms",
        "INSERT": "idempotency_key user_id track_id period_month stream_seconds bytes_served recorded_at file_bytes duration_ms",
        "UPDATE": "stream_seconds bytes_served file_bytes duration_ms",
    },
}

# Subsonic credential mint, list and revoke, and /rest verification and stream
# access (workers/api/src/subsonic_pg.rs, private_library.rs). No code deletes.
# The api_role_grants Postgres test proves every column below is required.
SUBSONIC = {
    "subsonic_credentials": {
        "SELECT": "id user_id label subsonic_username scope auth_mode api_key_hmac pepper_version "
                  "token_secret_encrypted token_envelope_version token_payload_format token_kek_version "
                  "token_dek_wrapped_nonce token_dek_wrapped token_payload_nonce created_at last_used_at "
                  "revoked_at attempt_window attempt_count",
        "INSERT": "id user_id label subsonic_username scope auth_mode api_key_hmac pepper_version "
                  "token_secret_encrypted token_envelope_version token_payload_format token_kek_version "
                  "token_dek_wrapped_nonce token_dek_wrapped token_payload_nonce created_at",
        "UPDATE": "last_used_at pepper_version api_key_hmac attempt_count attempt_window revoked_at",
    },
}


def app_entries(app):
    entries = [(*app, "DATABASE", DATABASE, "CONNECT", ""), (*app, "SCHEMA", "public", "USAGE", "")]
    for table, clauses in (AUTH | PLAYBACK | SUBSONIC | {name: {"SELECT": cols} for name, cols in READ.items()}).items():
        entries.extend((*app, "TABLE", f"public.{table}", privilege, cols)
                       for privileges, cols in clauses.items() for privilege in privileges.split())
    entries.extend((*app, "SEQUENCE", f"public.{table}_id_seq", "USAGE", "")
                   for table in ("audit_log", "stream_play_ledger"))
    # Row locking requires UPDATE on a column of the reference. Its foreign
    # key fixes environment_id to the immutable object and namespace.
    lock_winner, _ = ROUTINES
    entries.extend([
        (*app, "FUNCTION", lock_winner, "EXECUTE", ""),
        (*app, "TABLE", "public.storage_validated_digest_references", "UPDATE", "environment_id"),
        (*app, "TABLE", "public.storage_validated_digest_winners", "UPDATE", "read_until"),
    ])
    return entries


def ci_grants_sql(role):
    """The same object grants for a disposable CI role; CONNECT is per database."""
    return change([e for e in app_entries((role, 0)) if e[2] != "DATABASE"], "GRANT") + "\n"


def app_acl_sql(pins, *, install):
    app_oid = pins["role_oids"]["app"]
    app = (APP_ROLE, app_oid)
    entries = app_entries(app)

    mode = "WRITE" if install else "ONLY"
    sql = f"BEGIN READ {mode};\nSET LOCAL search_path = pg_catalog;\nSET LOCAL statement_timeout = '15s';\n"
    sql += target(pins, BOOTSTRAP, False)
    sql += require(f"({CONTROL}) = {pins['system_identifier']} AND current_setting('server_version_num')::int = {VERSION}")
    sql += baseline() + isolated_extensions()
    sql += f"SELECT pg_advisory_xact_lock({ADVISORY_LOCK_KEY});\n"
    sql += identities({"app": app, "issuer_oid": 0}, keys=("app",))
    # The signup reaper needs table-level DELETE on users. This ACL only
    # belongs on the dedicated synthetic target, including on retries.
    sql += require("NOT EXISTS (SELECT FROM public.users WHERE email IS NULL OR email !~* '@example[.]test$')")
    if install:
        sql += audit(entries, exact=False, include_closed=True)
        sql += change(entries, "GRANT") + "\n"
    return sql + audit(entries, exact=True, include_closed=True) + "COMMIT;\n"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pins", type=Path, nargs="?")
    parser.add_argument("--install", action="store_true")
    parser.add_argument("--ci-grants", metavar="ROLE", help="print the grants for a disposable CI role")
    args = parser.parse_args()
    if args.ci_grants:
        if args.pins or args.install or not re.fullmatch(r"nntune_ci_[a-z0-9_]{1,40}", args.ci_grants):
            parser.error("--ci-grants takes only an nntune_ci_ role")
        print(ci_grants_sql(args.ci_grants), end="")
        raise SystemExit(0)
    if not args.pins:
        parser.error("pins are required")
    pins = selfhost_target_config(args.pins.read_text(encoding="utf-8"))
    print(app_acl_sql(pins, install=args.install), end="")
