"""Seed the ownerless music scope, or add published tracks to one bot invite.

Admission is add-only: no phase here withdraws, deletes or expires loaded music.
"""

import json
import os
from pathlib import Path
import re
import sys
import time
from uuid import UUID

from apply_migration import ApplyError, psql, quote_literal
from database_bootstrap_snapshot import unique_fields
from production_migrate import DATABASE, ledger_prefix, successor_target
from staging_api_schema_gate import CategorizedFailure, GateError
from staging_apply import StagingApplyError


TONES = {
    "tone-a.flac": "c935d3368a1f2f22ca87b8ccfa6b9facae070e6e07be1e16abff513835a5f259",
    "tone-b.flac": "282e10c51971566914e576c6f562ab02226186bad3a591174ec1d4f35f732f37",
}


def pin(value):
    if not isinstance(value, str) or str(UUID(value)) != value or UUID(value).version != 4:
        raise ValueError("Invalid storage identity")
    return value


def account(value):
    if not isinstance(value, str) or not re.fullmatch(r"[a-zA-Z0-9_-]{1,128}", value):
        raise ValueError("Invalid account identity")
    return quote_literal(value)


def render_scope(environment, library):
    return f"""
    INSERT INTO public.storage_library_namespaces (id, environment_id, owner_id)
    VALUES ('{library}', '{environment}', NULL)
    ON CONFLICT (id) DO NOTHING;
    IF NOT EXISTS (
        SELECT FROM public.storage_library_namespaces
        WHERE (id, environment_id) = ('{library}', '{environment}') AND owner_id IS NULL
    ) THEN
        RAISE EXCEPTION 'Pinned ownerless music scope unavailable';
    END IF;"""


def render_admissions(root, env, environment, library, deadline, now):
    raw = env["PRODUCTION_MUSIC_P1_ADMISSION"]
    if len(raw) > 8192:
        raise ValueError("Fixture admission is too large")
    plan = json.loads(raw, object_pairs_hook=unique_fields)
    if not isinstance(plan, dict) or plan.get("issuer") == plan.get("recipient") or set(plan) not in (
            {"issuer", "recipient", "invite_id", "tracks"}, {"issuer", "recipient", "invite_id", "library_tracks"}):
        raise ValueError("Fixture admission fields refused")
    issuer, recipient = account(plan["issuer"]), account(plan["recipient"])
    invite = plan["invite_id"]
    if type(invite) is not int or not 1 <= invite < 2**63 or (
            "tracks" in plan and (not isinstance(plan["tracks"], dict) or set(plan["tracks"]) != TONES.keys())):
        raise ValueError("Fixture invite or tracks refused")
    raw_cohort = env["PRODUCTION_PRIVATE_LISTENING_COHORT"]
    if len(raw_cohort.encode()) > 1024:
        raise ValueError("Fixture cohort is too large")
    cohort = json.loads(raw_cohort, object_pairs_hook=unique_fields)
    if not isinstance(cohort, dict) or set(cohort) != {"owner_user_id", "invite_ids", "expires_at", "library_scope"}:
        raise ValueError("Invalid fixture cohort fields")
    allowed_invites, expires_at = cohort["invite_ids"], cohort["expires_at"]
    if (
        cohort["owner_user_id"] != plan["issuer"]
        or cohort["library_scope"] != {"environment_id": environment, "library_id": library}
        or not isinstance(allowed_invites, list)
        or not 1 <= len(allowed_invites) <= 8
        or any(type(value) is not int or not 1 <= value < 2**63 for value in allowed_invites)
        or invite not in allowed_invites
        or type(expires_at) is not int or not now < expires_at < 2**63
    ):
        raise ValueError("Protected listening cohort does not admit the fixture recipient")
    deadline = min(deadline, expires_at)
    config = pin(env["PRIVATE_PLAYBACK_PRODUCTION_S3_CONFIGURATION"])
    root_version = pin(env["PRIVATE_PLAYBACK_PRODUCTION_ROOT_VERSION"])
    admission_sql = (root / "workers/api/src/private_library_admit.sql").read_text()
    if "library_tracks" in plan:
        checks = render_library(plan["library_tracks"], admission_sql, issuer, recipient, invite,
                                environment, library, config, root_version, deadline)
        return wrap_admissions(recipient, "\n".join(checks)), deadline
    checks = []
    tracks = set()
    for name, digest in TONES.items():
        entry = plan["tracks"][name]
        if set(entry) != {"track", "recording", "object", "media_version"}:
            raise ValueError("Fixture track fields refused")
        track, recording, obj = (pin(entry[key]) for key in ("track", "recording", "object"))
        tracks.add(track)
        media_version = entry["media_version"]
        if (not isinstance(media_version, str) or not re.fullmatch(r"[!-~]{1,1024}", media_version)
                or media_version == "null" or "," in media_version):
            raise ValueError("Invalid provider version")
        version = f"convert_from(decode('{media_version.encode('ascii').hex()}', 'hex'), 'UTF8')"
        checks.append(f"""
    IF NOT EXISTS (
        SELECT FROM public.catalogue_s3_sources s
        JOIN public.ingest_jobs j ON (j.id, j.accepted_seq) = (s.source_job_id, s.accepted_seq)
        JOIN public.tracks t ON t.id = s.track_id
        JOIN public.storage_validated_digest_winners w USING (object_id)
        JOIN public.storage_validated_digest_references r
          ON (r.environment_id, r.library_id, r.reference_id, r.object_id) =
             (w.environment_id, w.library_id, s.track_id, s.object_id)
        JOIN public.storage_object_intents i ON i.object_id = w.object_id
        JOIN public.storage_s3_locator_intents l
          ON (l.object_id, l.root_version_id) = (w.object_id, w.root_version_id)
        JOIN public.storage_digest_map_intents m ON m.object_id = w.object_id
        JOIN public.storage_digest_inventory_intents inventory ON inventory.map_id = m.map_id
        WHERE s.track_id = '{track}' AND t.mbid = '{recording}' AND s.object_id = '{obj}'
          AND j.id = 'music-p1-{recording}' AND j.user_id = {issuer} AND j.status = 'done'
          AND (w.environment_id, w.library_id) = ('{environment}', '{library}')
          AND i.provider_configuration_version_id = '{config}' AND w.root_version_id = '{root_version}'
          AND l.s3_bucket = 'nntune-prod' AND l.s3_version_id = {version}
          AND inventory.media_version = l.s3_version_id AND w.plaintext_sha256 = decode('{digest}', 'hex')
        FOR SHARE OF s, j, t, w
    ) THEN
        RAISE EXCEPTION 'Pinned music fixture publication unavailable';
    END IF;
    EXECUTE $admit${admission_sql}$admit$ INTO admitted USING
        {recipient}, {issuer}, {invite}::bigint, '{track}', 'music-p1-{recording}',
        '{environment}', '{library}', decode('{digest}', 'hex'), {deadline}::bigint;
    IF admitted IS DISTINCT FROM true THEN
        RAISE EXCEPTION 'Pinned music fixture admission refused';
    END IF;""")
    if len(tracks) != len(TONES):
        raise ValueError("Two distinct fixture tracks are required")
    return wrap_admissions(recipient, "\n".join(checks)), deadline


def render_library(tracks, admission_sql, issuer, recipient, invite, environment, library, config, root_version, deadline):
    """Admit already-published library tracks, found by catalogue track id, to one invite."""
    if (not isinstance(tracks, list) or not 1 <= len(tracks) <= 64
            or any(not isinstance(track, str) for track in tracks) or len(set(tracks)) != len(tracks)):
        raise ValueError("Library tracks refused")
    checks = []
    for track in tracks:
        if str(UUID(track)) != track:
            raise ValueError("Invalid catalogue track identity")
        checks.append(f"""
    BEGIN
    SELECT s.source_job_id, w.plaintext_sha256 INTO STRICT job, digest
    FROM public.catalogue_s3_sources s
    JOIN public.ingest_jobs j ON (j.id, j.accepted_seq) = (s.source_job_id, s.accepted_seq)
    JOIN public.tracks t ON t.id = s.track_id
    JOIN public.storage_validated_digest_winners w USING (object_id)
    JOIN public.storage_validated_digest_references r
      ON (r.environment_id, r.library_id, r.reference_id, r.object_id) =
         (w.environment_id, w.library_id, s.track_id, s.object_id)
    JOIN public.storage_object_intents i ON i.object_id = w.object_id
    JOIN public.storage_s3_locator_intents l
      ON (l.object_id, l.root_version_id) = (w.object_id, w.root_version_id)
    JOIN public.storage_digest_map_intents m ON m.object_id = w.object_id
    JOIN public.storage_digest_inventory_intents inventory ON inventory.map_id = m.map_id
    WHERE s.track_id = '{track}' AND t.mbid IS NOT NULL
      AND j.user_id = {issuer} AND j.status = 'done'
      AND (w.environment_id, w.library_id) = ('{environment}', '{library}')
      AND i.provider_configuration_version_id = '{config}' AND w.root_version_id = '{root_version}'
      AND l.s3_bucket = 'nntune-prod' AND inventory.media_version = l.s3_version_id
    FOR SHARE OF s, j, t, w;
    EXCEPTION WHEN NO_DATA_FOUND THEN
        RAISE EXCEPTION 'Published library track unavailable';
    END;
    EXECUTE $admit${admission_sql}$admit$ INTO admitted USING
        {recipient}, {issuer}, {invite}::bigint, '{track}', job,
        '{environment}', '{library}', digest, {deadline}::bigint;
    IF admitted IS DISTINCT FROM true THEN
        RAISE EXCEPTION 'Published library track admission refused';
    END IF;""")
    return checks


def wrap_admissions(recipient, statements):
    return f"""
    IF NOT EXISTS (
        SELECT FROM public.users WHERE id = {recipient} AND role = 'member'
        AND deleting_at IS NULL FOR SHARE
    ) THEN
        RAISE EXCEPTION 'Pinned bot account unavailable';
    END IF;
    {statements}
    INSERT INTO public.service_accounts (user_id, max_concurrent_streams, created_at)
    VALUES ({recipient}, 3, floor(extract(epoch FROM statement_timestamp()))::bigint)
    ON CONFLICT (user_id) DO NOTHING;
    IF NOT EXISTS (
        SELECT FROM public.service_accounts
        WHERE user_id = {recipient} AND max_concurrent_streams = 3 FOR SHARE
    ) THEN
        RAISE EXCEPTION 'Existing service plan differs';
    END IF;"""


def apply(root, env, *, now=time.time, query=psql):
    phase = env["PHASE"]
    _, receipt, _, connection, deadline = successor_target(env, now, query, root=root)
    if receipt.get("phase") != phase:
        raise ValueError("Database admission is not for this music fixture phase")
    ledger_prefix(root, connection, query, complete=True)
    environment = pin(env["PRIVATE_PLAYBACK_PRODUCTION_ENVIRONMENT"])
    library = pin(env["PRIVATE_PLAYBACK_PRODUCTION_LIBRARY"])
    if phase == "music-fixture-scope":
        if env.get("PRODUCTION_MUSIC_P1_ADMISSION"):
            raise ValueError("Fixture admission secret must be absent during scope setup")
        mutation = render_scope(environment, library)
    elif phase == "music-fixture-admit":
        mutation, deadline = render_admissions(root, env, environment, library, deadline, int(now()))
    else:
        raise ValueError("Unknown fixture phase")
    database_oid = int(env["PRODUCTION_DATABASE_OID"])
    query(connection, f"""
        BEGIN;
        SET LOCAL statement_timeout = '10s';
        SET LOCAL lock_timeout = '3s';
        DO $music_p1$
        DECLARE
            admitted boolean;
            job text;
            digest bytea;
        BEGIN
            IF current_database() <> '{DATABASE}'
               OR NOT EXISTS (SELECT FROM pg_database WHERE datname = current_database() AND oid = {database_oid})
               OR extract(epoch FROM clock_timestamp()) >= {deadline}
               OR to_regclass('public.private_library_admissions') IS NULL THEN
                RAISE EXCEPTION 'Protected music fixture target refused';
            END IF;
            PERFORM pg_advisory_xact_lock(7271901);
            {mutation}
            IF extract(epoch FROM clock_timestamp()) >= {deadline} THEN
                RAISE EXCEPTION 'Protected music fixture window ended';
            END IF;
        END
        $music_p1$;
        COMMIT;
        """)


if __name__ == "__main__":
    try:
        apply(Path(__file__).resolve().parents[2], os.environ)
    except (ApplyError, StagingApplyError, GateError, CategorizedFailure, OSError, TypeError, ValueError, KeyError):
        sys.exit("Production music fixture phase refused. Reconcile the protected database and exact fixture pins.")
    print("Protected music fixture database phase completed.")
