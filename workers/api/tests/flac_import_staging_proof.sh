#!/usr/bin/env bash
# Prove staged files protect their objects without publishing partial tracks.
# Exercise the release transaction and isolated cleanup with simulated placements and uploads.
# shellcheck disable=SC2016 # Dollar parameters in single quotes are SQL's.
set -euo pipefail

: "${DATABASE_URL:?DATABASE_URL (disposable Postgres) is required}"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
fixture="$root/workers/api/tests/fixtures/flac_import_fixture.sql"
identity=$(printf '%s\n' "$root"/migrations/*_flac_import_identity.sql)
staging=$(printf '%s\n' "$root"/migrations/*_flac_import_staging.sql)
rollback="$root/workers/api/tests/fixtures/flac_import_staging_rollback.sql"
# The grants and the migrations' runtime grants are named for production.
db=nntunev2_production
writer=nntune_fulfilment_ingest_production
app=nntune_launch_runtime
password=disposable-staging-proof
url_base="${DATABASE_URL%%\?*}"
url="${url_base%/*}/$db${DATABASE_URL:${#url_base}}"
lane_url="${url_base%/*}/$db"
host=$(python3 -I -c 'import sys, urllib.parse; print(urllib.parse.urlsplit(sys.argv[1]).hostname)' "$DATABASE_URL")
work="$(mktemp -d)"
export PGOPTIONS='-c search_path=public,pg_catalog -c client_min_messages=warning'

admin() { psql "$DATABASE_URL" -X -q -v ON_ERROR_STOP=1 "$@"; }
run() { psql "$url" -X -q -At -v ON_ERROR_STOP=1 "$@"; }
fail() { printf 'flac import staging proof: %s\n' "$*" >&2; exit 1; }
cleanup() {
  wait 2>/dev/null || true
  if [[ -n ${roles:-} ]]; then
    admin -c "DROP DATABASE IF EXISTS $db WITH (FORCE)" -c "DROP ROLE IF EXISTS $app, $writer" >/dev/null 2>&1 || true
  fi
  rm -rf "$work"
}
trap cleanup EXIT
ms() { echo $(( ($(date +%s%N) - $1) / 1000000 )); }

env=f1ac0000-0000-4000-8000-000000000001
shared=f1ac0000-0000-4000-8000-000000000011
until=$(( $(date +%s) + 3600 ))
expires=$(( $(date +%s) + 7200 ))

# Request fulfilment's statements, as it sends them today, then the three this
# migration adds to its contract: stage, staged audio and unstage. The last two
# name an import, and reach its staged reference: the import's id with UUID
# version 8 in place of 4.
published='FROM public.ingest_jobs j
     JOIN public.catalogue_s3_sources s ON s.source_job_id = j.id
     JOIN public.tracks t ON t.id = s.track_id
     JOIN public.storage_validated_digest_winners w USING (object_id)
     JOIN public.storage_validated_digest_references r
       ON (r.environment_id, r.library_id, r.reference_id, r.object_id) =
          (w.environment_id, w.library_id, s.track_id, w.object_id)
     WHERE j.user_id = $1 AND j.status = '"'done'"'
       AND (w.environment_id, w.library_id) = ($2::text::uuid, $3::text::uuid)
       AND w.retain_until > clock_timestamp()
       AND NOT w.quarantined AND w.deleting_at IS NULL AND w.delete_until <= clock_timestamp()'
cat >"$work/statements.sql" <<SQL
PREPARE record(text, text, text, text, text, text, int4, int4, text, bytea, int8, text, text, bytea, text,
               bytea, int8, bytea, int4, int2, int2, int4, int8, text, bytea) AS
SELECT public.flac_import_record(\$1, \$2::text::uuid, \$3::text::uuid, \$4::text::uuid, \$5,
                 \$6::text::uuid, \$7, \$8, \$9::text::uuid, \$10, \$11, \$12::text::jsonb, \$13::text::jsonb,
                 \$14, \$15, \$16, \$17, \$18, \$19, \$20, \$21, \$22, \$23, \$24, \$25);
PREPARE job(text, text) AS
WITH owner AS MATERIALIZED (SELECT id FROM public.users
                   WHERE id = \$2 AND role = 'admin' AND deleting_at IS NULL)
                 INSERT INTO public.ingest_jobs (id, user_id, idempotency_key, status)
                 SELECT \$1, id, \$1, 'done' FROM owner RETURNING accepted_seq;
PREPARE track(text, int4, int4, text, int4, text) AS
INSERT INTO public.tracks (release_id, medium_no, track_no, mbid, duration_ms, title)
             VALUES (\$1::text::uuid, \$2, \$3, \$4::text::uuid, \$5, \$6)
             ON CONFLICT (release_id, medium_no, track_no) DO NOTHING;
PREPARE lock(text, int4, int4) AS
SELECT id::text FROM public.tracks
                 WHERE (release_id, medium_no, track_no) = (\$1::text::uuid, \$2, \$3)
                 FOR NO KEY UPDATE;
PREPARE publish(text, text, text, int8) AS
SELECT public.flac_import_publish(\$1, \$2::text::uuid, \$3::text::uuid,
                     to_timestamp(\$4::bigint::double precision))::text;
PREPARE source(text, text, int8, text, text, text) AS
INSERT INTO public.catalogue_s3_sources AS current (track_id, source_job_id, accepted_seq, object_id)
             VALUES (\$1::text::uuid, \$2, \$3, \$4::text::uuid)
             ON CONFLICT (track_id) DO UPDATE
                 SET source_job_id = EXCLUDED.source_job_id,
                     accepted_seq = EXCLUDED.accepted_seq,
                     object_id = EXCLUDED.object_id
             WHERE current.accepted_seq < 0 AND EXISTS (
                 SELECT FROM public.storage_validated_digest_winners prior
                 WHERE prior.object_id = current.object_id
                   AND (prior.environment_id, prior.library_id) = (\$5::text::uuid, \$6::text::uuid))
             RETURNING 1;
PREPARE hold(text, text) AS
UPDATE public.catalogue_s3_sources SET accepted_seq = -accepted_seq
     WHERE track_id = \$1::text::uuid AND source_job_id = \$2 AND accepted_seq > 0;
PREPARE release(text[]) AS
UPDATE public.catalogue_s3_sources SET accepted_seq = -accepted_seq
     WHERE source_job_id = ANY(\$1::text[]) AND accepted_seq < 0
     RETURNING track_id::text, source_job_id;
PREPARE locate(text, text, text, text, text) AS
INSERT INTO public.storage_s3_locator_intents (object_id, root_version_id, s3_bucket, s3_key, s3_version_id)
         VALUES (\$1::text::uuid, \$2::text::uuid, \$3, \$4, \$5);
PREPARE unlink_held(text, text, text, text, int4, int4, text) AS
SELECT public.flac_import_unlink(\$1, \$2::text::uuid, \$3::text::uuid, s.track_id)
             FROM public.catalogue_s3_sources s JOIN public.tracks t ON t.id = s.track_id
             WHERE (t.release_id, t.medium_no, t.track_no) = (\$4::text::uuid, \$5, \$6)
               AND s.source_job_id = \$7 AND s.accepted_seq < 0;
PREPARE reference_at(text, int8, int8, text, text, text, int8, text) AS
SELECT CASE WHEN count(*) > 0 THEN
                    bool_and(i.recording_id IS NOT DISTINCT FROM \$8::text::uuid)
                    AND count(DISTINCT (i.decoded_sha256, i.sample_rate, i.bits_per_sample,
                            i.channel_count, i.channel_mask, i.sample_count)) = 1
                    AND bool_or((i.received_sha256, i.received_bytes) = (decode(\$6, 'hex'), \$7))
                    END
             FROM public.flac_imports i
             WHERE i.release_id = \$1::text::uuid AND (i.medium_no, i.track_no) = (\$2, \$3)
               AND (i.environment_id, i.library_id) = (\$4::text::uuid, \$5::text::uuid)
               AND i.rejected_reason IS NULL
               AND jsonb_typeof(i.metadata -> 'reference') = 'object';
PREPARE published(text, text, text, text) AS SELECT 1 $published AND j.id = \$4;
PREPARE admit(text, text, int8[], text, int8) AS
$(<"$root/workers/api/src/request_fulfilment/service_admission.sql");
-- verify_release's query, and its comparison with the mirror's listing (\$6,
-- simulated as [[medium, track, recording], ...]) that the caller makes in Rust.
PREPARE confirmed(text, text, text, text[], text, jsonb) AS
WITH v AS MATERIALIZED (
SELECT t.medium_no::integer, t.track_no::integer, t.mbid::text $published
            AND j.id = ANY(\$4::text[]) AND t.release_id = \$5::text::uuid AND s.accepted_seq > 0
            AND (SELECT bool_and(i.recording_id IS NOT NULL AND i.recording_id = t.mbid
                    AND (i.decoded_sha256, i.sample_rate, i.bits_per_sample, i.channel_count,
                         i.channel_mask, i.sample_count) =
                        (d.decoded_sha256, d.sample_rate, d.bits_per_sample, d.channel_count,
                         d.channel_mask, d.sample_count))
                 FROM public.request_fulfilment_references i
                 JOIN public.request_fulfilment_decoded d ON d.object_id = w.object_id
                 WHERE d.retired_at IS NULL
                   AND (i.environment_id, i.library_id, i.release_id, i.medium_no, i.track_no) =
                       (w.environment_id, w.library_id, t.release_id, t.medium_no, t.track_no))
            FOR SHARE OF t, s)
SELECT count(*) > 0 AND count(*) = cardinality(\$4) AND count(*) = jsonb_array_length(\$6)
       AND count(DISTINCT (medium_no, track_no)) = count(*)
       AND coalesce(bool_and(EXISTS (SELECT FROM jsonb_array_elements(\$6) m
             WHERE ((m->>0)::integer, (m->>1)::integer, m->>2) = (v.medium_no, v.track_no, v.mbid))), false)
       AS confirmed
FROM v;
-- The contract this migration adds.
PREPARE stage(text, text, int8) AS
SELECT public.flac_import_publish(\$1, \$2::text::uuid, NULL,
                     to_timestamp(\$3::bigint::double precision))::text;
PREPARE staged_audio(text, text, text) AS
SELECT d.decoded_sha256, d.sample_rate, d.bits_per_sample, d.channel_count, d.channel_mask, d.sample_count
             FROM public.storage_validated_digest_references r
             JOIN public.request_fulfilment_decoded d ON d.object_id = r.object_id
             WHERE (r.environment_id, r.library_id, r.reference_id)
                 = (\$1::text::uuid, \$2::text::uuid, overlay(\$3::uuid::text PLACING '8' FROM 15 FOR 1)::uuid)
               AND d.retired_at IS NULL;
PREPARE unstage(text, text, text, text) AS
SELECT public.flac_import_unlink(\$1, \$2::text::uuid, \$3::text::uuid,
                                 overlay(\$4::uuid::text PLACING '8' FROM 15 FOR 1)::uuid);
SQL
printf 'PREPARE play(text, text, text, int8, text, text, text, text) AS\n%s;\n' \
  "$(<"$root/workers/api/src/private_catalogue_read.sql")" >>"$work/statements.sql"

# One login per call, as the Workers connect, with the statements prepared.
as() {
  local role=$1; shift
  PGPASSWORD=$password psql "$url" -X -q -At -v ON_ERROR_STOP=1 -v VERBOSITY=verbose -c "\\connect - $role" \
    -f "$work/statements.sql" "$@"
}
expect() {
  local want=$1 label=$2 got
  shift 2
  got=$(as "$@") || fail "$label failed: $got"
  # shellcheck disable=SC2053 # WANT is a pattern.
  [[ $got == $want ]] || fail "$label: $got"
}
# refused STATE MESSAGE LABEL ROLE ARGS: the login fails with that SQLSTATE and message.
refused() {
  local state=$1 message=$2 label=$3 out
  shift 3
  if out=$(as "$@" 2>&1); then fail "$label was accepted: $out"; fi
  [[ $out == *"ERROR:  $state: $message"* ]] || fail "$label: expected $state $message: $out"
}
deploy() {
  REQUEST_FULFILMENT_MIGRATOR_URL=$lane_url REQUEST_FULFILMENT_DB_HOST=$host REQUEST_FULFILMENT_DB_OID=$oid \
    REQUEST_FULFILMENT_RUNTIME_LOGIN=$app REQUEST_FULFILMENT_IMPORTS=true python3 -I - "$root/.github/scripts" <<'PY'
import os, sys
sys.path.insert(0, sys.argv[1])
import request_fulfilment_database as step
checked = step.normalize_url
step.normalize_url = lambda raw, database: checked(raw, database).replace("sslmode=verify-full", "sslmode=disable")
sys.exit(step.main(["production"], os.environ))
PY
}
stored() { run -f "$fixture" -c "SELECT pg_temp.stored($1, '$2'::uuid, '$3', '$4', sha256('$5'), $6)" >/dev/null; }
obj() { printf 'f1ac0000-0000-4000-8000-%012d' $((1000 + $1)); }
locate() {
  as "$writer" -c "EXECUTE locate('$(obj "$1")', 'f1ac0000-0000-4000-8000-000000000003', 'flac-fixture',
    'media/' || encode(uuid_send('$(obj "$1")'), 'hex') || '/' || encode(uuid_send('f1ac0000-0000-4000-8000-$(printf %012d $((2000 + $1)))'), 'hex'), 'media-$1')" >/dev/null
}
play() {
  printf "EXECUTE play('%s', '%s', '%s', NULL, 'f1ac0000-0000-4000-8000-000000000002', 'flac-fixture', NULL, NULL)" \
    "$1" "$env" "$shared"
}
# record_at PRINCIPAL IMPORT JOB RELEASE METADATA STORED BYTES TRACK RECORDING PCM
record_at() {
  printf "EXECUTE record('%s', '%s', '%s', '%s', '%s', '%s', 1, %s, '%s', sha256('received-%s'), 43918,
    '{\"kind\": \"proof\"}', '%s', NULL, NULL, sha256('%s'), %s, sha256('%s'), 44100, 16, 2, -1, 79380,
    'chromaprint/1', sha256('fp-%s'));" "$1" "$env" "$shared" "$2" "$3" "$4" "$8" "$9" "$2" "$5" "$6" "$7" "${10}" "${10}"
}
reference_meta='{"reference": {"licence": "CC0-1.0", "source": "independent original"}}'
pin() { expect t "reference $1" "$app" -c "$(record_at flac-owner "$1" "reference-$1" "$2" "$reference_meta" "ref-$1" 41000 "$3" "$4" "$5")"; }
# deliver N IMPORT TICKET RELEASE TRACK RECORDING PCM: the writer records it and the upload stores it.
deliver() {
  local job="$3-$2"
  expect t "record $3" "$writer" \
    -c "$(record_at flac-owner "$2" "$job" "$4" "{\"ticket\": \"$3\", \"proof\": null}" "stored-$3" $((40000 + $1)) "$5" "$6" "$7")"
  stored "$1" "$shared" flac-owner "$job" "stored-$3" $((40000 + $1))
  locate "$1"
}
stage() { expect "$(obj "$1")" "stage $2" "$writer" -c "EXECUTE stage('flac-owner', '$2', $until)"; }
# The publication transaction request fulfilment runs today: claim, place, hold.
held_publish() {
  cat <<SQL
BEGIN ISOLATION LEVEL READ COMMITTED;
SET LOCAL transaction_timeout = '10s';
EXECUTE job('$1', 'flac-owner') \gset seq_
EXECUTE track('$3', 1, $4, '$5', 1800, 'Tone');
EXECUTE lock('$3', 1, $4) \gset track_
EXECUTE publish('flac-owner', '$2', :'track_id', $until) \gset pub_
EXECUTE source(:'track_id', '$1', :seq_accepted_seq, :'pub_flac_import_publish', '$env', '$shared');
EXECUTE hold(:'track_id', '$1');
COMMIT;
SQL
}
# promotion RELEASE LISTING AFTER_FIRST BEFORE_CHECK TICKET:IMPORT:TRACK:RECORDING...
# The visibility transaction of the contract: each position is claimed, placed
# and admitted with today's statements but no hold, then the whole release is
# checked against the mirror's listing; it commits only if every position holds.
promotion() {
  local release=$1 listing=$2 after_first=$3 before_check=$4 tickets='' first=1 ticket import pos rec
  shift 4
  echo 'BEGIN ISOLATION LEVEL READ COMMITTED;'
  for p in "$@"; do
    IFS=: read -r ticket import pos rec <<<"$p"
    tickets+="${tickets:+, }'$ticket'"
    cat <<SQL
EXECUTE job('$ticket', 'flac-owner') \gset seq_
EXECUTE track('$release', 1, $pos, '$rec', 1800, 'Tone');
EXECUTE lock('$release', 1, $pos) \gset track_
EXECUTE publish('flac-owner', '$import', :'track_id', $until) \gset pub_
EXECUTE source(:'track_id', '$ticket', :seq_accepted_seq, :'pub_flac_import_publish', '$env', '$shared');
EXECUTE admit(:'track_id', 'flac-owner', ARRAY[$invite]::int8[], '$ticket', $expires);
SQL
    if ((first)); then printf '%s\n' "$after_first"; first=0; fi
  done
  printf '%s\n' "$before_check"
  cat <<SQL
EXECUTE confirmed('flac-owner', '$env', '$shared', ARRAY[$tickets]::text[], '$release', '$listing') \gset
\if :confirmed
COMMIT;
\echo committed
\else
ROLLBACK;
\echo rolled back
\endif
SQL
}
# Every row a staging, promotion or retry could touch, hashed.
fingerprint() {
  run -c "SELECT md5(string_agg(x, E'\n' ORDER BY x)) FROM (
    SELECT concat_ws(' ', 'track', id, release_id, medium_no, track_no, mbid, duration_ms, title) FROM public.tracks
    UNION ALL SELECT concat_ws(' ', 'source', track_id, source_job_id, accepted_seq, object_id) FROM public.catalogue_s3_sources
    UNION ALL SELECT concat_ws(' ', 'binding', environment_id, library_id, track_id) FROM public.flac_import_tracks
    UNION ALL SELECT concat_ws(' ', 'reference', environment_id, library_id, reference_id, object_id)
      FROM public.storage_validated_digest_references
    UNION ALL SELECT concat_ws(' ', 'decoded', object_id, import_id, retired_at) FROM public.flac_decoded_objects
    UNION ALL SELECT concat_ws(' ', 'job', id, user_id, status, accepted_seq) FROM public.ingest_jobs
    UNION ALL SELECT concat_ws(' ', 'import', import_id, release_id, medium_no, track_no, recording_id, decoded_sha256, metadata)
      FROM public.flac_imports
    UNION ALL SELECT concat_ws(' ', 'winner', object_id, quarantined, deleting_at, retain_until) FROM public.storage_validated_digest_winners
    UNION ALL SELECT concat_ws(' ', 'upload', object_id, decoded_sha256) FROM public.flac_import_uploads
    UNION ALL SELECT concat_ws(' ', 'admission', invite_id, recipient_id, track_id, accepted_seq, object_id)
      FROM public.private_library_admissions
    UNION ALL SELECT concat_ws(' ', 'request', id, target_kind, target_mbid, status, revision) FROM public.track_requests
  ) s(x)"
}
# What the old flow left before the upgrade, which nothing may change.
old_state() {
  run -c "SELECT md5(string_agg(x, E'\n' ORDER BY x)) FROM (
    SELECT concat_ws(' ', t.id, t.mbid, s.source_job_id, s.accepted_seq, s.object_id, r.object_id, d.import_id,
                     d.decoded_sha256, d.retired_at, w.retain_until, w.deleting_at)
    FROM public.tracks t LEFT JOIN public.catalogue_s3_sources s ON s.track_id = t.id
    LEFT JOIN public.storage_validated_digest_references r ON r.reference_id = t.id
    LEFT JOIN public.flac_decoded_objects d ON d.object_id = r.object_id
    LEFT JOIN public.storage_validated_digest_winners w ON w.object_id = r.object_id
    WHERE t.release_id IN ('$prior_rel', '$relx')
    UNION ALL SELECT concat_ws(' ', import_id, release_id, track_no, recording_id, metadata) FROM public.flac_imports
    WHERE import_id = ANY('{$old_imports}'::uuid[])) s(x)"
}
w_rows() {
  run -c "SELECT count(*) || ' tracks, ' ||
    (SELECT count(*) FROM public.catalogue_s3_sources s JOIN public.tracks t2 ON t2.id = s.track_id WHERE t2.release_id = '$relw') || ' sources'
    FROM public.tracks WHERE release_id = '$relw'"
}
# Every reference that keeps an object without being a track's or artwork's:
# the pending protection staging adds, whatever its key.
staged_refs() {
  run -c "SELECT string_agg(r.reference_id || '=' || r.object_id, ' ' ORDER BY r.reference_id)
    FROM public.storage_validated_digest_references r
    WHERE NOT EXISTS (SELECT FROM public.tracks t WHERE t.id = r.reference_id)
      AND NOT EXISTS (SELECT FROM public.flac_release_artwork a WHERE a.reference_id = r.reference_id)"
}
# What plays and what keeps it: tracks, sources, bindings, artwork, admissions
# and the references held by a track or artwork.
published() {
  run -c "SELECT md5(string_agg(x, E'\n' ORDER BY x)) FROM (
    SELECT concat_ws(' ', 'track', id, release_id, medium_no, track_no, mbid) FROM public.tracks
    UNION ALL SELECT concat_ws(' ', 'source', track_id, source_job_id, accepted_seq, object_id) FROM public.catalogue_s3_sources
    UNION ALL SELECT concat_ws(' ', 'binding', environment_id, library_id, track_id) FROM public.flac_import_tracks
    UNION ALL SELECT concat_ws(' ', 'artwork', release_id, picture_type, reference_id) FROM public.flac_release_artwork
    UNION ALL SELECT concat_ws(' ', 'admission', track_id, recipient_id, object_id) FROM public.private_library_admissions
    UNION ALL SELECT concat_ws(' ', 'reference', r.reference_id, r.object_id) FROM public.storage_validated_digest_references r
      WHERE EXISTS (SELECT FROM public.tracks t WHERE t.id = r.reference_id)
         OR EXISTS (SELECT FROM public.flac_release_artwork a WHERE a.reference_id = r.reference_id)
  ) s(x)"
}
admit_delete() {
  printf "SELECT public.admit_storage_digest_delete(w.environment_id, w.library_id, w.plaintext_sha256, w.plaintext_bytes,
      w.object_id, i.generation_id, w.root_version_id) FROM public.storage_validated_digest_winners w
    JOIN public.storage_object_intents i USING (object_id) WHERE object_id = '%s' AND deleting_at IS NULL" "$(obj "$1")"
}
lapse() { printf "UPDATE public.storage_validated_digest_winners SET retain_until = '-infinity' WHERE object_id = '%s'" "$(obj "$1")"; }
# deletable N IMPORT: in a rolled-back transaction with every retention window
# past, whether storage would admit deleting object N before and after
# unstaging IMPORT through the contract's statement. Nothing commits.
deletable() {
  run -f "$work/statements.sql" -c 'BEGIN' -c "$(lapse "$1")" -c "$(admit_delete "$1")" \
    -c "EXECUTE unstage('flac-owner', '$env', '$shared', '$2')" -c "$(admit_delete "$1")" -c 'ROLLBACK' | tr '\n' ' '
}
# lapsed N: whether storage would admit deleting object N once its retention lapsed. Nothing commits.
lapsed() { run -c 'BEGIN' -c "$(lapse "$1")" -c "$(admit_delete "$1")" -c 'ROLLBACK'; }
# pending_on N: how many references keep object N without being a track's or artwork's.
pending_on() {
  printf "(SELECT count(*) FROM public.storage_validated_digest_references r WHERE r.object_id = '%s'
    AND NOT EXISTS (SELECT FROM public.tracks t WHERE t.id = r.reference_id)
    AND NOT EXISTS (SELECT FROM public.flac_release_artwork a WHERE a.reference_id = r.reference_id))" "$(obj "$1")"
}
# rolled_back ARGS: the API login's statements in one transaction that rolls back, results joined by |.
rolled_back() { as "$app" -c 'BEGIN' "$@" -c 'ROLLBACK' | paste -sd'|'; }
unlink_sql() { printf "SELECT public.flac_import_unlink('flac-owner', '%s', '%s', '%s')" "$env" "$shared" "$1"; }
link_cover() {
  printf "SELECT public.flac_import_link_artwork('flac-owner', '%s', 3::smallint, to_timestamp(%s))" "$1" "$until"
}
fn_md5() { run -c "SELECT md5(pg_get_functiondef('public.flac_import_publish(text, uuid, uuid, timestamptz)'::regprocedure))
  || ' ' || md5(pg_get_functiondef('public.flac_import_unlink(text, uuid, uuid, uuid)'::regprocedure))"; }
fn_acl() { run -c "SELECT string_agg(p.oid::regprocedure || ' ' || coalesce(p.proacl::text, ''), ' ' ORDER BY p.proname)
  FROM pg_proc p WHERE p.proname IN ('flac_import_publish', 'flac_import_unlink')"; }

relx=f1ac0000-0000-4000-8000-000000000211
prior_rel=f1ac0000-0000-4000-8000-000000000212
rely=f1ac0000-0000-4000-8000-000000000213
relw=f1ac0000-0000-4000-8000-000000000214
relv=f1ac0000-0000-4000-8000-000000000215
rell=f1ac0000-0000-4000-8000-000000000216
relz=f1ac0000-0000-4000-8000-000000000217
relu=f1ac0000-0000-4000-8000-000000000218
relm=f1ac0000-0000-4000-8000-000000000219
relp=f1ac0000-0000-4000-8000-000000000220
rec() { printf 'f1ac0000-0000-4000-8000-%012d' "$1"; }
imp() { printf 'f1ac0000-0000-4000-8000-%012d' "$1"; }

# ---- Base: every migration before the staging migration, as production has it.
admin -c "CREATE ROLE $app LOGIN CONNECTION LIMIT 10 PASSWORD '$password'" \
  -c "CREATE ROLE $writer LOGIN NOINHERIT CONNECTION LIMIT 6 PASSWORD '$password'" \
  -c "CREATE DATABASE $db" >/dev/null
roles=created
oid=$(run -c 'SELECT oid FROM pg_database WHERE datname = current_database()')
start=$(date +%s%N)
for f in "$root"/migrations/*.sql; do
  [[ $f == "$staging" ]] && break
  if [[ $f == "$identity" ]]; then
    run -f "$root/workers/api/src/ingest_session_part_schema.sql" -f "$root/workers/api/src/ingest_session_completion_schema.sql" >/dev/null
  fi
  run -f "$f" >/dev/null
done
run -c "GRANT SELECT ON public.tracks, public.storage_validated_digest_winners, public.storage_validated_digest_references,
  public.storage_library_namespaces, public.storage_object_intents, public.storage_digest_map_intents,
  public.storage_digest_inventory_intents TO $app"
run -f "$fixture" -c 'SELECT pg_temp.seed_scopes()' >/dev/null
out=$(deploy 2>&1) || fail "grants: $out"
refused_time=$(run -c "SELECT has_column_privilege('$writer', 'public.track_request_supporters', 'requested_at', 'SELECT')")
[[ $refused_time == f ]] || fail 'the writer can read when a member requested a track'
# The original requests and one invited listener who supports them.
invite=$(run -c "INSERT INTO public.users (id, email, created_at, role, deleting_at)
    VALUES ('svc-listener', 'svc-listener@example.test', 1, 'member', NULL)" \
  -c "INSERT INTO public.service_accounts (user_id, created_at) VALUES ('svc-listener', 1)" \
  -c "INSERT INTO public.track_requests (id, target_kind, target_mbid, title, created_at) VALUES
      ('request-wb', 'recording', '$(rec 342)', 'Song B', 1), ('request-wa', 'recording', '$(rec 341)', 'Song A', 1),
      ('request-w', 'release', '$relw', 'Album W', 1), ('request-u', 'recording', '$(rec 370)', 'Song U', 1)" \
  -c "INSERT INTO public.track_request_supporters SELECT id, 'svc-listener', 1 FROM public.track_requests" \
  -c "INSERT INTO public.invite_codes (code_hash, used, created_at, issued_by, kind, expires_at, redeemed_by, redeemed_at)
      VALUES ('proof-invite', true, 1, 'flac-owner', 'admin', $expires, 'svc-listener', 2) RETURNING id")
echo "base: every migration before $(basename "$staging") and the grants step with new imports on, in $(ms "$start") ms"

# ---- Before: the old flow, and both failures.
deliver 21 "$(imp 161)" t-prior "$prior_rel" 1 "$(rec 314)" pcm-p
expect 1 'publish the prior single' "$writer" -f - <<<"$(held_publish t-prior "$(imp 161)" "$prior_rel" 1 "$(rec 314)")"
prior_track=$(run -c "SELECT id FROM public.tracks WHERE release_id = '$prior_rel'")
expect "$prior_track|t-prior" 'release the prior single' "$writer" -c "EXECUTE release(ARRAY['t-prior'])"
prior_play=$(as "$app" -c "$(play "$prior_track")")
[[ $prior_play == "$prior_track|$(obj 21)|"* ]] || fail "the prior single does not play: $prior_play"
echo "before: a prior single is published, released and plays"

deliver 22 "$(imp 162)" t-x1 "$relx" 1 "$(rec 311)" pcm-x1
deliver 23 "$(imp 163)" t-xa "$relx" 2 "$(rec 312)" pcm-xa
expect 1 'hold X1' "$writer" -f - <<<"$(held_publish t-x1 "$(imp 162)" "$relx" 1 "$(rec 311)")"
expect 1 'hold A' "$writer" -f - <<<"$(held_publish t-xa "$(imp 163)" "$relx" 2 "$(rec 312)")"
track_xa=$(run -c "SELECT id FROM public.tracks WHERE (release_id, track_no) = ('$relx', 2)")
deliver 24 "$(imp 164)" t-xb "$relx" 2 "$(rec 313)" pcm-xb
refused 23514 "track is not this import's selected position" 'before: B at the position A holds' \
  "$writer" -f - <<<"$(held_publish t-xb "$(imp 164)" "$relx" 2 "$(rec 313)")"
echo "failure 1 reproduced: A, published held before the final check, holds X position 2; B is refused (23514)"
refused 23514 "track is not this import's selected position" 'before: B after unlinking A' "$app" \
  -c 'BEGIN ISOLATION LEVEL READ COMMITTED' -c "EXECUTE unlink_held('flac-owner', '$env', '$shared', '$relx', 1, 2, 't-xa')" \
  -c "EXECUTE publish('flac-owner', '$(imp 164)', '$track_xa', $until)"
echo "failure 2 reproduced: unlinking A's held audio (t) leaves A's track, so B is still refused (23514); rolled back"
refused 23514 "track is not this import's selected position" 'before: staging' "$writer" \
  -c "EXECUTE stage('flac-owner', '$(imp 164)', $until)"
echo "before: no import can stage; publishing without a track is refused (23514)"

# A pinned conflict that already exists: two immutable originals for Y position 1.
pin "$(imp 171)" "$rely" 1 "$(rec 331)" pcm-ya
pin "$(imp 172)" "$rely" 1 "$(rec 332)" pcm-yb
old_imports=$(run -c 'SELECT string_agg(import_id::text, $$,$$) FROM public.flac_imports')
before=$(fingerprint) old=$(old_state) acl=$(fn_acl) md5_0109=$(fn_md5)

# ---- Upgrade.
start=$(date +%s%N)
run -1 -f "$staging" >/dev/null
echo "upgrade: the staging migration applied in $(ms "$start") ms"
[[ $(fingerprint) == "$before" ]] || fail 'the upgrade changed a row'
[[ $(fn_acl) == "$acl" ]] || fail "the upgrade changed a grant: $(fn_acl)"
[[ $(as "$app" -c "$(play "$prior_track")") == "$prior_play" ]] || fail 'the prior single changed'
md5_0121=$(fn_md5)
[[ $md5_0121 != "$md5_0109" ]] || fail 'the upgrade changed no function'
echo "upgrade: every row, both functions' grants and the prior single's playback are unchanged"
refused 23514 "track is not this import's selected position" 'after: B at the position A holds' \
  "$writer" -f - <<<"$(held_publish t-xb "$(imp 164)" "$relx" 2 "$(rec 313)")"
echo "after: X keeps its old-flow conflict; nothing converts it, and B is still refused there (23514)"
stage 24 "$(imp 164)"
refused 23514 "track is not this import's selected position" 'after: B staged and confirmed at X' "$writer" -f - \
  <<<"$(promotion "$relx" "[[1, 2, \"$(rec 313)\"]]" '' '' "t-xb2:$(imp 164):2:$(rec 313)")"
out=$(rolled_back -c "EXECUTE unlink_held('flac-owner', '$env', '$shared', '$relx', 1, 2, 't-xa')" \
  -c "SELECT count(*) FROM public.storage_validated_digest_references WHERE reference_id = '$track_xa'" \
  -c "SELECT count(*) FROM public.tracks WHERE id = '$track_xa' AND mbid = '$(rec 312)'")
[[ $out == 't|0|1' ]] || fail "unlinking A at X: $out"
refused 23514 "track is not this import's selected position" 'after: B at X once A is unlinked' "$app" \
  -c 'BEGIN ISOLATION LEVEL READ COMMITTED' -c "EXECUTE unlink_held('flac-owner', '$env', '$shared', '$relx', 1, 2, 't-xa')" \
  -c "EXECUTE publish('flac-owner', '$(imp 164)', '$track_xa', $until)"
expect t 'unstaging B at X' "$app" -c "EXECUTE unstage('flac-owner', '$env', '$shared', '$(imp 164)')"
[[ $(old_state) == "$old" ]] || fail 'X changed'
echo "after: B staged at X and confirmed there is still refused (23514), and so is B once A's held audio is unlinked (t): A's track keeps the position while A loses its last reference; rolled back, B unstaged, X unchanged"

# ---- After: release W stages. Position 2 lists A's recording, then B's.
listing_a="[[1, 1, \"$(rec 340)\"], [1, 2, \"$(rec 341)\"]]"
listing_b="[[1, 1, \"$(rec 340)\"], [1, 2, \"$(rec 342)\"]]"
pin "$(imp 173)" "$relw" 1 "$(rec 340)" pcm-w1
deliver 31 "$(imp 181)" t-w1 "$relw" 1 "$(rec 340)" pcm-w1
deliver 32 "$(imp 182)" t-wa "$relw" 2 "$(rec 341)" pcm-wa
start=$(date +%s%N)
stage 31 "$(imp 181)"
stage 32 "$(imp 182)"
echo "stage: W1 and A staged in $(ms "$start") ms"
stage 32 "$(imp 182)"
[[ $(w_rows) == '0 tracks, 0 sources' ]] || fail "staging claimed a position: $(w_rows)"
expect "\\\\x$(printf 'pcm-wa' | sha256sum | cut -c1-64)|44100|16|2|-1|79380" "A's staged audio" "$writer" \
  -c "EXECUTE staged_audio('$env', '$shared', '$(imp 182)')"
[[ $(deletable 32 "$(imp 182)") == 'f t t ' ]] || fail "A's object is not protected by staging: $(deletable 32 "$(imp 182)")"
echo "pending: A has its identity, decoded audio (read through the staged-audio statement) and a storage reference that alone refuses deletion; W has no track or source"

# W1's cover, uploaded as request fulfilment stores it. Staging gives covers no reference.
expect '' "W1's cover recorded" "$writer" \
  -c "SELECT public.flac_import_record_picture('flac-owner', '$(imp 181)', 3::smallint, sha256('cover-w'), 2000)"
stored 39 "$shared" flac-owner t-w1-cover cover-w 2000
refused 23514 "the import's audio does not play at its position" "linking W1's staged cover" "$writer" -c "$(link_cover "$(imp 181)")"
[[ $(lapsed 39) == t ]] || fail 'a staged cover is protected beyond its upload retention'
echo "covers: a staged import's cover cannot link (23514) and is kept only by its upload retention"

echo "catalogue change (simulated): the mirror now lists $(rec 342) at W position 2"
out=$(as "$writer" -f - <<<"$(promotion "$relw" "$listing_b" '' "$(link_cover "$(imp 181)") IS NOT NULL;" \
  "t-w1:$(imp 181):1:$(rec 340)" "t-wa:$(imp 182):2:$(rec 341)")")
[[ $out == $'1\n1\nt\nrolled back' ]] || fail "A's release: $out"
[[ $(w_rows) == '0 tracks, 0 sources' ]] || fail "A's refused release left a position: $(w_rows)"
[[ $(run -c 'SELECT count(*) FROM public.flac_release_artwork') == 0 && $(lapsed 39) == t ]] || fail "A's refused release left W1's cover"
echo "A refused at the final check: the visibility transaction placed both positions and linked W1's cover, the mirror check failed, and it rolled back; W still has no track or cover"

pin "$(imp 174)" "$relw" 2 "$(rec 342)" pcm-wb
deliver 33 "$(imp 183)" t-wb "$relw" 2 "$(rec 342)" pcm-wb
stage 33 "$(imp 183)"
pending=$(staged_refs)
echo "B, independently confirmed by its own pinned original, is delivered and staged beside A"

# Wrong or partial input: each refused or rolled back with nothing visible.
out=$(as "$writer" -f - <<<"$(promotion "$relw" "$listing_b" '' '' "t-w1:$(imp 181):1:$(rec 340)")")
[[ $out == $'1\nrolled back' ]] || fail "partial release: $out"
refused 23514 "track is not this import's selected position" 'B placed at position 1' "$writer" -f - \
  <<<"$(promotion "$relw" "$listing_b" '' '' "t-w1:$(imp 183):1:$(rec 340)")"
refused 42501 'no such import for this principal' 'staging as another principal' "$writer" \
  -c "EXECUTE stage('flac-admin-2', '$(imp 183)', $until)"
refused 23514 'publication authorization expired' 'staging after its authorization' "$writer" \
  -c "EXECUTE stage('flac-owner', '$(imp 183)', $(( $(date +%s) - 1 )))"
refused 23514 'publication runs at READ COMMITTED' 'staging at REPEATABLE READ' "$writer" \
  -c 'BEGIN ISOLATION LEVEL REPEATABLE READ' -c "EXECUTE stage('flac-owner', '$(imp 183)', $until)"
expect t 'record without upload' "$writer" \
  -c "$(record_at flac-owner "$(imp 184)" "t-wc-$(imp 184)" "$relw" '{"ticket": "t-wc", "proof": null}' stored-t-wc 40034 2 "$(rec 342)" pcm-wc)"
expect '' 'staging before the upload' "$writer" -c "EXECUTE stage('flac-owner', '$(imp 184)', $until)"
refused 23505 "import $(imp 183) was recorded with different evidence" 'B replayed with a changed recording' "$writer" \
  -c "$(record_at flac-owner "$(imp 183)" "t-wb-$(imp 183)" "$relw" '{"ticket": "t-wb", "proof": null}' stored-t-wb 40033 2 "$(rec 341)" pcm-wb)"
refused 42501 'request fulfilment may not record reference audio' 'the writer pinning B' "$writer" \
  -c "$(record_at flac-owner "$(imp 175)" "reference-x" "$relw" "$reference_meta" ref-x 41000 2 "$(rec 342)" pcm-wb)"
refused 42501 'principal may not import into this library' 'a member unstaging A' "$app" \
  -c "EXECUTE unstage('flac-member', '$env', '$shared', '$(imp 182)')"
# A legacy track's reference, which unlinking always refuses, named by an import's id.
legacy=$(run -f "$fixture" -c "SELECT pg_temp.stored(61, '$shared', NULL, NULL, sha256('legacy-l'), 40061)" \
  -c "SELECT pg_temp.track('$rell', 1, 1)" | tail -1)
run -f "$fixture" -c "SELECT pg_temp.publish('$shared', '$(obj 61)', '$legacy')" >/dev/null
expect t 'an import named like the legacy track' "$app" \
  -c "$(record_at flac-owner "$legacy" "t-collide-$legacy" "$rell" '{}' stored-t-collide 40035 1 "$(rec 300)" pcm-l)"
expect f 'unstaging the legacy track by that import' "$app" -c "EXECUTE unstage('flac-owner', '$env', '$shared', '$legacy')"
expect f 'unlinking the legacy track' "$app" -c "SELECT public.flac_import_unlink('flac-owner', '$env', '$shared', '$legacy')"
[[ $(run -c "SELECT object_id FROM public.storage_validated_digest_references WHERE reference_id = '$legacy'") == "$(obj 61)" ]] \
  || fail "unstaging removed the legacy track's reference"
[[ $(w_rows) == '0 tracks, 0 sources' && $(staged_refs) == "$pending" ]] || fail 'wrong input changed W or the staged references'
echo "wrong or partial input: a release missing a position rolled back; B at position 1, another principal, an expired or REPEATABLE READ stage, a changed saved recording, the writer pinning audio and a member unstaging were refused; a stage before upload returned nothing; an import named like a legacy track cannot unstage that track's reference, nor can unlinking the track (f)"

# Interrupted promotion: the session dies after placing position 1.
as "$writer" -f - <<<"$(promotion "$relw" "$listing_b" 'SELECT pg_sleep(30);' '' "t-w1-i:$(imp 181):1:$(rec 340)" "t-wb-i:$(imp 183):2:$(rec 342)")" \
  >"$work/interrupted.out" 2>&1 &
interrupted=$!
for _ in {1..100}; do
  pid=$(run -c "SELECT pid FROM pg_stat_activity WHERE usename = '$writer' AND wait_event = 'PgSleep'")
  [[ -n $pid ]] && break
  sleep 0.1
done
[[ -n $pid ]] || fail 'the interrupted promotion never paused'
[[ $(w_rows) == '0 tracks, 0 sources' ]] || fail "an in-flight promotion is visible: $(w_rows)"
run -c "SELECT pg_terminate_backend($pid)" >/dev/null
if wait "$interrupted"; then fail 'the interrupted promotion committed'; fi
[[ $(w_rows) == '0 tracks, 0 sources' && $(staged_refs) == "$pending" ]] || fail 'the interrupted promotion left rows'
[[ $(run -c "SELECT count(*) FROM public.ingest_jobs WHERE id LIKE 't-w%-i'") == 0 ]] || fail 'the interrupted promotion left a ticket'
echo "interrupted: with position 1 placed in flight, W showed nothing; the session was terminated and left no track, source or ticket, and every staged reference"

# Two concurrent promotions, auto and manual tickets: one commits, one rolls back.
as "$writer" -f - <<<"$(promotion "$relw" "$listing_b" '' 'SELECT pg_sleep(2) \gset' "t-w1-a:$(imp 181):1:$(rec 340)" "t-wb-a:$(imp 183):2:$(rec 342)")" \
  >"$work/auto.out" 2>&1 &
auto=$!
for _ in {1..100}; do
  [[ -n $(run -c "SELECT 1 FROM pg_stat_activity WHERE usename = '$writer' AND wait_event = 'PgSleep'") ]] && break
  sleep 0.05
done
[[ $(w_rows) == '0 tracks, 0 sources' ]] || fail 'a promotion was visible before it committed'
start=$(date +%s%N)
as "$writer" -f - <<<"$(promotion "$relw" "$listing_b" '' '' "t-w1-m:$(imp 181):1:$(rec 340)" "t-wb-m:$(imp 183):2:$(rec 342)")" \
  >"$work/manual.out" 2>&1 &
manual=$!
waited=0
for _ in {1..100}; do
  [[ -n $(run -c "SELECT 1 FROM pg_stat_activity WHERE usename = '$writer' AND wait_event_type = 'Lock'") ]] && { waited=1; break; }
  sleep 0.02
done
wait "$auto" || fail "auto: $(cat "$work/auto.out")"
wait "$manual" || fail "manual: $(cat "$work/manual.out")"
[[ $waited == 1 ]] || fail 'the manual promotion never waited on the auto one'
[[ $(cat "$work/auto.out") == $'1\n1\ncommitted' ]] || fail "auto: $(cat "$work/auto.out")"
[[ $(cat "$work/manual.out") == 'rolled back' ]] || fail "manual: $(cat "$work/manual.out")"
echo "concurrent: the manual promotion waited on the auto one's uncommitted claim, then found the positions placed and rolled back ($(ms "$start") ms)"
track_w1=$(run -c "SELECT id FROM public.tracks WHERE (release_id, track_no) = ('$relw', 1)")
track_wb=$(run -c "SELECT id FROM public.tracks WHERE (release_id, track_no) = ('$relw', 2)")
expect "$track_w1|$(obj 31)|"* 'W1 playing' "$app" -c "$(play "$track_w1")"
expect "$track_wb|$(obj 33)|"* 'B playing' "$app" -c "$(play "$track_wb")"
[[ $(run -c "SELECT count(*) || ' ' || string_agg(t.mbid::text || ' ' || s.source_job_id || ' ' || s.object_id, ' ' ORDER BY t.track_no)
    || ' ' || count(b.track_id) FROM public.tracks t JOIN public.catalogue_s3_sources s ON s.track_id = t.id AND s.accepted_seq > 0
    LEFT JOIN public.flac_import_tracks b ON b.track_id = t.id WHERE t.release_id = '$relw'") \
   == "2 $(rec 340) t-w1-a $(obj 31) $(rec 342) t-wb-a $(obj 33) 2" ]] || fail 'W was not placed once'
[[ $(run -c "SELECT count(*) FROM public.ingest_jobs WHERE id LIKE 't-w%-m'") == 0 ]] || fail 'the rolled-back promotion left a ticket'
[[ $(run -c "SELECT string_agg(a.track_id || ' ' || a.object_id || ' ' || a.recipient_id, ', ') FROM public.private_library_admissions a") \
   == "$track_wb $(obj 33) svc-listener" ]] || fail "admissions: $(run -c 'SELECT * FROM public.private_library_admissions')"
[[ $(run -c "SELECT string_agg(id || ' ' || status, ', ' ORDER BY id) FROM public.track_requests") \
   == 'request-u open, request-w open, request-wa open, request-wb open' ]] || fail 'a request changed'
echo "B once: W1 and B play from one commit with one track, source and binding each; the listener's request for B's recording admitted B once; the request for A's recording stays open and unfulfilled"

# Covers link after the commit, each on its own, as request fulfilment links them today.
art_w=$(as "$writer" -c "$(link_cover "$(imp 181)")")
[[ -n $art_w ]] || fail "W1's cover did not link after the commit"
expect "$art_w" "linking W1's cover again" "$writer" -c "$(link_cover "$(imp 181)")"
[[ $(lapsed 39) == f ]] || fail 'the linked cover is not kept'
echo "covers: after the commit W1's cover links, a repeat returns the same link, and its reference keeps the image"

# ---- Ids that coincide. An import may take any version 4 id, a track's or artwork's included.
shown=$(published) w1_play=$(as "$app" -c "$(play "$track_w1")") b_play=$(as "$app" -c "$(play "$track_wb")")
unchanged() {
  [[ $(published) == "$shown" && $(as "$app" -c "$(play "$track_w1")") == "$w1_play" \
     && $(as "$app" -c "$(play "$track_wb")") == "$b_play" ]] \
    || fail "$1 changed what plays or keeps it: B has $(run -c "SELECT count(*) FROM public.flac_import_tracks
         WHERE track_id = '$track_wb'") binding and $(run -c "SELECT count(*) FROM public.storage_validated_digest_references
         WHERE reference_id = '$track_wb'") reference, and plays '$(as "$app" -c "$(play "$track_wb")")'"
}
# J takes B's track id and holds B's decoded audio, so it stages B's own object.
expect t "an import named like B's track" "$app" \
  -c "$(record_at flac-owner "$track_wb" "t-collide-$track_wb" "$rell" '{}' stored-t-test 40037 1 "$(rec 300)" pcm-wb)"
stage 33 "$track_wb"
out=$(rolled_back -c "$(unlink_sql "$track_wb")" \
  -c "SELECT count(*) FROM public.flac_import_tracks WHERE track_id = '$track_wb'" \
  -c "SELECT count(*) FROM public.storage_validated_digest_references WHERE reference_id = '$track_wb'" \
  -c "SELECT $(pending_on 33)")
[[ $out == 't|0|0|1' ]] || fail "unlinking B's track while J is staged: $out"
unchanged "B's rolled-back removal"
expect t 'unstaging J' "$app" -c "EXECUTE unstage('flac-owner', '$env', '$shared', '$track_wb')"
unchanged 'unstaging J'
expect f 'unstaging J again' "$app" -c "EXECUTE unstage('flac-owner', '$env', '$shared', '$track_wb')"
echo "same id, same object: J, named like B's track, staged B's object; B's own removal still worked (t, binding and reference gone, rolled back) and kept J staged; unstaging J (t, then f) kept B's binding, reference and playback"

# K takes W1's track id and holds other audio, so it stages its own object.
deliver 38 "$track_w1" t-k "$rell" 2 "$(rec 301)" pcm-k
stage 38 "$track_w1"
[[ $(deletable 38 "$track_w1") == 'f t t ' ]] || fail "K's object is not kept by its staging: $(deletable 38 "$track_w1")"
unchanged 'staging K'
expect t 'unstaging K' "$app" -c "EXECUTE unstage('flac-owner', '$env', '$shared', '$track_w1')"
unchanged 'unstaging K'
echo "same id, other object: K, named like W1's track, staged its own object, which its staging alone kept; unstaging K kept W1"

# L takes the cover link's id.
expect t "an import named like W1's cover link" "$app" \
  -c "$(record_at flac-owner "$art_w" "t-l-$art_w" "$rell" '{}' stored-t-l 40047 1 "$(rec 300)" pcm-wb)"
stage 33 "$art_w"
out=$(rolled_back -c "$(unlink_sql "$art_w")" -c 'SELECT count(*) FROM public.flac_release_artwork' -c "SELECT $(pending_on 33)")
[[ $out == 't|0|1' ]] || fail "unlinking the cover while L is staged: $out"
expect t 'unstaging L' "$app" -c "EXECUTE unstage('flac-owner', '$env', '$shared', '$art_w')"
unchanged 'unstaging L'
echo "artwork id: L, named like W1's cover link, staged; the cover's own removal still worked (rolled back), and unstaging L kept the cover"

# The other order: an id is staged first, then a track or artwork takes it.
# Request fulfilment cannot choose either id; another writer could.
deliver 42 "$(imp 241)" t-m "$relm" 1 "$(rec 380)" pcm-m
stage 42 "$(imp 241)"
run -c "INSERT INTO public.tracks (id, release_id, medium_no, track_no, mbid, title, duration_ms)
        VALUES ('$(imp 241)', '$relz', 1, 1, '$(rec 360)', 'Tone', 1800)" >/dev/null
pin "$(imp 242)" "$relz" 1 "$(rec 360)" pcm-z
deliver 43 "$(imp 243)" t-z "$relz" 1 "$(rec 360)" pcm-z
stage 43 "$(imp 243)"
out=$(as "$writer" -f - <<<"$(promotion "$relz" "[[1, 1, \"$(rec 360)\"]]" '' '' "t-z:$(imp 243):1:$(rec 360)")")
[[ $out == $'1\ncommitted' ]] || fail "Z at the track named like M: $out"
z_play=$(as "$app" -c "$(play "$(imp 241)")")
[[ $z_play == "$(imp 241)|$(obj 43)|"* ]] || fail "Z does not play: $z_play"
out=$(rolled_back -c "$(unlink_sql "$(imp 241)")" \
  -c "SELECT count(*) FROM public.flac_import_tracks WHERE track_id = '$(imp 241)'" -c "SELECT $(pending_on 42)")
[[ $out == 't|0|1' ]] || fail "unlinking Z's track while M is staged: $out"
shown=$(published)
expect f "unstaging Z's import after its promotion" "$app" -c "EXECUTE unstage('flac-owner', '$env', '$shared', '$(imp 243)')"
expect t 'unstaging M' "$app" -c "EXECUTE unstage('flac-owner', '$env', '$shared', '$(imp 241)')"
unchanged 'unstaging M'
[[ $(as "$app" -c "$(play "$(imp 241)")") == "$z_play" ]] || fail 'unstaging M changed Z'
expect t "an import P" "$app" \
  -c "$(record_at flac-owner "$(imp 244)" "t-p-$(imp 244)" "$rell" '{}' stored-t-p 40044 2 "$(rec 301)" pcm-wb)"
stage 33 "$(imp 244)"
run -c "INSERT INTO public.storage_validated_digest_references VALUES ('$env', '$shared', '$(imp 244)', '$(obj 39)')" \
  -c "INSERT INTO public.flac_release_artwork VALUES ('$env', '$shared', '$relp', 4, '$(imp 244)')" >/dev/null
shown=$(published)
out=$(rolled_back -c "$(unlink_sql "$(imp 244)")" -c 'SELECT count(*) FROM public.flac_release_artwork' -c "SELECT $(pending_on 33)")
[[ $out == 't|1|1' ]] || fail "unlinking P's id as artwork while P is staged: $out"
expect t 'unstaging P' "$app" -c "EXECUTE unstage('flac-owner', '$env', '$shared', '$(imp 244)')"
unchanged 'unstaging P'
echo "other order: M was staged, then a track took M's id and Z played there; Z's removal still worked (rolled back), Z's promoted import had nothing to unstage (f), and unstaging M kept Z; P was staged, then artwork took P's id, and unstaging P kept it"

# Cleanup and intended removal at once on one object: they wait for each other and neither takes the other's.
stage 33 "$track_wb"
shown=$(published)
as "$app" -c 'BEGIN' -c "SELECT public.flac_import_unlink('flac-owner', '$env', '$shared', '$track_wb')" \
  -c 'SELECT pg_sleep(2)' -c 'ROLLBACK' >"$work/removal.out" 2>&1 &
removal=$!
for _ in {1..100}; do
  [[ -n $(run -c "SELECT 1 FROM pg_stat_activity WHERE usename = '$app' AND wait_event = 'PgSleep'") ]] && break
  sleep 0.05
done
as "$app" -c "EXECUTE unstage('flac-owner', '$env', '$shared', '$track_wb')" >"$work/cleanup.out" 2>&1 &
cleanup_pid=$!
waited=0
for _ in {1..100}; do
  [[ -n $(run -c "SELECT 1 FROM pg_stat_activity WHERE usename = '$app' AND wait_event_type = 'Lock'") ]] && { waited=1; break; }
  sleep 0.02
done
wait "$removal" || fail "removal: $(cat "$work/removal.out")"
wait "$cleanup_pid" || fail "cleanup: $(cat "$work/cleanup.out")"
[[ $waited == 1 && $(cat "$work/removal.out") == t && $(cat "$work/cleanup.out") == t ]] \
  || fail "concurrent removal and cleanup: $waited $(cat "$work/removal.out") $(cat "$work/cleanup.out")"
unchanged "concurrent cleanup of J beside B's rolled-back removal"
echo "concurrent: J's cleanup waited on B's uncommitted removal, then unstaged only J (t); B's removal rolled back and B is unchanged"

# The other winner: U's manual ticket commits first, while its import is restaged and unstaged.
pin "$(imp 232)" "$relu" 1 "$(rec 370)" pcm-u
deliver 45 "$(imp 231)" t-u "$relu" 1 "$(rec 370)" pcm-u
stage 45 "$(imp 231)"
listing_u="[[1, 1, \"$(rec 370)\"]]"
as "$writer" -f - <<<"$(promotion "$relu" "$listing_u" '' 'SELECT pg_sleep(2) \gset' "t-u-m:$(imp 231):1:$(rec 370)")" \
  >"$work/manual-u.out" 2>&1 &
manual=$!
for _ in {1..100}; do
  [[ -n $(run -c "SELECT 1 FROM pg_stat_activity WHERE usename = '$writer' AND wait_event = 'PgSleep'") ]] && break
  sleep 0.05
done
[[ $(run -c "SELECT count(*) FROM public.tracks WHERE release_id = '$relu'") == 0 ]] || fail 'U was visible before it committed'
as "$writer" -f - <<<"$(promotion "$relu" "$listing_u" '' '' "t-u-a:$(imp 231):1:$(rec 370)")" >"$work/auto-u.out" 2>&1 &
auto=$!
as "$writer" -c "EXECUTE stage('flac-owner', '$(imp 231)', $until)" >"$work/restage-u.out" 2>&1 &
restage=$!
as "$app" -c "EXECUTE unstage('flac-owner', '$env', '$shared', '$(imp 231)')" >"$work/unstage-u.out" 2>&1 &
unstage_u=$!
waiting=0
for _ in {1..100}; do
  waiting=$(run -c "SELECT count(*) FROM pg_stat_activity WHERE usename IN ('$writer', '$app') AND wait_event_type = 'Lock'")
  [[ $waiting == 3 ]] && break
  sleep 0.02
done
for pid in "$manual" "$auto" "$restage" "$unstage_u"; do wait "$pid" || fail "U's race: $(cat "$work"/*-u.out)"; done
[[ $waiting == 3 ]] || fail "U's auto promotion, restage and unstage did not all wait: $waiting"
[[ $(cat "$work/manual-u.out") == $'1\ncommitted' && $(cat "$work/auto-u.out") == 'rolled back' ]] \
  || fail "U's race: $(cat "$work/manual-u.out") / $(cat "$work/auto-u.out")"
[[ $(cat "$work/restage-u.out") == "$(obj 45)" && $(cat "$work/unstage-u.out") == f ]] \
  || fail "U's restage and unstage: $(cat "$work/restage-u.out") / $(cat "$work/unstage-u.out")"
track_u=$(run -c "SELECT id FROM public.tracks WHERE release_id = '$relu'")
expect "$track_u|$(obj 45)|"* 'U playing' "$app" -c "$(play "$track_u")"
[[ $(run -c "SELECT count(*) || ' ' || string_agg(s.source_job_id, ' ') FROM public.catalogue_s3_sources s WHERE s.track_id = '$track_u'") == '1 t-u-m' \
   && $(run -c "SELECT count(*) FROM public.ingest_jobs WHERE id = 't-u-a'") == 0 ]] || fail 'U was not placed once'
[[ $(run -c "SELECT string_agg(a.object_id || ' ' || a.recipient_id, ', ') FROM public.private_library_admissions a WHERE a.track_id = '$track_u'") \
   == "$(obj 45) svc-listener" ]] || fail "U's admissions: $(run -c 'SELECT * FROM public.private_library_admissions')"
[[ $(run -c "SELECT $(pending_on 45)") == 0 ]] || fail "U's import kept a pending reference"
echo "other winner: U's auto promotion waited on the manual one and rolled back with no ticket; the restage and unstage waited too, then found U published (its object; f); U plays from one source, its listener's request admitted U once, and no pending reference is left"

# Stale replays change nothing.
after=$(fingerprint)
refused 23505 'duplicate key value violates unique constraint' 'the auto release replayed' "$writer" -f - \
  <<<"$(promotion "$relw" "$listing_b" '' '' "t-w1-a:$(imp 181):1:$(rec 340)" "t-wb-a:$(imp 183):2:$(rec 342)")"
expect 1 'the replay finds its release published' "$writer" -c "EXECUTE published('flac-owner', '$env', '$shared', 't-wb-a')"
refused 23514 "track is not this import's selected position" 'A placed after B' "$writer" -f - \
  <<<"$(promotion "$relw" "$listing_a" '' '' "t-w1-z:$(imp 181):1:$(rec 340)" "t-wa-z:$(imp 182):2:$(rec 341)")"
stage 31 "$(imp 181)"; stage 32 "$(imp 182)"; stage 33 "$(imp 183)"
expect '' 'the old release statement' "$writer" -c "EXECUTE release(ARRAY['t-w1-a', 't-wb-a'])"
[[ $(fingerprint) == "$after" ]] || fail 'a stale replay changed a row'
echo "stale replay: the same release (23505 on its ticket; published reads 1), A placed after B (23514), restaging W1, A and B, and the old release statement changed no row"

# The pre-existing pinned conflict stays unresolved.
deliver 41 "$(imp 191)" t-yb "$rely" 1 "$(rec 332)" pcm-yb
stage 41 "$(imp 191)"
out=$(as "$writer" -f - <<<"$(promotion "$rely" "[[1, 1, \"$(rec 332)\"]]" '' '' "t-yb:$(imp 191):1:$(rec 332)")")
[[ $out == $'1\nrolled back' ]] || fail "the pinned conflict: $out"
[[ $(run -c "SELECT count(*) FROM public.tracks WHERE release_id = '$rely'") == 0 ]] || fail 'Y gained a track'
echo "pinned conflict: with two immutable originals for Y position 1, the staged delivery fails the existing reference check and rolls back; both originals stay"

# ---- Rollback with pending state: A refused and kept, V1 waiting for V2.
deliver 51 "$(imp 201)" t-v1 "$relv" 1 "$(rec 350)" pcm-v1
pin "$(imp 176)" "$relv" 1 "$(rec 350)" pcm-v1
pin "$(imp 177)" "$relv" 2 "$(rec 351)" pcm-v2
stage 51 "$(imp 201)"
pending=$(staged_refs) w_play=$(as "$app" -c "$(play "$track_wb")") state=$(fingerprint)
start=$(date +%s%N)
run -f "$rollback" >/dev/null
echo "rollback: restored the 0109 functions in $(ms "$start") ms"
[[ $(fn_md5) == "$md5_0109" && $(fn_acl) == "$acl" ]] || fail 'the rollback did not restore the functions and their grants'
[[ $(fingerprint) == "$state" && $(staged_refs) == "$pending" ]] || fail 'the rollback changed a row'
[[ $(deletable 32 "$(imp 182)") == 'f f f ' ]] || fail "after rollback A is not protected: $(deletable 32 "$(imp 182)")"
[[ $(as "$app" -c "$(play "$track_wb")") == "$w_play" ]] || fail 'B changed'
refused 23514 "track is not this import's selected position" 'staging after rollback' "$writer" \
  -c "EXECUTE stage('flac-owner', '$(imp 201)', $until)"
echo "rollback: every row and staged reference stays; A's object still refuses deletion and the old unlink cannot unstage it; B plays; staging is refused as before"

start=$(date +%s%N)
run -1 -f "$staging" >/dev/null
echo "reapply: the staging migration applied again in $(ms "$start") ms"
[[ $(fn_md5) == "$md5_0121" && $(staged_refs) == "$pending" ]] || fail 'the reapply did not restore staging'
deliver 52 "$(imp 202)" t-v2 "$relv" 2 "$(rec 351)" pcm-v2
stage 52 "$(imp 202)"
out=$(as "$writer" -f - <<<"$(promotion "$relv" "[[1, 1, \"$(rec 350)\"], [1, 2, \"$(rec 351)\"]]" '' '' \
  "t-v1:$(imp 201):1:$(rec 350)" "t-v2:$(imp 202):2:$(rec 351)")")
[[ $out == $'1\n1\ncommitted' ]] || fail "V: $out"
[[ $(deletable 32 "$(imp 182)") == 'f t t ' ]] || fail "after reapply A cannot be unstaged: $(deletable 32 "$(imp 182)")"
expect t 'unstaging A' "$app" -c "EXECUTE unstage('flac-owner', '$env', '$shared', '$(imp 182)')"
expect f 'unstaging A again' "$app" -c "EXECUTE unstage('flac-owner', '$env', '$shared', '$(imp 182)')"
echo "reapply: V1, staged before the rollback, released with V2 in one commit; A is unstaged on the API login (t, then f)"

[[ $(as "$app" -c "$(play "$prior_track")") == "$prior_play" ]] || fail 'the prior single changed'
[[ $(old_state) == "$old" ]] || fail 'the old flow rows changed'
echo "old reads: the prior single plays as before; X's held tracks, Y's originals and every pre-upgrade object and decoded binding are unchanged"

# No pending reference outlives its import's promotion or cleanup.
[[ $(run -c "SELECT string_agg(r.object_id::text, ' ') FROM public.storage_validated_digest_references r
      WHERE NOT EXISTS (SELECT FROM public.tracks t WHERE t.id = r.reference_id)
        AND NOT EXISTS (SELECT FROM public.flac_release_artwork a WHERE a.reference_id = r.reference_id)") == "$(obj 41)" ]] \
  || fail "pending references left: $(staged_refs)"
[[ $(run -c 'BEGIN' -c "SELECT public.flac_import_unlink('flac-owner', '$env', '$shared', '$track_u')" -c "$(lapse 45)" \
     -c "$(admit_delete 45)" -c 'ROLLBACK' | tr '\n' ' ') == 't t ' ]] || fail "removing U's track left its object kept"
echo "no leak: the only pending reference left is Y's refused delivery, which waits on reference selection; every promoted import's staged reference went with its promotion, so removing U's track frees its object (rolled back)"
echo 'flac import staging proof passed'
