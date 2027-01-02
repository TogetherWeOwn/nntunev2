#!/usr/bin/env bash
# Use a disposable server for concurrent imports, interrupted retries,
# erasure, rollback with active writers and runtime grant checks.
set -euo pipefail

: "${DATABASE_URL:?DATABASE_URL (disposable Postgres) is required}"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
tests="$root/workers/api/tests"
migration=$(printf '%s\n' "$root"/migrations/*_flac_import_identity.sql)
fixture="$tests/fixtures/flac_import_fixture.sql"
rollback="$tests/fixtures/flac_import_identity_rollback.sql"
db=nntune_flac_import_proof
url_base="${DATABASE_URL%%\?*}"
url="${url_base%/*}/$db${DATABASE_URL:${#url_base}}"
work="$(mktemp -d)"
export PGOPTIONS='-c search_path=public,pg_catalog -c client_min_messages=warning'

admin() { psql "$DATABASE_URL" -X -q -v ON_ERROR_STOP=1 "$@"; }
run() { psql "$url" -X -q -At -v ON_ERROR_STOP=1 "$@"; }
fail() { printf 'flac import proof: %s\n' "$*" >&2; exit 1; }
cleanup() {
  if [[ -n ${CTL_PID:-} ]]; then kill "$CTL_PID" 2>/dev/null || true; fi
  wait 2>/dev/null || true
  admin -c "DROP DATABASE IF EXISTS $db WITH (FORCE)" >/dev/null 2>&1 || true
  if [[ -n ${runtime_role:-} ]]; then
    admin -c "DROP DATABASE IF EXISTS nntunev2_production WITH (FORCE)" -c "DROP ROLE nntune_launch_runtime" \
      >/dev/null 2>&1 || true
  fi
  rm -rf "$work"
}
trap cleanup EXIT

# The existing playback read lookup, wrapped per session after the fixture helpers.
cat >"$work/reads.sql" <<'SQL'
CREATE FUNCTION pg_temp.read_lookup(UUID, UUID, BYTEA, BIGINT, UUID, UUID, UUID, UUID, TIMESTAMPTZ, UUID, TIMESTAMPTZ)
RETURNS TABLE (object_id UUID, generation_id UUID, provider_configuration_version_id UUID, map_id UUID,
               root_version_id UUID, media_version TEXT, page_versions TEXT[], usable_until TIMESTAMPTZ)
LANGUAGE sql VOLATILE AS :'storage_digest_read_lookup_sql';
CREATE FUNCTION pg_temp.reads(lib UUID, track UUID) RETURNS UUID LANGUAGE sql AS $$
    SELECT l.object_id FROM public.storage_validated_digest_references r
    JOIN public.storage_validated_digest_winners w USING (object_id)
    JOIN public.storage_object_intents i USING (object_id)
    CROSS JOIN LATERAL pg_temp.read_lookup(r.environment_id, r.library_id, w.plaintext_sha256, w.plaintext_bytes,
        w.object_id, i.generation_id, w.root_version_id, r.reference_id, clock_timestamp() + interval '1 hour',
        i.provider_configuration_version_id, clock_timestamp() + interval '30 minutes') l
    WHERE (r.environment_id, r.library_id, r.reference_id) = (pg_temp.u(1), lib, track)
$$;
SQL
helpers=(-f "$fixture" -v storage_digest_read_lookup_sql="$(<"$root/workers/api/src/storage_digest_read_lookup.sql")"
  -f "$work/reads.sql")
sql() { run "${helpers[@]}" -c "$1"; }
# The existing playback read lookup, rolled back so it changes no deadline.
reads() { sql "BEGIN; SELECT pg_temp.reads(pg_temp.u($1), pg_temp.track(pg_temp.u($2), $3, $4)); ROLLBACK;"; }

# Every public relation, column, constraint, index, trigger and function, with grants.
schema_fingerprint() {
  run -c "SELECT kind || ' ' || name || ' ' || coalesce(def, '') FROM (
    SELECT 'relation' AS kind, c.oid::regclass::text AS name, c.relkind::text || ' ' || coalesce(c.relacl::text, '') AS def
      FROM pg_class c WHERE c.relnamespace = 'public'::regnamespace
    UNION ALL SELECT 'column', a.attrelid::regclass || '.' || a.attname,
           format_type(a.atttypid, a.atttypmod) || ' ' || a.attnotnull || ' ' || coalesce(pg_get_expr(d.adbin, d.adrelid), '')
      FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid
      LEFT JOIN pg_attrdef d ON (d.adrelid, d.adnum) = (a.attrelid, a.attnum)
      WHERE c.relnamespace = 'public'::regnamespace AND a.attnum > 0 AND NOT a.attisdropped
    UNION ALL SELECT 'constraint', conrelid::regclass || '.' || conname, pg_get_constraintdef(oid)
      FROM pg_constraint WHERE connamespace = 'public'::regnamespace
    UNION ALL SELECT 'index', indexrelid::regclass::text, pg_get_indexdef(indexrelid)
      FROM pg_index JOIN pg_class c ON c.oid = indexrelid WHERE c.relnamespace = 'public'::regnamespace
    UNION ALL SELECT 'trigger', tgrelid::regclass || '.' || tgname, pg_get_triggerdef(t.oid)
      FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid
      WHERE NOT t.tgisinternal AND c.relnamespace = 'public'::regnamespace
    UNION ALL SELECT 'function', p.oid::regprocedure::text, md5(pg_get_functiondef(p.oid)) || ' ' || coalesce(p.proacl::text, '')
      FROM pg_proc p WHERE p.pronamespace = 'public'::regnamespace AND p.prokind IN ('f', 'p')
  ) s ORDER BY 1"
}

# Copy every row of every pre-existing table, to prove none ever changes.
snapshot_legacy() {
  run -c "CREATE SCHEMA flac_proof; CREATE TABLE flac_proof.legacy (tbl TEXT, row TEXT)"
  run -c "SELECT format('INSERT INTO flac_proof.legacy SELECT %L, to_jsonb(t)::text FROM public.%I t;', relname, relname)
          FROM pg_class WHERE relnamespace = 'public'::regnamespace AND relkind IN ('r', 'p') ORDER BY relname" \
    | run >/dev/null
}
legacy_changed() {
  run -c "SELECT format('SELECT %L || '': '' || count(*) FROM (SELECT row FROM flac_proof.legacy WHERE tbl = %L
                         EXCEPT ALL SELECT to_jsonb(t)::text FROM public.%I t) d HAVING count(*) > 0;', tbl, tbl, tbl)
          FROM (SELECT DISTINCT tbl FROM flac_proof.legacy) l ORDER BY 1" | run
}

# A controller session holds an advisory lock that racing sessions wait on.
ctl() { local line; printf '%s\n' "$1" >&"${CTL[1]}"; read -r -t 20 -u "${CTL[0]}" line; [[ $line == "$2" ]] || fail "controller: $line"; }
declare -A pids
bg() {
  PGAPPNAME="flac-$1" psql "$url" -X -q -At -v ON_ERROR_STOP=1 -v VERBOSITY=verbose "${helpers[@]}" -c "$2" \
    >"$work/$1.out" 2>&1 &
  pids[$1]=$!
}
blocked() {
  run -c "DO \$\$ BEGIN FOR i IN 1..800 LOOP PERFORM pg_stat_clear_snapshot();
          IF EXISTS (SELECT FROM pg_stat_activity WHERE application_name = 'flac-$1'
                     AND cardinality(pg_blocking_pids(pid)) > 0) THEN RETURN; END IF;
          PERFORM pg_sleep(0.025); END LOOP; RAISE EXCEPTION 'flac-$1 never waited'; END \$\$"
}
finished() { wait "${pids[$1]}" || fail "$1 failed: $(<"$work/$1.out")"; }
refused() { if wait "${pids[$1]}"; then fail "$1 was not refused"; fi; grep -q "$2" "$work/$1.out" || fail "$1: $(<"$work/$1.out")"; }
held='SELECT pg_advisory_xact_lock_shared(7101);'

admin -c "DROP DATABASE IF EXISTS $db WITH (FORCE)" -c "CREATE DATABASE $db"
for f in "$root"/migrations/*.sql; do
  [[ $f == "$migration" ]] && break
  run -f "$f" >/dev/null
done
echo "base: every migration before ${migration##*/}"

# Upgrade: legacy rows written by the base schema stay readable and unchanged.
run -v ON_ERROR_STOP=1 -c 'SET check_function_bodies = off' -f "$fixture" -c "
  SELECT pg_temp.seed_scopes();
  SELECT pg_temp.stored(0, pg_temp.u(11), NULL, NULL, pg_temp.h('stored-legacy'), 40100);
  SELECT pg_temp.publish(pg_temp.u(11), pg_temp.u(1000), pg_temp.track(pg_temp.u(205), 1, 1));" >/dev/null
before_read=$(PGOPTIONS="$PGOPTIONS -c check_function_bodies=off" reads 11 205 1 1)
snapshot_legacy
schema_fingerprint >"$work/pre.schema"
start=$(date +%s%N)
run -1 -f "$migration" >/dev/null
echo "upgrade: applied ${migration##*/} in $(( ($(date +%s%N) - start) / 1000000 )) ms"
schema_fingerprint >"$work/post.schema"
[[ -z "$(legacy_changed)" ]] || fail "legacy rows changed: $(legacy_changed)"
[[ $before_read == "$(reads 11 205 1 1)" && -n $before_read ]] || fail 'the legacy read changed'
echo "upgrade: legacy rows unchanged; the legacy track still reads object $before_read"

coproc CTL { psql "$url" -X -q -At -v ON_ERROR_STOP=1; }

# Same audio, same library, racing: the second link waits, then must retry and reuse.
sql "SELECT pg_temp.record(1, 'flac-owner', pg_temp.u(11), pg_temp.u(201), 1, 1);
     SELECT pg_temp.record(2, 'flac-owner', pg_temp.u(11), pg_temp.u(202), 1, 3);
     SELECT pg_temp.stored(2, pg_temp.u(11), 'flac-owner', 'flac-job-2', pg_temp.h('stored-2'), 40002);" >/dev/null
ctl "SELECT 'held' FROM pg_advisory_lock(7101);" held
bg a "BEGIN; SELECT pg_temp.import(1, 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(201), 1, 1)); $held COMMIT;"
blocked a
bg b "BEGIN; SELECT pg_temp.import(2, 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(202), 1, 3)); COMMIT;"
blocked b
ctl "SELECT 'released' FROM pg_advisory_unlock(7101);" released
finished a
refused b '40001'
# The loser retries after the winner's 24 h upload window has passed.
past_window() { run -c "UPDATE public.storage_validated_digest_winners SET retain_until = clock_timestamp() - interval '1 hour'
                        WHERE object_id = 'f1ac0000-0000-4000-8000-00000000$1'" >/dev/null; }
past_window 1001
[[ $(sql "SELECT pg_temp.import(2, 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(202), 1, 3))") == f1ac0000-0000-4000-8000-000000001001 ]] \
  || fail 'the retried import did not reuse the winning object'
[[ $(run -c "SELECT count(*) FROM public.storage_validated_digest_references WHERE object_id = 'f1ac0000-0000-4000-8000-000000001002'") == 0 ]] \
  || fail 'the losing upload kept a reference'
echo 'race: the second import waited, got 40001, retried past the upload window and reused the first object; its own upload is unreferenced'

# The first racer is killed mid-transaction: the waiter binds its own object and the retry reuses it.
sql "SELECT pg_temp.record(3, 'flac-member', pg_temp.u(12), pg_temp.u(203), 2, 7);
     SELECT pg_temp.record(4, 'flac-member', pg_temp.u(12), pg_temp.u(204), 1, 3);
     SELECT pg_temp.stored(n, pg_temp.u(12), 'flac-member', 'flac-job-' || n, pg_temp.h('stored-' || n), 40000 + n)
     FROM generate_series(3, 4) n;" >/dev/null
ctl "SELECT 'held' FROM pg_advisory_lock(7101);" held
bg a "BEGIN; SELECT pg_temp.import(3, 'flac-member', pg_temp.u(12), pg_temp.track(pg_temp.u(203), 2, 7)); $held COMMIT;"
blocked a
bg b "BEGIN; SELECT pg_temp.import(4, 'flac-member', pg_temp.u(12), pg_temp.track(pg_temp.u(204), 1, 3)); COMMIT;"
blocked b
run -c "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = 'flac-a'" >/dev/null
refused a 'terminat'
finished b
ctl "SELECT 'released' FROM pg_advisory_unlock(7101);" released
[[ $(sql "SELECT pg_temp.import(3, 'flac-member', pg_temp.u(12), pg_temp.track(pg_temp.u(203), 2, 7))") == f1ac0000-0000-4000-8000-000000001004 ]] \
  || fail 'the retry after a killed transaction did not reuse the surviving object'
echo 'partial failure: a killed import left nothing; the waiter bound its object and the retry reused it'

# A killed publication after its upload: the retry links the import's own committed upload.
sql "SELECT pg_temp.record(7, 'flac-owner', pg_temp.u(11), pg_temp.u(207), 1, 1, decoded => 'retry');
     SELECT pg_temp.stored(7, pg_temp.u(11), 'flac-owner', 'flac-job-7', pg_temp.h('stored-7'), 40007);" >/dev/null
ctl "SELECT 'held' FROM pg_advisory_lock(7101);" held
bg a "BEGIN; SELECT pg_temp.import(7, 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(207), 1, 1)); $held COMMIT;"
blocked a
run -c "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = 'flac-a'" >/dev/null
refused a 'terminat'
ctl "SELECT 'released' FROM pg_advisory_unlock(7101);" released
[[ $(run -c "SELECT count(*) FROM public.flac_decoded_objects WHERE import_id = 'f1ac0000-0000-4000-8000-000000000107'") == 0 ]] \
  || fail 'a killed publication left a binding'
past_window 1007
[[ $(sql "SELECT pg_temp.import(7, 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(207), 1, 1))") == f1ac0000-0000-4000-8000-000000001007 ]] \
  || fail 'the retry did not link its own upload'
echo 'retry: a killed publication left no link; the retry bound the committed upload after its upload window'

# Different libraries never wait on each other for the same audio. The track
# row is global in the existing schema, so it exists before the race.
sql "SELECT pg_temp.track(pg_temp.u(206), 1, 1);
     SELECT pg_temp.record(5, 'flac-owner', pg_temp.u(11), pg_temp.u(206), 1, 1, decoded => 'scoped');
     SELECT pg_temp.record(6, 'flac-member-2', pg_temp.u(13), pg_temp.u(206), 1, 1, decoded => 'scoped');" >/dev/null
ctl "SELECT 'held' FROM pg_advisory_lock(7101);" held
bg a "BEGIN; SELECT pg_temp.import(5, 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(206), 1, 1)); $held COMMIT;"
blocked a
[[ $(sql "SET lock_timeout = '2s'; SELECT pg_temp.import(6, 'flac-member-2', pg_temp.u(13), pg_temp.track(pg_temp.u(206), 1, 1))") == f1ac0000-0000-4000-8000-000000001006 ]] \
  || fail 'a private import waited on or reused another library'
ctl "SELECT 'released' FROM pg_advisory_unlock(7101);" released
finished a
echo 'scopes: the same audio in two libraries bound two objects with no wait'

# Removing the single while the compilation links the same object: the others keep playing.
sql "SELECT pg_temp.record(8, 'flac-owner', pg_temp.u(11), pg_temp.u(203), 2, 7);" >/dev/null
ctl "SELECT 'held' FROM pg_advisory_lock(7101);" held
bg a "BEGIN; SELECT pg_temp.import(8, 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(203), 2, 7)); $held COMMIT;"
blocked a
bg b "SELECT public.flac_import_unlink('flac-owner', pg_temp.u(1), pg_temp.u(11), pg_temp.track(pg_temp.u(201), 1, 1));"
blocked b
ctl "SELECT 'released' FROM pg_advisory_unlock(7101);" released
finished a
finished b
[[ $(<"$work/b.out") == t ]] || fail 'the single was not removed'
shared=f1ac0000-0000-4000-8000-000000001001
[[ -z $(reads 11 201 1 1) && $(reads 11 202 1 3) == "$shared" && $(reads 11 203 2 7) == "$shared" ]] \
  || fail 'removing the single changed the album or the compilation'
[[ $(sql "SELECT pg_temp.retire(1, pg_temp.u(11), pg_temp.h('stored-1'), 40001)") == f ]] \
  || fail 'the shared object was released while two editions use it'
echo "removal: the single waited for the compilation link, then left; album and compilation still read $shared"

# Artwork races. Imports record the exact image bytes each picture carries.
sql "SELECT pg_temp.record(n, 'flac-owner', pg_temp.u(11), pg_temp.u(release), 1, 1, decoded => 'art-' || n)
     FROM (VALUES (30, 240), (31, 241), (34, 242), (36, 243), (37, 244), (38, 245)) v(n, release);
     SELECT pg_temp.record(35, 'flac-owner', pg_temp.u(11), pg_temp.u(242), 1, 1, decoded => 'art-34');
     SELECT pg_temp.import(n, 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(release), 1, 1))
     FROM (VALUES (30, 240), (31, 241), (34, 242), (35, 242), (36, 243), (37, 244)) v(n, release);
     SELECT pg_temp.picture(n, 'flac-owner', 3, 'cover-shared', 2000) FROM unnest(ARRAY[30, 31, 34, 35, 36]) n;
     SELECT pg_temp.picture(37, 'flac-owner', 5, 'stored-38', 40038);
     SELECT pg_temp.stored(33, pg_temp.u(11), 'flac-owner', 'flac-art-33', pg_temp.h('cover-shared'), 2000);
     SELECT pg_temp.stored(38, pg_temp.u(11), 'flac-owner', 'flac-job-38', pg_temp.h('stored-38'), 40038);" >/dev/null
artwork() {
  sql "SELECT r.object_id FROM public.flac_release_artwork a
       JOIN public.storage_validated_digest_references r USING (environment_id, library_id, reference_id)
       WHERE a.release_id = pg_temp.u($1) AND a.picture_type = $2"
}
cover=f1ac0000-0000-4000-8000-000000001033
# Two releases carrying one image: the second waits for the first, then shares it.
ctl "SELECT 'held' FROM pg_advisory_lock(7101);" held
bg a "BEGIN; SELECT pg_temp.cover(30, 'flac-owner', 3); $held COMMIT;"
blocked a
bg b "SELECT pg_temp.cover(31, 'flac-owner', 3);"
blocked b
ctl "SELECT 'released' FROM pg_advisory_unlock(7101);" released
finished a
finished b
[[ $(artwork 240 3) == "$cover" && $(artwork 241 3) == "$cover" ]] || fail 'two releases did not share one cover'
# Two imports of one release: the first link stays, and the loser's retry returns it.
ctl "SELECT 'held' FROM pg_advisory_lock(7101);" held
bg a "BEGIN; SELECT pg_temp.cover(34, 'flac-owner', 3); $held COMMIT;"
blocked a
bg b "SELECT pg_temp.cover(35, 'flac-owner', 3);"
blocked b
ctl "SELECT 'released' FROM pg_advisory_unlock(7101);" released
finished a
refused b 40001
[[ $(sql "SELECT pg_temp.cover(35, 'flac-owner', 3)") == "$(head -1 "$work/a.out")" ]] \
  || fail 'the retried artwork link did not return the first link'
# A killed link leaves nothing, and its retry links.
ctl "SELECT 'held' FROM pg_advisory_lock(7101);" held
bg a "BEGIN; SELECT pg_temp.cover(36, 'flac-owner', 3); $held COMMIT;"
blocked a
run -c "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = 'flac-a'" >/dev/null
refused a 'terminat'
ctl "SELECT 'released' FROM pg_advisory_unlock(7101);" released
[[ -z $(artwork 243 3) ]] || fail 'a killed artwork link left a link'
sql "SELECT pg_temp.cover(36, 'flac-owner', 3)" >/dev/null
[[ $(artwork 243 3) == "$cover" ]] || fail 'the retried artwork link did not link'
# Another release's FLAC, recorded as a picture by mistake, waits for that
# release's publication, is refused, and the release plays its own track.
ctl "SELECT 'held' FROM pg_advisory_lock(7101);" held
bg a "BEGIN; SELECT pg_temp.import(38, 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(245), 1, 1)); $held COMMIT;"
blocked a
bg b "SELECT pg_temp.cover(37, 'flac-owner', 5);"
blocked b
ctl "SELECT 'released' FROM pg_advisory_unlock(7101);" released
finished a
refused b 23514
[[ -z $(artwork 244 5) && $(reads 11 245 1 1) == f1ac0000-0000-4000-8000-000000001038 ]] \
  || fail 'a FLAC became artwork or its release stopped playing'
echo 'artwork: shared covers waited and shared one object; a same-release race got 40001 and its retry returned the first link; a killed link retried; a mislabelled FLAC was refused and its release played'

# Erasing an admin who published audio keeps it readable for every edition
# that uses it. Their completed upload session is an older blocker, removed
# first as account erasure must.
sql "INSERT INTO public.users (id, email, created_at, role) VALUES ('flac-erased', 'flac-erased@example.test', 1, 'admin');
     SELECT pg_temp.record(39, 'flac-erased', pg_temp.u(11), pg_temp.u(250), 1, 1, decoded => 'erased');
     SELECT pg_temp.import(39, 'flac-erased', pg_temp.u(11), pg_temp.track(pg_temp.u(250), 1, 1));
     SELECT pg_temp.record(40, 'flac-owner', pg_temp.u(11), pg_temp.u(251), 1, 1, decoded => 'erased');
     SELECT pg_temp.import(40, 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(251), 1, 1));" >/dev/null
run -c "DELETE FROM public.ingest_session_reservations WHERE principal_id = 'flac-erased'" \
  -c "DELETE FROM public.users WHERE id = 'flac-erased'" >/dev/null
erased=f1ac0000-0000-4000-8000-000000001039
[[ $(reads 11 250 1 1) == "$erased" && $(reads 11 251 1 1) == "$erased" ]] \
  || fail 'erasing the importer stopped published audio from reading'
[[ $(run -c "SELECT count(*) FROM public.flac_imports WHERE principal_id = 'flac-erased'") == 0 ]] \
  || fail 'the erased admin''s import evidence remained'
echo "erasure: the importer's evidence went with the account; both editions still read $erased"

# Erasing an uploader before publication leaves their upload adoptable past its
# upload window. The adoption waits on nothing the erasure holds, and a second
# adoption racing it waits, then shares the object.
sql "INSERT INTO public.users (id, email, created_at, role) VALUES ('flac-gone', 'flac-gone@example.test', 1, 'admin');
     SELECT pg_temp.record(41, 'flac-gone', pg_temp.u(11), pg_temp.u(252), 1, 1, decoded => 'orphaned');
     SELECT pg_temp.stored(41, pg_temp.u(11), 'flac-gone', 'flac-job-41', pg_temp.h('stored-41'), 40041);
     SELECT pg_temp.record(n, 'flac-owner', pg_temp.u(11), pg_temp.u(210 + n), 1, 1, decoded => 'orphaned', stored_as => 41)
     FROM unnest(ARRAY[43, 44]) n;
     SELECT pg_temp.track(pg_temp.u(210 + n), 1, 1) FROM unnest(ARRAY[43, 44]) n;" >/dev/null
past_window 1041
ctl "SELECT 'held' FROM pg_advisory_lock(7101);" held
bg a "BEGIN; DELETE FROM public.ingest_session_reservations WHERE principal_id = 'flac-gone';
      DELETE FROM public.users WHERE id = 'flac-gone'; $held COMMIT;"
blocked a
bg b "BEGIN; SET LOCAL lock_timeout = '2s'; SELECT pg_temp.publish_as(43, 'flac-owner', pg_temp.track(pg_temp.u(253), 1, 1));
      SET LOCAL lock_timeout = 0; $held COMMIT;"
blocked b
bg c "SELECT pg_temp.publish_as(44, 'flac-owner', pg_temp.track(pg_temp.u(254), 1, 1));"
blocked c
ctl "SELECT 'released' FROM pg_advisory_unlock(7101);" released
finished a
finished b
finished c
orphan=f1ac0000-0000-4000-8000-000000001041
[[ $(head -1 "$work/b.out") == "$orphan" && $(<"$work/c.out") == "$orphan" ]] || fail "adoption: $(<"$work/b.out") $(<"$work/c.out")"
[[ $(reads 11 253 1 1) == "$orphan" && $(reads 11 254 1 1) == "$orphan" ]] || fail 'the adopted upload does not read'
[[ $(run -c "SELECT count(*) FROM public.flac_imports WHERE principal_id = 'flac-gone'") == 0 ]] \
  || fail 'the erased uploader''s import evidence remained'
echo "recovery: during the uploader's erasure a fresh import adopted their upload past its window without waiting; a racing adoption waited and shared it; both editions read $orphan"

# Rollback stops at its first error however psql runs it, so without discard a
# refusal changes no row and no definition: not with imports, and not once
# erasure left only bindings, links and upload records.
flac_tables=(flac_imports flac_import_pictures flac_import_uploads flac_decoded_objects flac_import_tracks flac_release_artwork)
new_rows() {
  local q='' t
  for t in "${flac_tables[@]}"; do q+="${q:+ UNION ALL }SELECT '$t ' || to_jsonb(x)::text FROM public.$t x"; done
  run -c "SELECT count(*) || ' ' || md5(coalesce(string_agg(r, E'\n' ORDER BY r), '')) FROM ($q) s(r)"
}
refuses_rollback() {
  local rows
  rows=$(new_rows)
  if psql "$url" -X -f "$rollback" >/dev/null 2>"$work/rollback.err"; then fail "plain psql rollback ran ($1)"; fi
  grep -q 'new-import rows exist' "$work/rollback.err" || fail "plain psql rollback ($1): $(<"$work/rollback.err")"
  if run -f "$rollback" >/dev/null 2>"$work/rollback.err"; then fail "strict rollback ran ($1)"; fi
  grep -q 'new-import rows exist' "$work/rollback.err" || fail "strict rollback ($1): $(<"$work/rollback.err")"
  [[ $(new_rows) == "$rows" ]] || fail "a refused rollback changed new-import rows ($1)"
  diff -u "$work/post.schema" <(schema_fingerprint) || fail "a refused rollback changed the schema ($1)"
}
refuses_rollback 'with imports'
run -c 'DELETE FROM public.flac_imports' >/dev/null
[[ $(run -c "SELECT (SELECT count(*) FROM public.flac_import_pictures) || ' ' || (SELECT count(*) > 0 FROM public.flac_decoded_objects)
             || ' ' || (SELECT count(*) > 0 FROM public.flac_import_tracks) || ' ' || (SELECT count(*) > 0 FROM public.flac_release_artwork)
             || ' ' || (SELECT count(*) > 0 FROM public.flac_import_uploads)") == '0 true true true true' ]] \
  || fail 'erasure did not leave published bindings, links and upload records'
refuses_rollback 'after erasure'
echo 'rollback: plain psql -X -f and strict psql both refused, with imports and once erasure left only bindings, links and upload records; every new-import row and the schema unchanged'

# Explicit discard, run by plain psql, waits for a writer already in flight
# while reads carry on, then drops everything; a writer arriving meanwhile
# fails with nothing written. New-import tracks keep reading.
read -r art < <(sql "SELECT reference_id FROM public.flac_release_artwork WHERE release_id = pg_temp.u(243)")
ctl "SELECT 'held' FROM pg_advisory_lock(7101);" held
bg w "BEGIN; SELECT public.flac_import_unlink('flac-owner', pg_temp.u(1), pg_temp.u(11), '$art'); $held COMMIT;"
blocked w
PGAPPNAME=flac-r psql "$url" -X -v discard_flac_import_rows=on -f "$rollback" >"$work/r.out" 2>&1 &
pids[r]=$!
blocked r
bg x "SELECT pg_temp.record(18, 'flac-owner', pg_temp.u(11), pg_temp.u(214), 1, 1);"
blocked x
[[ $(PGOPTIONS="$PGOPTIONS -c lock_timeout=2s" reads 11 205 1 1) == "$before_read" \
   && $(PGOPTIONS="$PGOPTIONS -c lock_timeout=2s" reads 11 202 1 3) == "$shared" ]] || fail 'a read waited on rollback'
ctl "SELECT 'released' FROM pg_advisory_unlock(7101);" released
finished w
finished r
refused x 'does not exist\|could not open relation'
diff -u "$work/pre.schema" <(schema_fingerprint) || fail 'rollback did not restore the pre-migration schema'
[[ -z "$(legacy_changed)" ]] || fail "legacy rows changed: $(legacy_changed)"
[[ $(PGOPTIONS="$PGOPTIONS -c check_function_bodies=off" reads 11 202 1 3) == "$shared" ]] \
  || fail 'a new-import track stopped reading after rollback'
echo 'discard: plain psql with discard waited for an in-flight unlink while the legacy and new-import tracks read, then dropped everything; a writer arriving meanwhile failed; schema matches the base, legacy rows unchanged, new-import tracks still read'

# Reapply waits for an upload completing meanwhile; both succeed.
ctl "SELECT 'held' FROM pg_advisory_lock(7101);" held
PGOPTIONS="$PGOPTIONS -c check_function_bodies=off" \
  bg u "BEGIN; SELECT pg_temp.stored(19, pg_temp.u(11), 'flac-owner', 'flac-job-19', pg_temp.h('stored-19'), 40019); $held COMMIT;"
blocked u
PGAPPNAME=flac-m psql "$url" -X -q -v ON_ERROR_STOP=1 -1 -f "$migration" >"$work/m.out" 2>&1 &
pids[m]=$!
blocked m
ctl "SELECT 'released' FROM pg_advisory_unlock(7101);" released
finished u
finished m
diff -u "$work/post.schema" <(schema_fingerprint) || fail 'reapply did not restore the migrated schema'
[[ $(new_rows) == '0 '* ]] || fail "reapply kept discarded rows: $(new_rows)"
echo 'reapply: waited for an upload completing meanwhile; both succeeded; schema matches the first apply with no rows'

# Without discard, rollback takes every lock before it checks, so an import
# committed while it waited refuses it. Reads and upload completion carry on.
ctl "SELECT 'held' FROM pg_advisory_lock(7101);" held
bg w "BEGIN; SELECT pg_temp.record(15, 'flac-owner', pg_temp.u(11), pg_temp.u(213), 1, 1); $held COMMIT;"
blocked w
PGAPPNAME=flac-r psql "$url" -X -f "$rollback" >"$work/r.out" 2>&1 &
pids[r]=$!
blocked r
bg u "SELECT pg_temp.stored(16, pg_temp.u(11), 'flac-owner', 'flac-job-16', pg_temp.h('stored-16'), 40016);"
blocked u
[[ $(PGOPTIONS="$PGOPTIONS -c lock_timeout=2s" reads 11 205 1 1) == "$before_read" ]] || fail 'a legacy read waited on rollback'
ctl "SELECT 'released' FROM pg_advisory_unlock(7101);" released
finished w
refused r 'new-import rows exist'
finished u
diff -u "$work/post.schema" <(schema_fingerprint) || fail 'a refused rollback changed the schema'
[[ $(run -c "SELECT count(*) FROM public.flac_imports WHERE import_id = 'f1ac0000-0000-4000-8000-000000000115'") == 1 ]] \
  || fail 'the import committed during rollback was lost'
echo 'rollback: an import committed while rollback waited refused it and stayed; a legacy read and an upload completion carried on'
# Erasing an importer after their upload but before publication leaves only
# the upload record, which rollback also keeps without discard.
sql "SELECT pg_temp.stored(15, pg_temp.u(11), 'flac-owner', 'flac-job-15', pg_temp.h('stored-15'), 40015)" >/dev/null
run -c 'DELETE FROM public.flac_imports' >/dev/null
[[ $(new_rows) == '1 '* ]] || fail "erasure before publication did not leave only the upload record: $(new_rows)"
refuses_rollback 'with only an upload record'
echo 'rollback: plain and strict psql refused with only an upload record left'
sql "SELECT pg_temp.record(9, 'flac-owner', pg_temp.u(11), pg_temp.u(208), 1, 1);" >/dev/null
[[ $(sql "SELECT pg_temp.import(9, 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(208), 1, 1))") == f1ac0000-0000-4000-8000-000000001009 ]] \
  || fail 'an import after reapply did not bind its own object'
echo 'reapply: a new import binds its own object (discarded bindings are not reused)'

# The disposable copy uses the production name to exercise migration grants.
# The session user supplies the existing writers. The runtime must have
# no base table or storage function privileges.
run -v discard_flac_import_rows=on -f "$rollback" >/dev/null
kill "$CTL_PID"; wait "$CTL_PID" 2>/dev/null || true; CTL_PID=
admin -c 'CREATE ROLE nntune_launch_runtime NOLOGIN'
runtime_role=created
admin -c "CREATE DATABASE nntunev2_production TEMPLATE $db"
url="${url_base%/*}/nntunev2_production${DATABASE_URL:${#url_base}}"
run -1 -f "$migration" >/dev/null
base_privileges=$(run -c "SELECT string_agg(c.relname, ' ') FROM pg_class c
  WHERE c.relnamespace = 'public'::regnamespace AND c.relkind IN ('r', 'p', 'v', 'm') AND c.relname NOT LIKE 'flac\_%'
    AND has_any_column_privilege('nntune_launch_runtime', c.oid, 'SELECT, INSERT, UPDATE, REFERENCES')")
[[ -z $base_privileges ]] || fail "the runtime role holds base table privileges: $base_privileges"
read -r t10 t12 t13 < <(sql "SELECT string_agg(pg_temp.track(pg_temp.u(199 + n), 1, 1)::text, ' ' ORDER BY n)
                             FROM unnest(ARRAY[10, 12, 13]) n")
as_runtime() { sql "SET ROLE nntune_launch_runtime; $1"; }
runtime=$(as_runtime "
  SELECT pg_temp.record(n, 'flac-owner', pg_temp.u(11), pg_temp.u(199 + n), 1, 1, decoded => 'runtime')
  FROM unnest(ARRAY[10, 12]) n;
  SELECT 'pictured' FROM pg_temp.picture(10, 'flac-owner', 3, 'cover-runtime', 512);
  SELECT coalesce(pg_temp.publish_as(10, 'flac-owner', '$t10')::text, 'upload first');
  SELECT 'refused' FROM pg_temp.refused(\$\$SELECT 1 FROM public.users\$\$, '42501');
  SELECT 'refused' FROM pg_temp.refused(\$\$INSERT INTO public.flac_import_tracks VALUES (pg_temp.u(1), pg_temp.u(11), '$t10')\$\$, '42501');
  SELECT 'refused' FROM pg_temp.refused(\$\$SELECT public.flac_import_verified('flac-owner', pg_temp.u(110))\$\$, '42501');
  SELECT 'refused' FROM pg_temp.refused(\$\$SELECT public.attach_storage_digest_reference(pg_temp.u(1), pg_temp.u(11), pg_temp.h('x'), 1,
    pg_temp.u(1), pg_temp.u(1), pg_temp.u(1), pg_temp.u(1), 'infinity')\$\$, '42501');")
sql "SELECT pg_temp.stored(10, pg_temp.u(11), 'flac-owner', 'flac-job-10', pg_temp.h('stored-10'), 40010);
     SELECT pg_temp.stored(11, pg_temp.u(11), 'flac-owner', 'flac-art-11', pg_temp.h('cover-runtime'), 512);" >/dev/null
runtime+=$'\n'$(as_runtime "
  SELECT pg_temp.publish_as(10, 'flac-owner', '$t10');
  SELECT pg_temp.publish_as(12, 'flac-owner', '$t12');
  SELECT pg_temp.cover(10, 'flac-owner', 3) IS NOT NULL;
  SELECT public.flac_import_unlink('flac-owner', pg_temp.u(1), pg_temp.u(11), '$t10');")
[[ $(run "${helpers[@]}" -c 'BEGIN ISOLATION LEVEL REPEATABLE READ' -c 'SET LOCAL ROLE nntune_launch_runtime' \
  -c "SELECT 'refused' FROM pg_temp.refused(\$\$SELECT pg_temp.publish_as(12, 'flac-owner', '$t12')\$\$, '23514')" \
  -c ROLLBACK) == refused ]] || fail 'publication ran outside READ COMMITTED'
sql "UPDATE public.storage_validated_digest_winners SET quarantined = TRUE WHERE object_id = pg_temp.u(1010)" >/dev/null
runtime+=$'\n'$(as_runtime "
  SELECT pg_temp.record(13, 'flac-owner', pg_temp.u(11), pg_temp.u(212), 1, 1, decoded => 'runtime');
  SELECT coalesce(pg_temp.publish_as(13, 'flac-owner', '$t13')::text, 'upload first');")
object=f1ac0000-0000-4000-8000-000000001010
[[ $runtime == $'t\nt\npictured\nupload first'"$(printf '\nrefused%.0s' 1 2 3 4)"$'\n'"$object"$'\n'"$object"$'\nt\nt\nt\nupload first' ]] \
  || fail "runtime grants: $runtime"
[[ $(run -c "SELECT retired_at IS NOT NULL FROM public.flac_decoded_objects WHERE object_id = '$object'") == t ]] \
  || fail 'the runtime role did not retire the quarantined binding'
echo 'grants: with only the migration grants and no base privilege, the runtime role recorded, published before and after an upload, shared, linked artwork, unlinked and retired a quarantined binding; REPEATABLE READ publication was refused'
echo 'flac import proof passed'
