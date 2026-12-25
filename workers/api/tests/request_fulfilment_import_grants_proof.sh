#!/usr/bin/env bash
# Exercise grant withdrawal after imports drain, retry and reapplication.
# Published tracks must remain playable. Rollback requires withdrawal.
# Storage objects stand in for uploads. Steps outside the database are simulated.
# shellcheck disable=SC2016 # Dollar parameters in single quotes are SQL's.
set -euo pipefail

: "${DATABASE_URL:?DATABASE_URL (disposable Postgres) is required}"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
fixture="$root/workers/api/tests/fixtures/flac_import_fixture.sql"
migration=$(printf '%s\n' "$root"/migrations/*_flac_import_identity.sql)
rollback="$root/workers/api/tests/fixtures/flac_import_identity_rollback.sql"
# The grants and the migrations' runtime grants are named for production,
# where the API logs in as its runtime role.
db=nntunev2_production
writer=nntune_fulfilment_ingest_production
app=nntune_launch_runtime
other=nntune_fulfilment_proof_other
password=disposable-fulfilment-proof
url_base="${DATABASE_URL%%\?*}"
url="${url_base%/*}/$db${DATABASE_URL:${#url_base}}"
# The deploy's migrator URL names the production database.
lane_url="${url_base%/*}/$db"
host=$(python3 -I -c 'import sys, urllib.parse; print(urllib.parse.urlsplit(sys.argv[1]).hostname)' "$DATABASE_URL")
work="$(mktemp -d)"
proof="grants-${work##*/}"
export PGOPTIONS='-c search_path=public,pg_catalog -c client_min_messages=warning'

admin() { psql "$DATABASE_URL" -X -q -v ON_ERROR_STOP=1 "$@"; }
run() { psql "$url" -X -q -At -v ON_ERROR_STOP=1 "$@"; }
fail() { printf 'request fulfilment import grants proof: %s\n' "$*" >&2; exit 1; }
cleanup() {
  if [[ -n ${roles:-} ]]; then
    # Let our own clients finish on failure. Never disconnect another waiter.
    wait
    admin -c "DROP DATABASE IF EXISTS $db" -c "DROP ROLE IF EXISTS $app, $writer, $other" >/dev/null
  fi
  rm -rf "$work"
}
trap cleanup EXIT
ms() { echo $(( ($(date +%s%N) - $1) / 1000000 )); }

# The caller's statements, as request fulfilment sends them.
cat >"$work/statements.sql" <<'SQL'
PREPARE record(text, text, text, text, text, text, int4, int4, text, bytea, int8, text, text, bytea, text,
               bytea, int8, bytea, int4, int2, int2, int4, int8, text, bytea) AS
SELECT public.flac_import_record($1, $2::text::uuid, $3::text::uuid, $4::text::uuid, $5,
                 $6::text::uuid, $7, $8, $9::text::uuid, $10, $11, $12::text::jsonb, $13::text::jsonb,
                 $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25);
PREPARE picture(text, text, int2, bytea, int8) AS
SELECT public.flac_import_record_picture($1, $2::text::uuid, $3, $4, $5);
PREPARE job(text, text) AS
WITH owner AS MATERIALIZED (SELECT id FROM public.users
                   WHERE id = $2 AND role = 'admin' AND deleting_at IS NULL)
                 INSERT INTO public.ingest_jobs (id, user_id, idempotency_key, status)
                 SELECT $1, id, $1, 'done' FROM owner RETURNING accepted_seq;
PREPARE track(text, int4, int4, text, int4, text) AS
INSERT INTO public.tracks (release_id, medium_no, track_no, mbid, duration_ms, title)
             VALUES ($1::text::uuid, $2, $3, $4::text::uuid, $5, $6)
             ON CONFLICT (release_id, medium_no, track_no) DO NOTHING;
PREPARE lock(text, int4, int4) AS
SELECT id::text FROM public.tracks
                 WHERE (release_id, medium_no, track_no) = ($1::text::uuid, $2, $3)
                 FOR NO KEY UPDATE;
PREPARE publish(text, text, text, int8) AS
SELECT public.flac_import_publish($1, $2::text::uuid, $3::text::uuid,
                     to_timestamp($4::bigint::double precision))::text;
PREPARE source(text, text, int8, text, text, text) AS
INSERT INTO public.catalogue_s3_sources AS current (track_id, source_job_id, accepted_seq, object_id)
             VALUES ($1::text::uuid, $2, $3, $4::text::uuid)
             ON CONFLICT (track_id) DO UPDATE
                 SET source_job_id = EXCLUDED.source_job_id,
                     accepted_seq = EXCLUDED.accepted_seq,
                     object_id = EXCLUDED.object_id
             WHERE current.accepted_seq < 0 AND EXISTS (
                 SELECT FROM public.storage_validated_digest_winners prior
                 WHERE prior.object_id = current.object_id
                   AND (prior.environment_id, prior.library_id) = ($5::text::uuid, $6::text::uuid))
             RETURNING 1;
PREPARE hold(text, text) AS
UPDATE public.catalogue_s3_sources SET accepted_seq = -accepted_seq
     WHERE track_id = $1::text::uuid AND source_job_id = $2 AND accepted_seq > 0;
PREPARE release(text[]) AS
UPDATE public.catalogue_s3_sources SET accepted_seq = -accepted_seq
     WHERE source_job_id = ANY($1::text[]) AND accepted_seq < 0
     RETURNING track_id::text, source_job_id;
PREPARE link(text, text, int2, int8) AS
SELECT public.flac_import_link_artwork($1, $2::text::uuid, $3,
                 to_timestamp($4::bigint::double precision))::text;
PREPARE held(text, text, bytea, int8) AS
SELECT 1 FROM public.storage_validated_digest_winners
             WHERE (environment_id, library_id, plaintext_sha256, plaintext_bytes)
                 = ($1::text::uuid, $2::text::uuid, $3, $4)
               AND deleting_at IS NULL
             UNION ALL
             SELECT 1 FROM public.storage_digest_reservations
             WHERE (environment_id, library_id, plaintext_sha256, plaintext_bytes)
                 = ($1::text::uuid, $2::text::uuid, $3, $4)
               AND expires_at > clock_timestamp()
             LIMIT 1;
PREPARE locate(text, text, text, text, text) AS
INSERT INTO public.storage_s3_locator_intents (object_id, root_version_id, s3_bucket, s3_key, s3_version_id)
         VALUES ($1::text::uuid, $2::text::uuid, $3, $4, $5);
-- The caller's reads of new-import tables today: the pinned original lookup,
-- which the API login runs, and the writer's reference and decoded audio reads.
PREPARE reference_at(text, int8, int8, text, text, text, int8, text) AS
SELECT CASE WHEN count(*) > 0 THEN
                    bool_and(i.recording_id IS NOT DISTINCT FROM $8::text::uuid)
                    AND count(DISTINCT (i.decoded_sha256, i.sample_rate, i.bits_per_sample,
                            i.channel_count, i.channel_mask, i.sample_count)) = 1
                    AND bool_or((i.received_sha256, i.received_bytes) = (decode($6, 'hex'), $7))
                    END
             FROM public.flac_imports i
             WHERE i.release_id = $1::text::uuid AND (i.medium_no, i.track_no) = ($2, $3)
               AND (i.environment_id, i.library_id) = ($4::text::uuid, $5::text::uuid)
               AND i.rejected_reason IS NULL
               AND jsonb_typeof(i.metadata -> 'reference') = 'object'
               AND NOT EXISTS (SELECT FROM public.flac_imports w
             WHERE (w.environment_id, w.library_id, w.release_id, w.medium_no, w.track_no)
                 = (i.environment_id, i.library_id, i.release_id, i.medium_no, i.track_no)
               AND w.rejected_reason IS NULL
               AND w.metadata -> 'reference' -> 'withdraws' ? i.import_id::text);
PREPARE approved_today(text, text, text) AS
SELECT i.medium_no, i.track_no, i.decoded_sha256, i.sample_rate, i.bits_per_sample,
                    i.channel_count, i.channel_mask, i.sample_count, i.recording_id::text
             FROM public.flac_imports i
             WHERE i.release_id = $1::text::uuid
               AND (i.environment_id, i.library_id) = ($2::text::uuid, $3::text::uuid)
               AND i.rejected_reason IS NULL
               AND jsonb_typeof(i.metadata -> 'reference') = 'object'
               AND NOT EXISTS (SELECT FROM public.flac_imports w
             WHERE (w.environment_id, w.library_id, w.release_id, w.medium_no, w.track_no)
                 = (i.environment_id, i.library_id, i.release_id, i.medium_no, i.track_no)
               AND w.rejected_reason IS NULL
               AND w.metadata -> 'reference' -> 'withdraws' ? i.import_id::text);
SQL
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
cat >>"$work/statements.sql" <<SQL
PREPARE published(text, text, text, text) AS SELECT 1 $published AND j.id = \$4;
PREPARE audio_today(text, text, text, text) AS
SELECT d.decoded_sha256, d.sample_rate, d.bits_per_sample, d.channel_count,
                        d.channel_mask, d.sample_count
                 FROM public.flac_decoded_objects d
                 WHERE d.retired_at IS NULL
                   AND d.object_id = (SELECT w.object_id $published AND j.id = \$4 LIMIT 1);
SQL
# Playback alone, which needs no new-import object.
printf 'PREPARE play(text, text, text, int8, text, text, text, text) AS\n%s;\n' \
  "$(<"$root/workers/api/src/private_catalogue_read.sql")" | tee -a "$work/statements.sql" >"$work/play.sql"
# The writer's two reads as these grants serve them: the same columns, from the views.
cat >"$work/views.sql" <<SQL
PREPARE approved(text, text, text) AS
SELECT i.medium_no, i.track_no, i.decoded_sha256, i.sample_rate, i.bits_per_sample,
                    i.channel_count, i.channel_mask, i.sample_count, i.recording_id::text
             FROM public.request_fulfilment_references i
             WHERE i.release_id = \$1::text::uuid
               AND (i.environment_id, i.library_id) = (\$2::text::uuid, \$3::text::uuid);
PREPARE audio(text, text, text, text) AS
SELECT d.decoded_sha256, d.sample_rate, d.bits_per_sample, d.channel_count,
                        d.channel_mask, d.sample_count
                 FROM public.request_fulfilment_decoded d
                 WHERE d.retired_at IS NULL
                   AND d.object_id = (SELECT w.object_id $published AND j.id = \$4 LIMIT 1);
SQL

# Every grant, trigger, view and function that decides what a role may do here.
privileges() {
  run -c "SELECT kind || ' ' || name || ' ' || coalesce(def, '') FROM (
    SELECT 'database' AS kind, datname::text AS name, datacl::text AS def FROM pg_database WHERE datname = current_database()
    UNION ALL SELECT 'schema', nspname::text, nspacl::text FROM pg_namespace WHERE nspname = 'public'
    UNION ALL SELECT 'relation', c.oid::regclass::text, c.relkind::text || ' ' || coalesce(c.relacl::text, '')
      FROM pg_class c WHERE c.relnamespace = 'public'::regnamespace
    UNION ALL SELECT 'column', a.attrelid::regclass || '.' || a.attname, a.attacl::text
      FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid
      WHERE c.relnamespace = 'public'::regnamespace AND a.attacl IS NOT NULL
    UNION ALL SELECT 'view', c.oid::regclass::text, pg_get_viewdef(c.oid)
      FROM pg_class c WHERE c.relnamespace = 'public'::regnamespace AND c.relkind = 'v'
    UNION ALL SELECT 'trigger', t.tgrelid::regclass || '.' || t.tgname, pg_get_triggerdef(t.oid) || ' ' || t.tgenabled::text
      FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid
      WHERE NOT t.tgisinternal AND c.relnamespace = 'public'::regnamespace
    UNION ALL SELECT 'function', p.oid::regprocedure::text, md5(pg_get_functiondef(p.oid)) || ' ' || coalesce(p.proacl::text, '')
      FROM pg_proc p WHERE p.pronamespace = 'public'::regnamespace AND p.prokind IN ('f', 'p')
  ) s" | LC_ALL=C sort
}

# Each privilege the writer holds on a public relation, directly or through PUBLIC.
writer_privileges() {
  run -c "SELECT c.oid::regclass || ' ' || p FROM pg_class c
    CROSS JOIN unnest(ARRAY['SELECT', 'INSERT', 'UPDATE', 'DELETE', 'TRUNCATE', 'REFERENCES', 'TRIGGER']) p
    WHERE c.relnamespace = 'public'::regnamespace AND c.relkind IN ('r', 'p', 'v', 'm', 'f')
      AND CASE WHEN p IN ('SELECT', 'INSERT', 'UPDATE', 'REFERENCES')
               THEN has_any_column_privilege('$writer', c.oid, p) ELSE has_table_privilege('$writer', c.oid, p) END" \
    | LC_ALL=C sort
}

# One login per call, as the Workers connect, with the caller's statements prepared.
as() {
  local role=$1; shift
  PGPASSWORD=$password psql "$url" -X -q -At -v ON_ERROR_STOP=1 -v VERBOSITY=verbose -c "\\connect - $role" \
    -f "$work/statements.sql" "$@"
}
# expect WANT LABEL ROLE ARGS: the login's output matches the WANT pattern.
expect() {
  local want=$1 label=$2 got
  shift 2
  got=$(as "$@") || fail "$label failed"
  # shellcheck disable=SC2053 # WANT is a pattern.
  [[ $got == $want ]] || fail "$label: $got"
}
# denied ROLE STATE STATEMENT [MESSAGE]: the login is refused with that SQLSTATE.
denied() {
  local role=$1 state=$2 statement=$3 out
  if out=$(as "$role" -c "$statement" 2>&1); then fail "$role ran: $statement"; fi
  [[ $out == *"ERROR:  $state: ${4:-}"* ]] || fail "$role expected $state ${4:-}: $statement: $out"
}
# deploy SETTING [OID]: the production deploy's grants step, with REQUEST_FULFILMENT_PRODUCTION_IMPORTS
# set to SETTING. The disposable server has no TLS, so only the step's verify-full is lifted.
deploy() {
  REQUEST_FULFILMENT_MIGRATOR_URL=$lane_url REQUEST_FULFILMENT_DB_HOST=$host REQUEST_FULFILMENT_DB_OID=${2:-$oid} \
    REQUEST_FULFILMENT_RUNTIME_LOGIN=$app REQUEST_FULFILMENT_IMPORTS=$1 python3 -I - "$root/.github/scripts" "$proof" <<'PY'
import os, sys
sys.path.insert(0, sys.argv[1])
import request_fulfilment_database as step
connection_env = step.connection_env
step.connection_env = lambda url: {**connection_env(url), "PGAPPNAME": sys.argv[2]}
checked = step.normalize_url
step.normalize_url = lambda raw, database: checked(raw, database).replace("sslmode=verify-full", "sslmode=disable")
sys.exit(step.main(["production"], os.environ))
PY
}
# deployed SETTING LABEL: the deploy succeeds.
deployed() {
  local start out
  start=$(date +%s%N)
  out=$(deploy "$1" 2>&1) || fail "$2: $out"
  echo "$2: $out ($(ms "$start") ms)"
}
# same STATE LABEL: every privilege matches those saved as STATE.
same() { privileges | diff "$work/$1.privileges" - >&2 || fail "$2: the privileges differ from $1"; }
# refused SETTING STATE LABEL [OID]: the deploy is refused and changes no privilege.
refused() {
  local out
  if out=$(deploy "$1" "${4:-}" 2>&1); then fail "$3 was applied"; fi
  [[ $out == *'Request fulfilment grants refused. Reconcile before retrying.'* ]] || fail "$3: $out"
  same "$2" "$3"
}
# wait_for QUERY: the query's first non-empty answer within ten seconds.
wait_for() {
  local got
  for _ in {1..100}; do
    got=$(run -c "$1") || fail "query failed while waiting for: $1"
    if [[ -n $got ]]; then printf '%s\n' "$got"; return; fi
    sleep 0.1
  done
  fail "timed out waiting for: $1"
}
reference_refused='request fulfilment may not record reference audio'
scope_refused='request fulfilment imports only into the ownerless catalogue'

env=f1ac0000-0000-4000-8000-000000000001
shared=f1ac0000-0000-4000-8000-000000000011
member_lib=f1ac0000-0000-4000-8000-000000000012
release=f1ac0000-0000-4000-8000-000000000201
member_release=f1ac0000-0000-4000-8000-000000000202
recording=f1ac0000-0000-4000-8000-000000000300
reference_import=f1ac0000-0000-4000-8000-000000000150
delivery=f1ac0000-0000-4000-8000-000000000101
member_import=f1ac0000-0000-4000-8000-000000000102
member_reference=f1ac0000-0000-4000-8000-000000000151
self_approved=f1ac0000-0000-4000-8000-000000000103
trespass=f1ac0000-0000-4000-8000-000000000104
late=f1ac0000-0000-4000-8000-000000000105
ticket='proof-ticket-1'
job="$ticket-f1ac0000-0000-4000-8000-000000000901"
until=$(( $(date +%s) + 3600 ))
# record(principal, library, import, job, release, metadata, stored label, stored bytes): the tone's evidence.
record() {
  printf "EXECUTE record('%s', '%s', '%s', '%s', '%s', '%s', 1, 1, '%s', sha256('received-%s'), 43918,
    '{\"kind\": \"proof\"}', '%s', NULL, NULL, sha256('%s'), %s, sha256('pcm-tone'), 44100, 16, 2, -1, 79380,
    'chromaprint/1', sha256('fp-tone'));" "$1" "$env" "$2" "$3" "$4" "$5" "$recording" "$3" "$6" "$7" "$8"
}
reference='{"reference": {"licence": "CC0-1.0", "source": "independent original"}}'
delivered="{\"ticket\": \"$ticket\", \"proof\": null}"
# A completed upload of these bytes under this principal and job, as the
# storage layer leaves it: object n, generation, map, inventory and session.
stored() {
  run -f "$fixture" -c "SELECT pg_temp.stored($1, '$2'::uuid, '$3', '$4', sha256('$5'), $6)" >/dev/null
}
# The caller's completion records where the object lives.
locate() {
  local n=$1 object generation
  object=$(printf 'f1ac0000-0000-4000-8000-%012d' $((1000 + n)))
  generation=$(printf 'f1ac0000-0000-4000-8000-%012d' $((2000 + n)))
  as "$writer" -c "EXECUTE locate('$object', 'f1ac0000-0000-4000-8000-000000000003', 'flac-fixture',
    'media/' || encode(uuid_send('$object'), 'hex') || '/' || encode(uuid_send('$generation'), 'hex'), 'media-$n')"
}
play() {
  printf "EXECUTE play('%s', '%s', '%s', NULL, 'f1ac0000-0000-4000-8000-000000000002', 'flac-fixture', NULL, NULL)" \
    "$1" "$env" "$shared"
}
# One publication attempt in one READ COMMITTED transaction, ended by the given statements.
publish() {
  cat <<SQL
BEGIN ISOLATION LEVEL READ COMMITTED;
SET LOCAL transaction_timeout = '10s';
EXECUTE job('$ticket', 'flac-owner') \gset seq_
EXECUTE track('$release', 1, 1, '$recording', 1800, 'Tone');
EXECUTE lock('$release', 1, 1) \gset track_
EXECUTE publish('flac-owner', '$delivery', :'track_id', $until);
$1
SQL
}

admin -c "CREATE ROLE $app LOGIN CONNECTION LIMIT 10 PASSWORD '$password'" \
  -c "CREATE ROLE $writer LOGIN NOINHERIT CONNECTION LIMIT 6 PASSWORD '$password'" \
  -c "CREATE DATABASE $db" >/dev/null
roles=created
oid=$(run -c 'SELECT oid FROM pg_database WHERE datname = current_database()')
start=$(date +%s%N)
for f in "$root"/migrations/*.sql; do
  [[ $f == "$migration" ]] && break
  run -f "$f" >/dev/null
done
run -f "$root/workers/api/src/ingest_session_part_schema.sql" -f "$root/workers/api/src/ingest_session_completion_schema.sql" >/dev/null
# No migration grants the API role these base tables, so its playback reads are granted here.
run -c "GRANT SELECT ON public.tracks, public.storage_validated_digest_winners, public.storage_validated_digest_references,
  public.storage_library_namespaces, public.storage_object_intents, public.storage_digest_map_intents,
  public.storage_digest_inventory_intents TO $app"
echo "base: every migration before 0110 and the upload session schema in $(ms "$start") ms"

# Before migration 0110 a deploy grants request fulfilment as before and refuses new imports.
deployed '' 'before 0110, an ordinary deploy'
privileges >"$work/early.privileges"
refused true early 'new imports before 0110'
echo 'before 0110: switching new imports on was refused and changed nothing'

start=$(date +%s%N)
run -f "$migration" >/dev/null
run -f "$fixture" -c 'SELECT pg_temp.seed_scopes()' >/dev/null
echo "0110: applied in $(ms "$start") ms; Workers ready (simulated: the deploy ships them before its grants step)"

# Before: an ordinary deploy leaves new imports withdrawn.
deployed '' 'before, an ordinary deploy'
privileges >"$work/original.privileges"
writer_privileges >"$work/original.writer"
denied "$writer" 42501 "$(record flac-owner "$shared" "$delivery" "$job" "$release" "$delivered" stored-1 40001)"
denied "$writer" 42501 "EXECUTE approved_today('$release', '$env', '$shared')"
denied "$writer" 42501 "EXECUTE audio_today('flac-owner', '$env', '$shared', '$ticket')"
denied "$writer" 42501 "EXECUTE publish('flac-owner', '$delivery', '$delivery', $until)"
denied "$writer" 42501 "EXECUTE link('flac-owner', '$delivery', 3, $until)"
echo 'before: the writer was refused (42501) recording, reading references and decoded audio, publishing and linking'

deployed true 'grants, new imports switched on'
privileges >"$work/granted.privileges"
echo "grants: $(comm -13 "$work/original.privileges" "$work/granted.privileges" | wc -l) privilege lines added or changed, $(comm -23 "$work/original.privileges" "$work/granted.privileges" | wc -l) replaced"
# The writer gains reads of the two views and no other relation privilege.
writer_privileges >"$work/granted.writer"
[[ $(comm -3 "$work/original.writer" "$work/granted.writer") == \
   $'\trequest_fulfilment_decoded SELECT\n\trequest_fulfilment_references SELECT' ]] \
  || fail "the writer's relation privileges changed: $(comm -3 "$work/original.writer" "$work/granted.writer")"
echo "grants: of every relation privilege, the writer gained only SELECT on the two views ($(wc -l <"$work/granted.writer") held)"
expect 'request_fulfilment_decoded|object_id,decoded_sha256,sample_rate,bits_per_sample,channel_count,channel_mask,sample_count,retired_at
request_fulfilment_references|environment_id,library_id,release_id,medium_no,track_no,decoded_sha256,sample_rate,bits_per_sample,channel_count,channel_mask,sample_count,recording_id' \
  'the columns the writer can read' "$writer" -c "SELECT table_name, string_agg(column_name, ',' ORDER BY ordinal_position)
    FROM information_schema.columns WHERE table_name LIKE 'request\_fulfilment\_%' GROUP BY 1 ORDER BY 1"
echo 'grants: the writer reads exactly the decoded identity per object and the reference identity per position'
echo 'caller: enabled after the grants (simulated by the writer statements below)'

# A pinned original, looked up and recorded on the API login with 0110's grants, never on the writer.
# A pattern: the doubled backslash matches the one bytea prints.
reference_audio="1|1|\\\\x$(printf 'pcm-tone' | sha256sum | cut -c1-64)|44100|16|2|-1|79380"
pinned="EXECUTE reference_at('$release', 1, 1, '$env', '$shared', encode(sha256('received-$reference_import'), 'hex'), 43918, '$recording')"
expect '' 'the pinned lookup before recording' "$app" -c "$pinned"
expect t 'the API login recording the reference' "$app" \
  -c "$(record flac-owner "$shared" "$reference_import" "reference-$reference_import" "$release" "$reference" reference-1 40101)"
expect t 'the pinned lookup after recording' "$app" -c "$pinned"
denied "$writer" 42501 "$pinned"
expect "$reference_audio|$recording" 'the reference read' "$writer" -f "$work/views.sql" -c "EXECUTE approved('$release', '$env', '$shared')"
denied "$writer" 42501 "EXECUTE approved_today('$release', '$env', '$shared')"
echo 'reference: the API login looked up and recorded a pinned reference; the writer read it through the reference view and not the import table'

# Record the delivery and its cover in one transaction, before any upload.
start=$(date +%s%N)
expect t 'record' "$writer" -c 'BEGIN ISOLATION LEVEL READ COMMITTED' -c "SET LOCAL transaction_timeout = '10s'" \
  -c "$(record flac-owner "$shared" "$delivery" "$job" "$release" "$delivered" stored-1 40001)" \
  -c "EXECUTE picture('flac-owner', '$delivery', 3, sha256('cover-1'), 512)" -c COMMIT
echo "record: the writer recorded the delivery and its cover in $(ms "$start") ms"
expect '' 'held before the upload' "$writer" -c "EXECUTE held('$env', '$shared', sha256('stored-1'), 40001)"

# Publication before the upload finds no object; the caller rolls back its ticket.
expect '' 'publication before the upload' "$writer" -f - <<<"$(publish 'ROLLBACK;')"
[[ $(run -c "SELECT count(*) FROM public.ingest_jobs WHERE id = '$ticket'") == 0 ]] || fail 'the empty publication left its ticket'
echo 'upload first: publication found no object and rolled back, leaving no ticket'

stored 1 "$shared" flac-owner "$job" stored-1 40001
locate 1
expect 1 'held after the upload' "$writer" -c "EXECUTE held('$env', '$shared', sha256('stored-1'), 40001)"
object=f1ac0000-0000-4000-8000-000000001001
# A transaction lost after publication leaves nothing, and the retry publishes held.
expect "$object" 'the interrupted publication' "$writer" -f - <<<"$(publish 'ROLLBACK;')"
[[ $(run -c "SELECT count(*) FROM public.flac_import_tracks") == 0 ]] || fail 'the interrupted publication left a binding'
start=$(date +%s%N)
expect "$object"$'\n1' 'publication' "$writer" -f - <<<"$(publish "EXECUTE source(:'track_id', '$ticket', :seq_accepted_seq, '$object', '$env', '$shared');
EXECUTE hold(:'track_id', '$ticket');
COMMIT;")"
echo "publish: after the upload, the writer lost one attempt and published the retry held in $(ms "$start") ms"
track=$(run -c "SELECT id FROM public.tracks WHERE (release_id, medium_no, track_no) = ('$release', 1, 1)")
[[ $(run -c "SELECT accepted_seq < 0 FROM public.catalogue_s3_sources WHERE track_id = '$track'") == t ]] || fail 'not held'
expect '' 'a held track playing' "$app" -c "$(play "$track")"
expect 1 'published' "$writer" -c "EXECUTE published('flac-owner', '$env', '$shared', '$ticket')"
expect "${reference_audio#1|1|}" 'audio' "$writer" -f "$work/views.sql" -c "EXECUTE audio('flac-owner', '$env', '$shared', '$ticket')"
denied "$writer" 42501 "EXECUTE audio_today('flac-owner', '$env', '$shared', '$ticket')"
echo 'held: the track is held out of playback; the writer reads its ticket, and the decoded audio it plays through the decoded view'

stored 2 "$shared" flac-owner proof-cover cover-1 512
expect 1 'held cover' "$writer" -c "EXECUTE held('$env', '$shared', sha256('cover-1'), 512)"
cover=$(as "$writer" -c "EXECUTE link('flac-owner', '$delivery', 3, $until)")
[[ $cover =~ ^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$ ]] || fail "link: $cover"
expect "$cover" 'the link replay' "$writer" -c "EXECUTE link('flac-owner', '$delivery', 3, $until)"
echo 'artwork: the writer linked the cover; the replay returned the same link'

expect "$track|$ticket" 'release' "$writer" -c "EXECUTE release(ARRAY['$ticket'])"
expect '' 'the release replay' "$writer" -c "EXECUTE release(ARRAY['$ticket'])"
start=$(date +%s%N)
expect "$track|$object|"* 'play' "$app" -c "$(play "$track")"
echo "release: the writer released the ticket once; the API login played the track in $(ms "$start") ms"

# A member's import through the API login, as before: one cover linked, one not yet.
expect t 'the member import' "$app" \
  -c "$(record flac-member "$member_lib" "$member_import" member-job "$member_release" '{}' stored-m 40201)"
expect '' 'the member covers' "$app" -c "EXECUTE picture('flac-member', '$member_import', 3, sha256('cover-m3'), 256)" \
  -c "EXECUTE picture('flac-member', '$member_import', 4, sha256('cover-m4'), 257)"
stored 11 "$member_lib" flac-member member-job stored-m 40201
stored 12 "$member_lib" flac-member member-cover-3 cover-m3 256
stored 13 "$member_lib" flac-member member-cover-4 cover-m4 257
member_track=$(run -f "$fixture" -c "SELECT pg_temp.track('$member_release', 1, 1)")
expect f1ac0000-0000-4000-8000-000000001011$'\n'????????-????-????-????-???????????? 'the member publication' "$app" \
  -c "EXECUTE publish('flac-member', '$member_import', '$member_track', $until)" -c "EXECUTE link('flac-member', '$member_import', 3, $until)"
expect t 'a member reference' "$app" \
  -c "$(record flac-member "$member_lib" "$member_reference" member-reference "$member_release" "$reference" reference-m 40301)"
member_object=f1ac0000-0000-4000-8000-000000001011
[[ $(run -c "SELECT string_agg(object_id::text, ' ' ORDER BY object_id) FROM public.flac_decoded_objects") == "$object $member_object" ]] \
  || fail 'shared and member decoded audio are not both present'
expect "$object|f" 'the decoded rows the writer sees' "$writer" \
  -c 'SELECT object_id, retired_at IS NOT NULL FROM public.request_fulfilment_decoded'
expect 0 "the member's decoded audio" "$writer" \
  -c "SELECT count(*) FROM public.request_fulfilment_decoded WHERE object_id = '$member_object'"
denied "$writer" 42501 "SELECT object_id, decoded_sha256 FROM public.flac_decoded_objects"
echo "decoded: with shared and member audio both decoded, the writer sees only the shared row and cannot read the table"

# The writer may not approve its own delivery, nor change or read a member's library.
denied "$writer" 42501 "$(record flac-owner "$shared" "$self_approved" "$job-2" "$release" "$reference" stored-1 40001)" \
  "$reference_refused"
expect "$reference_audio|$recording" 'the references after a refused self-approval' "$writer" -f "$work/views.sql" \
  -c "EXECUTE approved('$release', '$env', '$shared')"
expect '' "the member's reference" "$writer" -f "$work/views.sql" -c "EXECUTE approved('$member_release', '$env', '$member_lib')"
denied "$writer" 42501 "$(record flac-member "$member_lib" "$trespass" member-job-2 "$member_release" '{}' stored-m 40201)" \
  "$scope_refused"
denied "$writer" 42501 "EXECUTE picture('flac-member', '$member_import', 5, sha256('cover-x'), 99)" "$scope_refused"
denied "$writer" 42501 "EXECUTE publish('flac-member', '$member_import', '$member_track', $until)" "$scope_refused"
denied "$writer" 42501 "EXECUTE link('flac-member', '$member_import', 4, $until)" "$scope_refused"
echo "scope: the writer was refused (42501) recording its delivery as a reference, and recording, adding a cover, publishing or linking in a member's library; it sees no member reference"

for statement in "SELECT metadata FROM public.flac_imports" "SELECT 1 FROM public.flac_import_uploads" \
  "SELECT 1 FROM public.flac_import_tracks" "SELECT 1 FROM public.flac_release_artwork" \
  "INSERT INTO public.flac_imports (import_id) VALUES ('$delivery')" \
  "UPDATE public.flac_decoded_objects SET retired_at = now()" "DELETE FROM public.flac_import_tracks" \
  "SELECT public.flac_import_unlink('flac-owner', '$env', '$shared', '$track')" \
  "SELECT public.flac_import_verified('flac-owner', '$delivery')" \
  "SELECT public.flac_import_authorize('flac-owner', '$env', '$shared')" \
  "DROP VIEW public.request_fulfilment_references" "DROP VIEW public.request_fulfilment_decoded" \
  "ALTER TABLE public.flac_imports DISABLE TRIGGER request_fulfilment_import_scope" \
  "CREATE VIEW public.request_fulfilment_more AS SELECT 1" "UPDATE public.tracks SET id = id"; do
  denied "$writer" 42501 "$statement"
done
echo 'other changes: the writer was refused (42501) reading import metadata, uploads, bindings and artwork, changing new-import rows, unlinking, the internal checks, and changing the views, triggers, schema or tracks'

# The caller is disabled, and the import it had in flight drains before the withdrawal.
drained=f1ac0000-0000-4000-8000-000000000106
drain_job='proof-ticket-4-f1ac0000-0000-4000-8000-000000000904'
as "$writer" -c 'BEGIN' -c "$(record flac-owner "$shared" "$drained" "$drain_job" "$release" "$delivered" stored-4 40004)" \
  -c 'SELECT pg_sleep(2)' -c 'COMMIT' >/dev/null &
importer=$!
wait_for "SELECT pid FROM pg_stat_activity WHERE usename = '$writer' AND wait_event = 'PgSleep'" >/dev/null
echo 'caller: disabled (simulated: no new import starts); one import still in flight'
start=$(date +%s%N)
wait "$importer" || fail 'the import in flight failed'
[[ $(run -c "SELECT count(*) FROM public.flac_imports WHERE import_id = '$drained'") == 1 ]] || fail 'the import in flight was lost'
[[ $(run -c "SELECT count(*) FROM pg_stat_activity WHERE usename = '$writer'") == 0 ]] || fail 'a writer session remains'
[[ $(run -c 'SELECT count(*) FROM public.catalogue_s3_sources WHERE accepted_seq < 0') == 0 ]] || fail 'a track is still held'
echo "drain: the import in flight committed after $(ms "$start") ms; no writer session and no held track remain"

# The first withdrawal deploy loses its connection while a pinned lookup holds the import table.
as "$app" -c 'BEGIN' -c "SET LOCAL application_name = '$proof-reader'" \
  -c "$pinned" -c 'SELECT pg_sleep(30)' >/dev/null 2>&1 &
reader=$!
reader_query="SELECT pid FROM pg_stat_activity WHERE datname = current_database()
  AND usename = '$app' AND application_name = '$proof-reader' AND wait_event = 'PgSleep'"
reading=$(wait_for "SELECT ($reader_query)")
deploy '' >"$work/interrupted.out" 2>&1 &
deploying=$!
# A scalar subquery waits on no match and rejects multiple matches before signalling anyone.
interrupted=$(wait_for "SELECT pg_terminate_backend((
  SELECT a.pid FROM pg_stat_activity a JOIN pg_locks l ON l.pid = a.pid
  WHERE a.datname = current_database() AND a.usename = current_user AND a.application_name = '$proof'
    AND a.wait_event_type = 'Lock' AND $reading = ANY(pg_blocking_pids(a.pid))
    AND NOT l.granted AND l.relation = 'public.flac_imports'::regclass AND l.mode = 'AccessExclusiveLock'
))")
[[ $interrupted == t ]] || fail 'could not interrupt the withdrawal'
if wait "$deploying"; then fail 'the interrupted withdrawal finished'; fi
grep -q 'Request fulfilment grants refused' "$work/interrupted.out" || fail "interrupted: $(<"$work/interrupted.out")"
# Release the reader before inspecting views. Another queued lock can block pg_get_viewdef.
[[ $(run -c "SELECT pg_cancel_backend($reading) WHERE $reading = ($reader_query)") == t ]] || fail 'reader changed'
wait "$reader" || true
same granted 'the interrupted withdrawal'
echo 'interrupted: the withdrawal deploy lost its connection waiting on the import table; every grant stands'

deployed '' 'withdrawal, the retry'
same original 'the withdrawal'
writer_privileges | diff "$work/original.writer" - >&2 || fail "the withdrawal left the writer's privileges changed"
denied "$writer" 42501 "$(record flac-owner "$shared" "$late" "$job-3" "$release" "$delivered" stored-1 40001)"
denied "$writer" 42P01 'SELECT 1 FROM public.request_fulfilment_references'
denied "$writer" 42P01 'SELECT 1 FROM public.request_fulfilment_decoded'
denied "$writer" 42501 "EXECUTE audio_today('flac-owner', '$env', '$shared', '$ticket')"
denied "$writer" 42501 "EXECUTE link('flac-owner', '$delivery', 3, $until)"
echo 'withdrawal: the retry restored exactly the original privileges; the writer is refused again'
deployed false 'the next deploy, new imports off'
same original 'the next deploy'
echo 'persisted: the next deploy left new imports withdrawn'

# The drained import's upload completes, and the published track plays.
stored 4 "$shared" flac-owner "$drain_job" stored-4 40004
locate 4
expect 1 'held after the withdrawal' "$writer" -c "EXECUTE held('$env', '$shared', sha256('stored-4'), 40004)"
[[ $(run -c "SELECT decoded_sha256 = sha256('pcm-tone') FROM public.flac_import_uploads
  WHERE object_id = 'f1ac0000-0000-4000-8000-000000001004'") == t ]] || fail 'the completed upload was not labelled'
expect "$track|$object|"* 'play after the withdrawal' "$app" -c "$(play "$track")"
echo "unaffected: the drained import's upload completed with its decoded audio, the writer located and found it, and the published track plays"

# A deploy is refused, changing nothing, when another role can act as the writer or the
# writer as another role, against another database, or with any other setting.
admin -c "CREATE ROLE $other NOLOGIN" -c "GRANT $writer TO $other" >/dev/null
refused true original 'switching on while another role can act as the writer'
admin -c "REVOKE $writer FROM $other" -c "GRANT $other TO $writer" >/dev/null
refused true original 'switching on while the writer is a member of another role'
admin -c "REVOKE $other FROM $writer" >/dev/null
refused true original 'switching on against another database' $((oid + 1))
for setting in TRUE 1 yes on ' true' withdrawn; do
  refused "$setting" original "the setting '$setting'"
done
echo 'refused: a role acting as the writer, the writer in another role, another database and six other settings each changed nothing'

# Switching on again, beside an admin-only membership like the one a role that creates the writer keeps.
admin -c "GRANT $writer TO $other WITH ADMIN TRUE, INHERIT FALSE, SET FALSE" >/dev/null
deployed true 're-enabled'
same granted 're-enabling'
admin -c "DROP ROLE $other" >/dev/null
expect "$reference_audio|$recording" 'the reference read after reapply' "$writer" -f "$work/views.sql" \
  -c "EXECUTE approved('$release', '$env', '$shared')"
expect "${reference_audio#1|1|}" 'audio after reapply' "$writer" -f "$work/views.sql" \
  -c "EXECUTE audio('flac-owner', '$env', '$shared', '$ticket')"
expect "$cover" 'the link after reapply' "$writer" -c "EXECUTE link('flac-owner', '$delivery', 3, $until)"
echo 're-enabled: every privilege matches the first grants; the writer reads the reference, the decoded audio and its link again'

# The rollback of 0110 waits for a withdrawal, after which fulfilment deploys as before 0110.
if out=$(run -v discard_flac_import_rows=on -f "$rollback" 2>&1); then fail 'the rollback ran over the grants'; fi
[[ $out == *'view request_fulfilment_references depends on table flac_imports'* ]] || fail "rollback: $out"
same granted 'the refused rollback'
echo 'rollback: refused while the grants stand, changing nothing'
echo 'caller: disabled and drained (simulated: nothing in flight)'
deployed '' 'withdrawal before the rollback'
same original 'the withdrawal before the rollback'
start=$(date +%s%N)
run -v discard_flac_import_rows=on -f "$rollback" >/dev/null
echo "rollback: 0110 rolled back after the withdrawal in $(ms "$start") ms"
got=$(PGPASSWORD=$password psql "$url" -X -q -At -v ON_ERROR_STOP=1 -c "\\connect - $app" -f "$work/play.sql" \
  -c "$(play "$track")") || fail 'play after the rollback failed'
[[ $got == "$track|$object|"* ]] || fail "play after the rollback: $got"
deployed '' 'after the rollback, an ordinary deploy'
same early 'the deploy after the rollback'
refused true early 'new imports after the rollback'
echo 'after the rollback: the track plays, every privilege matches those before 0110, and switching new imports on was refused'
echo 'request fulfilment import grants proof passed'
