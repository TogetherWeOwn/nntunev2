#!/usr/bin/env bash
set -euo pipefail
if [[ $# != 0 || ${GITHUB_ACTIONS:-} != true || ${RUNNER_ENVIRONMENT:-} != github-hosted || ${DATABASE_URL:-} != 'postgresql://postgres:ci-throwaway@localhost:5432/nntune_ci' ]]; then
  printf 'disposable GitHub-hosted migration database required\n' >&2; exit 1
fi
dir="$(mktemp -d)"
trap 'jobs -pr | xargs -r kill; wait || :; rm -rf -- "$dir"' EXIT
short_deadline="(\\+ *interval '|deadline *- *interval '23 hours 59 minutes )[0-9]{1,2} seconds?'"
psql_run() {
  if [[ "$*" =~ $short_deadline ]]; then
    printf 'opening connections can use up this deadline: open the sessions it times, wait_for_marker for each, then set it with monitor\n' >&2; return 1
  fi
  env -i PATH="$PATH" PGAPPNAME="${PGAPPNAME:-}" PGOPTIONS='-c search_path=public,pg_catalog -c statement_timeout=30000' psql 'postgresql://postgres:ci-throwaway@localhost:5432/nntune_ci?hostaddr=127.0.0.1' -X -q -v ON_ERROR_STOP=1 "$@"
}

psql_run <<'SQL'
INSERT INTO public.storage_environments VALUES
 ('01000000-0000-4000-8000-000000000001'), ('01000000-0000-4000-8000-000000000002');
INSERT INTO public.users (id, email, created_at) VALUES ('digest-test-owner', 'digest-test@example.com', 1700000000);
INSERT INTO public.storage_library_namespaces VALUES
 ('11000000-0000-4000-8000-000000000001','01000000-0000-4000-8000-000000000001',NULL),
 ('11000000-0000-4000-8000-000000000002','01000000-0000-4000-8000-000000000002',NULL),
 ('11000000-0000-4000-8000-000000000003','01000000-0000-4000-8000-000000000001','digest-test-owner');
INSERT INTO public.storage_object_intents
SELECT ('21000000-0000-4000-8000-' || lpad(i::text,12,'0'))::uuid,
       ('31000000-0000-4000-8000-' || lpad(i::text,12,'0'))::uuid,
       CASE WHEN i=9 THEN '01000000-0000-4000-8000-000000000002' ELSE '01000000-0000-4000-8000-000000000001' END::uuid,
       CASE WHEN i=9 THEN '11000000-0000-4000-8000-000000000002' WHEN i=10 THEN '11000000-0000-4000-8000-000000000003' ELSE '11000000-0000-4000-8000-000000000001' END::uuid,
       '41000000-0000-4000-8000-000000000001', CASE WHEN i=12 THEN 2 ELSE 1 END, CASE WHEN i=12 THEN 66 ELSE 65 END, decode(repeat('ab',48),'hex')
FROM generate_series(1,14) AS i;
INSERT INTO public.storage_plaintext_digest_claim_intents
SELECT object_id,environment_id,library_id,plaintext_bytes,decode(repeat(CASE WHEN object_id::text LIKE '%000000000011' THEN 'cd' WHEN object_id::text LIKE '%000000000013' OR object_id::text LIKE '%000000000014' THEN 'ef' ELSE 'ab' END,32),'hex')
FROM public.storage_object_intents WHERE object_id::text LIKE '21000000-%';
SQL

pids=()
for i in {1..8}; do
  id="$(printf '21000000-0000-4000-8000-%012d' "$i")"
  psql_run -Atc "SELECT coalesce(public.reserve_storage_digest('$id', 3600)::text, 'lost')" >"$dir/$i" &
  pids+=("$!")
done
for pid in "${pids[@]}"; do wait "$pid"; done
winners=0
for i in {1..8}; do
  result="$(<"$dir/$i")"
  case "$result" in 1) ((winners+=1));; lost) :;; *) printf 'unexpected result: %s\n' "$result" >&2; exit 1;; esac
done
[[ "$winners" == 1 ]] || { printf 'expected one winner, got %s\n' "$winners" >&2; exit 1; }

psql_run <<'SQL'
DO $$
DECLARE old_holder UUID; next_holder UUID; old_generation BIGINT; new_generation BIGINT;
BEGIN
 SELECT object_id,generation INTO STRICT old_holder,old_generation FROM public.storage_digest_reservations;
 SELECT object_id INTO STRICT next_holder FROM public.storage_plaintext_digest_claim_intents
 WHERE object_id BETWEEN '21000000-0000-4000-8000-000000000001' AND '21000000-0000-4000-8000-000000000008' AND object_id<>old_holder LIMIT 1;
 IF public.reserve_storage_digest(next_holder,3600) IS NOT NULL THEN RAISE EXCEPTION 'active holder lost'; END IF;
 IF public.reserve_storage_digest('21000000-0000-4000-8000-000000000099',3600) IS NOT NULL THEN RAISE EXCEPTION 'unknown claim reserved'; END IF;
 IF public.reserve_storage_digest('21000000-0000-4000-8000-000000000009',3600) IS DISTINCT FROM 1 THEN RAISE EXCEPTION 'environment blocked'; END IF;
 FOR i IN 10..12 LOOP
   IF public.reserve_storage_digest(('21000000-0000-4000-8000-' || lpad(i::text,12,'0'))::uuid,3600) IS DISTINCT FROM 1 THEN
     RAISE EXCEPTION 'library, digest or length blocked: %', i;
   END IF;
 END LOOP;
 -- Expire without wall-clock sleeps; preserve the row and its fencing generation.
 UPDATE public.storage_digest_reservations SET expires_at=clock_timestamp()-interval '1 second' WHERE object_id=old_holder;
 IF public.release_storage_digest(old_holder,old_generation) THEN RAISE EXCEPTION 'expired holder released'; END IF;
 new_generation := public.reserve_storage_digest(next_holder,3600);
 IF new_generation IS DISTINCT FROM old_generation+1 THEN RAISE EXCEPTION 'generation not advanced'; END IF;
 IF public.release_storage_digest(old_holder,old_generation) THEN RAISE EXCEPTION 'stale holder released successor'; END IF;
 IF public.release_storage_digest(next_holder,old_generation) THEN RAISE EXCEPTION 'wrong generation released'; END IF;
 IF NOT public.release_storage_digest(next_holder,new_generation) THEN RAISE EXCEPTION 'failure release failed'; END IF;
 IF public.release_storage_digest(next_holder,new_generation) THEN RAISE EXCEPTION 'release repeated'; END IF;
 IF public.reserve_storage_digest(old_holder,3600) IS DISTINCT FROM new_generation+1 THEN RAISE EXCEPTION 'released claim not reacquired'; END IF;
 BEGIN
   UPDATE public.storage_digest_reservations SET generation=1 WHERE object_id=old_holder;
   RAISE EXCEPTION 'generation rollback accepted';
 EXCEPTION WHEN check_violation THEN NULL; END;
 BEGIN
   UPDATE public.storage_digest_reservations SET plaintext_bytes=plaintext_bytes+1 WHERE object_id=old_holder;
   RAISE EXCEPTION 'key change accepted';
 EXCEPTION WHEN check_violation THEN NULL; END;
 BEGIN
   DELETE FROM public.storage_digest_reservations;
   RAISE EXCEPTION 'delete accepted';
 EXCEPTION WHEN check_violation THEN NULL; END;
 BEGIN
   PERFORM public.reserve_storage_digest(old_holder,0);
   RAISE EXCEPTION 'invalid duration accepted';
 EXCEPTION WHEN invalid_parameter_value THEN NULL; END;
END $$;
SQL

mkfifo "$dir/input"
exec 3<>"$dir/input"
psql_run <"$dir/input" >"$dir/holder" &
holder=$!
printf "BEGIN; SELECT public.reserve_storage_digest('21000000-0000-4000-8000-000000000013', 1);\n\\! touch '%s/ready'\n" "$dir" >&3
for _ in {1..100}; do [[ -e "$dir/ready" ]] && break; sleep 0.1; done
[[ -e "$dir/ready" ]] || { printf 'holder did not start\n' >&2; exit 1; }
PGAPPNAME=digest_contender psql_run -Atc "BEGIN; SELECT public.reserve_storage_digest('21000000-0000-4000-8000-000000000014', 3); SELECT expires_at > clock_timestamp() FROM public.storage_digest_reservations WHERE object_id='21000000-0000-4000-8000-000000000014'; COMMIT" >"$dir/contender" &
contender=$!
blocked=0
for _ in {1..100}; do
  if [[ "$(psql_run -Atc "SELECT count(*) FROM pg_stat_activity WHERE application_name='digest_contender' AND wait_event_type='Lock'")" == 1 ]]; then blocked=1; break; fi
  sleep 0.1
done
[[ "$blocked" == 1 ]] || { printf 'contender did not block\n' >&2; exit 1; }
psql_run -c 'SELECT pg_sleep(4)' >/dev/null
printf 'ROLLBACK;\n\\q\n' >&3
exec 3>&-
wait "$holder"
wait "$contender"
[[ "$(<"$dir/contender")" == $'1\nt' ]] || { printf 'rollback contender did not win an unexpired lease\n' >&2; exit 1; }

tests_dir="$(dirname -- "${BASH_SOURCE[0]}")"
psql_run -v storage_digest_claim_lookup_sql="$(<"$tests_dir/../src/storage_digest_claim_lookup.sql")" \
  -v storage_digest_read_lookup_sql="$(<"$tests_dir/../src/storage_digest_read_lookup.sql")" \
  -f "$tests_dir/fixtures/storage_digest_reference.sql"

wait_for_marker() {
  for _ in {1..100}; do
    if [[ -e "$1" ]]; then return 0; fi
    sleep 0.1
  done
  printf 'race did not reach %s\n' "${1#"$dir"/}" >&2
  return 1
}

coproc RACE_MONITOR { PGAPPNAME=race_monitor psql_run -At; }
monitor_pid=$RACE_MONITOR_PID
monitor() {
  printf '%s;\n' "$1" >&"${RACE_MONITOR[1]}"
  read -r -t 10 -u "${RACE_MONITOR[0]}" answer || { printf 'race monitor did not answer: %s\n' "$1" >&2; exit 1; }
}
wait_for_answer() {
  for _ in {1..100}; do
    monitor "$2"
    if [[ "$answer" == "$1" ]]; then return 0; fi
    sleep 0.1
  done
  return 1
}

waiting_sql="SELECT count(*) FROM pg_stat_activity c JOIN pg_stat_activity h ON h.pid=ANY(pg_blocking_pids(c.pid)) WHERE c.application_name='digest_ref_contender' AND h.application_name='digest_ref_holder' AND c.wait_event='transactionid'"
for scenario in '11 false COMMIT f - 11' '11 false COMMIT f - 12' \
  '11 false ROLLBACK f - 12' '11 false ROLLBACK t - 12' '9 false COMMIT f false' '10 true COMMIT f true' \
  '11 false ROLLBACK t true' '12 true ROLLBACK t false' '9 detach COMMIT f false' '12 detach ROLLBACK t false'; do
  read -r id deleting finish expected tombstone other <<<"$scenario"
  object="$(printf '21000000-0000-4000-8000-%012d' "$id")"
  short_id="$(printf '%02d' "$id")"
  pins="$object|media-$short_id|{page-$short_id}"
  lookup="SELECT * FROM public.digest_lookup_fixture($id)"
  delete="SELECT public.digest_ref_fixture($id, true)"
  holder_expected=t; contender_expected="$expected"; deadline=infinity
  if [[ -n "$other" ]]; then
    holder_query="SELECT public.digest_ref_fixture($id, false)"
    duration='1 minute'; [[ "$finish" != ROLLBACK || "$expected" != f ]] || duration='8 seconds'
  elif [[ "$deleting" == detach ]]; then
    holder_query="SELECT 1 FROM public.storage_validated_digest_winners WHERE object_id='$object' FOR UPDATE"
    query="SELECT * FROM public.digest_read_lookup_fixture($id, clock_timestamp() + interval '5 minutes')"
    holder_expected=$'1\n1'; contender_expected=''
    if [[ "$expected" == t ]]; then
      provisional="$(psql_run -Atc "BEGIN ISOLATION LEVEL READ COMMITTED; $query; ROLLBACK")"
      [[ "$provisional" == "$pins" && "$(psql_run -Atc "SELECT read_until = '-infinity' FROM public.storage_validated_digest_winners WHERE object_id='$object'")" == t ]] ||
        { printf 'rolled-back playback lookup left protection or returned wrong pins\n' >&2; exit 1; }
      printf 'read lookup rollback returned provisional pins without a committed lease\n'
      contender_expected="$pins"
    fi
  elif [[ "$deleting" == true ]]; then
    holder_query="$delete"; query="$lookup"; contender_expected=''
    if [[ "$expected" == t ]]; then contender_expected="$pins"; fi
  else
    holder_query="$lookup"; query="$delete"; holder_expected="$pins"
  fi
  race="$dir/ref-$scenario"
  mkdir -- "$race"
  mkfifo "$race/holder-input" "$race/contender-input"
  exec 3<>"$race/holder-input" 4<>"$race/contender-input"
  PGAPPNAME=digest_ref_holder psql_run -At <"$race/holder-input" 3>&- 4>&- >"$race/holder" & holder=$!
  PGAPPNAME=digest_ref_contender psql_run -At <"$race/contender-input" 3>&- 4>&- >"$race/contender" & contender=$!
  printf "BEGIN ISOLATION LEVEL READ COMMITTED; %s;\n\\! touch '%s/holder-ready'\n" "$holder_query" "$race" >&3
  printf "\\! touch '%s/contender-connected'\n" "$race" >&4
  wait_for_marker "$race/holder-ready"
  wait_for_marker "$race/contender-connected"
  if [[ -n "$other" ]]; then
    # Start the deadline only once every connection it times is open.
    monitor "SELECT clock_timestamp() + interval '$duration'"
    deadline="$answer"
    query="SELECT public.digest_ref_fixture($other, false, '', '$object', '$deadline')"
  fi
  printf '%s;\n\\q\n' "$query" >&4; exec 4>&-
  wait_for_answer 1 "$waiting_sql" || { printf 'reference contender did not wait on holder: %s\n' "$scenario" >&2; exit 1; }
  monitor "SELECT clock_timestamp() < '$deadline'"
  [[ "$answer" == t ]] || { printf 'reference contender did not block before deadline: %s\n' "$scenario" >&2; exit 1; }
  if [[ "$deleting" == detach ]]; then
    printf "%s\n" "SET LOCAL lock_timeout = '2s';
      WITH detached AS (DELETE FROM public.storage_validated_digest_references
                        WHERE reference_id='$object' AND object_id='$object' RETURNING 1)
      SELECT count(*) FROM detached;" >&3
  fi
  if [[ -n "$other" && "$finish" == ROLLBACK && "$expected" == f ]]; then
    wait_for_answer t "SELECT clock_timestamp() >= '$deadline'" || { printf 'reference deadline did not pass while the contender waited\n' >&2; exit 1; }
    monitor "$waiting_sql"
    [[ "$answer" == 1 ]] || { printf 'reference contender stopped waiting before the holder finished: %s\n' "$scenario" >&2; exit 1; }
  fi
  printf '%s;\n\\q\n' "$finish" >&3; exec 3>&-
  wait "$holder"; wait "$contender"
  [[ "$(<"$race/holder")" == "$holder_expected" && "$(<"$race/contender")" == "$contender_expected" ]] || { printf 'unexpected reference race result: %s\n' "$scenario" >&2; exit 1; }
  if [[ -n "$other" ]]; then
    target=none
    if [[ "$finish" == COMMIT ]]; then
      target="$object"
    elif [[ "$expected" == t ]]; then
      target="$(printf '21000000-0000-4000-8000-%012d' "$other")"
    fi
    [[ "$(psql_run -Atc "SELECT coalesce(string_agg(object_id::text, ','), 'none') FROM public.storage_validated_digest_references WHERE reference_id='$object'")" == "$target" ]] || exit 1
    psql_run -c "DELETE FROM public.storage_validated_digest_references WHERE reference_id='$object'"
    printf 'reference-key lock case passed: holder=%s contender=%s committed reference target=%s\n' "$finish" "$expected" "$target"
  elif [[ "$deleting" == detach ]]; then
    [[ "$(psql_run -Atc "SELECT deleting_at IS NULL, read_until > clock_timestamp(), EXISTS (SELECT FROM public.storage_validated_digest_references WHERE reference_id='$object' AND object_id='$object') FROM public.storage_validated_digest_winners WHERE object_id='$object'")" == "t|$expected|$expected" ]] || exit 1
    if [[ "$expected" == f ]]; then
      [[ "$(psql_run -Atc "$delete")" == t ]] || exit 1
    else
      psql_run -c "BEGIN; SELECT 1 FROM public.storage_validated_digest_winners WHERE object_id='$object' FOR UPDATE; DELETE FROM public.storage_validated_digest_references WHERE reference_id='$object'; COMMIT" >/dev/null
      [[ "$(psql_run -Atc "$delete")" == f ]] || exit 1
    fi
    printf 'read lookup/detach lock case passed: detach=%s committed-read=%s\n' "$finish" "$expected"
  else
    [[ "$(psql_run -Atc "SELECT (deleting_at IS NOT NULL) = $tombstone AND ARRAY(SELECT r.reference_id FROM public.storage_validated_digest_references r WHERE r.object_id=w.object_id) = CASE WHEN $tombstone THEN ARRAY[]::uuid[] ELSE ARRAY[w.object_id] END FROM public.storage_validated_digest_winners w WHERE object_id='$object'")" == t ]] || exit 1
    printf 'claim lookup/delete lock case passed: delete-first=%s holder=%s contender-won=%s\n' "$deleting" "$finish" "$expected"
  fi
done
psql_run <<'SQL'
DO $$ DECLARE attempt record; original jsonb; BEGIN
    FOR attempt IN SELECT * FROM (VALUES ('01','quarantined=false'), ('10','deleting_at=NULL'), ('10','deleting_at=''infinity''')) AS changes(suffix, assignment) LOOP
        SELECT to_jsonb(w) INTO STRICT original FROM public.storage_validated_digest_winners w WHERE right(object_id::text,2)=attempt.suffix;
        BEGIN
            EXECUTE format('UPDATE public.storage_validated_digest_winners SET %s WHERE right(object_id::text,2)=%L', attempt.assignment, attempt.suffix);
            RAISE EXCEPTION 'retirement mutation accepted: %', attempt.assignment;
        EXCEPTION WHEN check_violation THEN NULL; END;
        IF (SELECT to_jsonb(w) FROM public.storage_validated_digest_winners w WHERE right(object_id::text,2)=attempt.suffix) IS DISTINCT FROM original THEN
            RAISE EXCEPTION 'rejected retirement mutation changed state: %', attempt.assignment;
        END IF;
        RAISE NOTICE 'committed retirement preserved: %', attempt.assignment;
    END LOOP;
END $$;
DROP FUNCTION public.digest_read_lookup_fixture(int, timestamptz);
DROP FUNCTION public.digest_read_statement(UUID, UUID, BYTEA, BIGINT, UUID, UUID, UUID, UUID, TIMESTAMPTZ, UUID, TIMESTAMPTZ);
DROP FUNCTION public.digest_lookup_fixture(int);
DROP FUNCTION public.digest_claim_statement(UUID, UUID, BYTEA, BIGINT, UUID, UUID, UUID, UUID, TIMESTAMPTZ, UUID);
DROP FUNCTION public.digest_ref_fixture(int, bool, text, uuid, timestamptz);
SQL

reserve="PREPARE reserve_session(uuid, uuid, text, text, bytea, uuid) AS $(<"$tests_dir/../src/ingest_session_reserve.sql")"
terminate="PREPARE terminate_session(uuid, uuid, text, uuid, text, bytea, uuid, bigint, bigint, uuid) AS $(<"$tests_dir/../src/ingest_session_terminate.sql")"
lease="PREPARE acquire_write_lease(uuid, uuid, text, uuid, bytea, uuid, bigint, bigint, uuid) AS $(<"$tests_dir/../src/ingest_session_acquire_write_lease.sql")"
advance="PREPARE advance_checkpoint(uuid, uuid, text, uuid, bytea, uuid, bigint, bigint, bigint, uuid) AS $(<"$tests_dir/../src/ingest_session_advance_checkpoint.sql")"
scope="'01000000-0000-4000-8000-000000000001', '11000000-0000-4000-8000-000000000001', 'digest-test-owner'"
fp="decode(repeat('de', 32), 'hex')"
gen="'41000000-0000-4000-8000-000000000001'"

waiting_sql="SELECT count(*) FROM pg_stat_activity c JOIN pg_stat_activity h ON h.pid=ANY(pg_blocking_pids(c.pid)) WHERE c.application_name='ingest_session_contender' AND h.application_name='ingest_session_holder' AND c.wait_event='transactionid'"
for scenario in 'abort terminal COMMIT aborted - 0 0 aborted' 'abort terminal ROLLBACK aborted 1 1 100 active' \
                'abort checkpoint COMMIT 1 aborted 1 100 aborted' 'abort checkpoint ROLLBACK 1 aborted 0 0 aborted' \
                'expire checkpoint ROLLBACK 1 expired 0 0 expired' 'advance checkpoint ROLLBACK 1 - 0 0 active' \
                'grant lease COMMIT - - 0 0 active' 'grant lease ROLLBACK - - 0 0 active' \
                'checkpoint_lost terminal COMMIT aborted - 0 0 aborted' \
                'checkpoint_lost terminal ROLLBACK aborted 1 1 100 active' \
                'checkpoint_lost checkpoint COMMIT 1 - 1 100 active' \
                'checkpoint_lost checkpoint ROLLBACK 1 aborted 0 0 aborted'; do
  read -r action first finish holder_expected contender_expected rev offset terminal <<<"$scenario"
  crosses_idle=false
  case "$action $finish" in 'expire ROLLBACK'|'advance ROLLBACK'|'grant ROLLBACK') crosses_idle=true ;; esac
  initial_idle="absolute_deadline - interval '23 hours 55 minutes'"
  sid="$(psql_run -Atc 'SELECT gen_random_uuid()')"
  [[ "$sid" =~ ^[0-9a-f-]{36}$ ]]
  [[ "$(psql_run -Atc "$reserve" -c "EXECUTE reserve_session($scope, 'race-$action-$first-$finish', $fp, '$sid')")" == "$sid" ]]
  psql_run -c "UPDATE public.ingest_session_reservations SET idle_deadline=$initial_idle WHERE id='$sid'"
  lease_id="$(psql_run -Atc 'SELECT gen_random_uuid()')"
  [[ "$lease_id" =~ ^[0-9a-f-]{36}$ ]]
  lease_before="write_lease_id='$lease_id' AND write_lease_generation=$gen::uuid"
  lease_after='write_lease_id IS NULL'
  if [[ "$action" == grant ]]; then
    holder_prepare="$lease"; holder_expected="$lease_id"
    holder_query="EXECUTE acquire_write_lease($scope, '$sid', $fp, $gen, 0, 0, '$lease_id');"
    contender_prepare="$lease"
    contender_query="EXECUTE acquire_write_lease($scope, '$sid', $fp, $gen, 0, 0, gen_random_uuid());"
    if [[ "$finish" == COMMIT ]]; then lease_after="$lease_before"; fi
    lease_before='write_lease_id IS NULL'
  else
    [[ "$(psql_run -Atc "$lease" -c "EXECUTE acquire_write_lease($scope, '$sid', $fp, $gen, 0, 0, '$lease_id')")" == "$lease_id" ]]
    terminal_snapshot='NULL, NULL, NULL, NULL, NULL'
    if [[ "$action" == checkpoint_lost ]]; then terminal_snapshot="$fp, $gen, 0, 0, '$lease_id'"; fi
    terminal_query="EXECUTE terminate_session($scope, '$sid', '$action', $terminal_snapshot);"
    advance_query="EXECUTE advance_checkpoint($scope, '$sid', $fp, $gen, 0, 0, 100, '$lease_id');"
    if [[ "$action" == advance ]]; then
      holder_prepare="$advance"; holder_query="$advance_query"
      contender_prepare="$advance"; contender_query="$advance_query"
      lease_after="$lease_before"
    elif [[ "$first" == checkpoint ]]; then
      holder_prepare="$advance"; holder_query="$advance_query"
      contender_prepare="$terminate"; contender_query="$terminal_query"
    else
      holder_prepare="$terminate"; holder_query="$terminal_query"
      contender_prepare="$advance"; contender_query="$advance_query"
    fi
  fi

  race="$dir/session-$action-$first-$finish"
  mkdir -- "$race"
  mkfifo "$race/holder-input" "$race/contender-input"
  exec 3<>"$race/holder-input" 4<>"$race/contender-input"
  PGAPPNAME=ingest_session_holder psql_run -At <"$race/holder-input" 3>&- 4>&- >"$race/holder" & holder=$!
  PGAPPNAME=ingest_session_contender psql_run -At <"$race/contender-input" 3>&- 4>&- >"$race/contender" & contender=$!
  printf "%s\n\\! touch '%s/holder-prepared'\n" "$holder_prepare" "$race" >&3
  printf "%s\n\\! touch '%s/contender-prepared'\n" "$contender_prepare" "$race" >&4
  wait_for_marker "$race/holder-prepared"
  wait_for_marker "$race/contender-prepared"
  if [[ "$crosses_idle" == true ]]; then
    # Start the short deadline only once every connection it times is open.
    monitor "UPDATE public.ingest_session_reservations SET idle_deadline=clock_timestamp() + interval '8 seconds'
      WHERE id='$sid' RETURNING idle_deadline"
    initial_idle="'$answer'::timestamptz"
  fi
  printf "BEGIN ISOLATION LEVEL READ COMMITTED; SET LOCAL idle_in_transaction_session_timeout = '30s';\n%s\n\\! touch '%s/holder-ready'\n" \
    "$holder_query" "$race" >&3
  wait_for_marker "$race/holder-ready"
  printf 'BEGIN ISOLATION LEVEL READ COMMITTED;\n%s\nCOMMIT;\n\\q\n' "$contender_query" >&4; exec 4>&-
  blocked=0
  for _ in {1..100}; do
    monitor "$waiting_sql"
    if [[ "$answer" == 1 ]]; then blocked=1; break; fi
    sleep 0.1
  done
  [[ "$blocked" == 1 ]] || { printf 'ingest session contender did not wait on holder: %s\n' "$scenario" >&2; exit 1; }
  if [[ "$crosses_idle" == true ]]; then
    expired_sql="SELECT clock_timestamp() >= idle_deadline FROM public.ingest_session_reservations WHERE id='$sid'"
    monitor "$expired_sql"
    [[ "$answer" == f ]] || { printf 'contender arrived after the idle cutoff: %s\n' "$scenario" >&2; exit 1; }
    expired=0
    for _ in {1..100}; do
      monitor "$expired_sql"
      if [[ "$answer" == t ]]; then expired=1; break; fi
      sleep 0.1
    done
    [[ "$expired" == 1 ]] || { printf 'idle cutoff did not pass while the contender waited\n' >&2; exit 1; }
    monitor "$waiting_sql"
    [[ "$answer" == 1 ]] || { printf 'contender stopped waiting before the holder released the row: %s\n' "$scenario" >&2; exit 1; }
  fi
  [[ "$(psql_run -Atc "SELECT checkpoint_revision=0 AND checkpoint_offset=0
       AND checkpoint_generation IS NULL AND terminal_reason IS NULL AND terminal_at IS NULL
       AND ($lease_before)
       AND idle_deadline=$initial_idle
       AND EXISTS (SELECT FROM public.ingest_session_cleanup_intents
         WHERE session_id=session.id AND kind='absolute_expiry' AND due_at=session.absolute_deadline)
       AND NOT EXISTS (SELECT FROM public.ingest_session_cleanup_intents
         WHERE session_id=session.id AND kind='terminal_reconcile')
     FROM public.ingest_session_reservations AS session WHERE session.id='$sid'")" == t ]] || {
    printf 'observer saw an unexpected checkpoint, lease or cleanup state: %s\n' "$scenario" >&2; exit 1;
  }
  printf '%s;\n\\q\n' "$finish" >&3; exec 3>&-
  wait "$holder"; wait "$contender"
  result="$(<"$race/contender")"
  [[ "$(<"$race/holder")" == "$holder_expected" && "${result:--}" == "$contender_expected" ]] || {
    printf 'unexpected session statement result: %s\n' "$scenario" >&2; exit 1;
  }
  [[ "$(psql_run -Atc "SELECT COALESCE(terminal_reason, 'active'), checkpoint_revision, checkpoint_offset,
       (terminal_at IS NULL) = ('$terminal' = 'active'), ($lease_after),
       checkpoint_generation IS NOT DISTINCT FROM CASE WHEN $rev = 0 THEN NULL ELSE $gen::uuid END,
       CASE WHEN $rev = 0 THEN idle_deadline = $initial_idle ELSE idle_deadline > $initial_idle END,
       EXISTS (SELECT FROM public.ingest_session_cleanup_intents
         WHERE session_id=session.id AND kind='absolute_expiry' AND due_at=session.absolute_deadline),
       (SELECT due_at FROM public.ingest_session_cleanup_intents
         WHERE session_id=session.id AND kind='terminal_reconcile') IS NOT DISTINCT FROM session.terminal_at
     FROM public.ingest_session_reservations AS session WHERE session.id='$sid'")" == "$terminal|$rev|$offset|t|t|t|t|t|t" ]] || {
    printf 'unexpected committed session or cleanup state: %s\n' "$scenario" >&2; exit 1;
  }
  printf 'ingest session row fence and cleanup intents passed: %s, %s first, %s; checkpoint revision=%s, state=%s\n' \
    "$action" "$first" "$finish" "$rev" "$terminal"
done

claim_cleanup="PREPARE claim_cleanup(uuid, uuid, text, uuid) AS $(<"$tests_dir/../src/ingest_session_claim_cleanup.sql")"
ack_cleanup="PREPARE ack_cleanup(uuid, uuid, text, uuid, text, uuid) AS $(<"$tests_dir/../src/ingest_session_ack_cleanup_enqueue.sql")"
sid="$(psql_run -Atc 'SELECT gen_random_uuid()')"
[[ "$sid" =~ ^[0-9a-f-]{36}$ ]]
[[ "$(psql_run -Atc "$reserve" -c "EXECUTE reserve_session($scope, 'race-cleanup-delivery', $fp, '$sid')")" == "$sid" ]]
claim_query="EXECUTE claim_cleanup($scope, '$sid');"
intent_predicate="session_id='$sid' AND kind='absolute_expiry'"
lock_intent="SELECT 1 FROM public.ingest_session_cleanup_intents WHERE $intent_predicate FOR UPDATE;"

race="$dir/cleanup-delivery"
mkdir -- "$race"
mkfifo "$race/holder-input" "$race/ack-input"
exec 3<>"$race/holder-input"
PGAPPNAME=cleanup_intent_holder psql_run -At <"$race/holder-input" 3>&- >"$race/holder" & holder=$!
printf "BEGIN; SET LOCAL idle_in_transaction_session_timeout = '30s';\n%s\n\\! touch '%s/claim-locked'\n" "$lock_intent" "$race" >&3
wait_for_marker "$race/claim-locked"
result="$(psql_run -Atc "$claim_cleanup" -c "SET lock_timeout = '2s'" -c "$claim_query")"
[[ -z "$result" ]] || { printf 'competing claim did not skip the locked intent\n' >&2; exit 1; }
printf "ROLLBACK;\n\\! touch '%s/claim-unlocked'\n" "$race" >&3
wait_for_marker "$race/claim-unlocked"
result="$(psql_run -Atc "$claim_cleanup" -c "$claim_query")"
IFS='|' read -r claimed_session kind claim_id delay <<<"$result"
[[ "$result" != *$'\n'* && "$claimed_session" == "$sid" && "$kind" == absolute_expiry &&
   "$claim_id" =~ ^[0-9a-f-]{36}$ && "$delay" =~ ^[0-9]+$ ]] || {
  printf 'released cleanup intent was not claimable\n' >&2; exit 1;
}
printf 'cleanup claim skipped the locked intent and succeeded after release\n'

exec 4<>"$race/ack-input"
PGAPPNAME=cleanup_intent_ack psql_run -At <"$race/ack-input" 3>&- 4>&- >"$race/ack" & contender=$!
printf "%s\n\\! touch '%s/ack-prepared'\n" "$ack_cleanup" "$race" >&4
wait_for_marker "$race/ack-prepared"
# Start the short claim only once every connection it times is open.
monitor "UPDATE public.ingest_session_cleanup_intents AS intent
  SET claimed_until=clock_timestamp() + interval '8 seconds'
  WHERE $intent_predicate AND delivery_claim_id='$claim_id' RETURNING to_jsonb(intent)"
intent_snapshot="$answer"
printf "BEGIN; SET LOCAL idle_in_transaction_session_timeout = '30s';\n%s\n\\! touch '%s/ack-locked'\n" "$lock_intent" "$race" >&3
wait_for_marker "$race/ack-locked"
printf "BEGIN ISOLATION LEVEL READ COMMITTED;\nEXECUTE ack_cleanup(%s, '%s', 'absolute_expiry', '%s');\nCOMMIT;\n\\q\n" \
  "$scope" "$sid" "$claim_id" >&4
exec 4>&-
waiting_sql="SELECT count(*) FROM pg_stat_activity c JOIN pg_stat_activity h ON h.pid=ANY(pg_blocking_pids(c.pid)) WHERE c.application_name='cleanup_intent_ack' AND h.application_name='cleanup_intent_holder' AND c.wait_event='transactionid'"
wait_for_answer 1 "$waiting_sql" || { printf 'cleanup acknowledgement did not wait on the intent lock\n' >&2; exit 1; }
intent_live="SELECT clock_timestamp() < claimed_until FROM public.ingest_session_cleanup_intents WHERE $intent_predicate"
monitor "$intent_live"
[[ "$answer" == t ]] || { printf 'cleanup claim expired before the acknowledgement waited\n' >&2; exit 1; }
wait_for_answer f "$intent_live" || { printf 'cleanup claim did not expire while the acknowledgement waited\n' >&2; exit 1; }
monitor "$waiting_sql"
[[ "$answer" == 1 ]] || { printf 'cleanup acknowledgement stopped waiting before the intent lock was released\n' >&2; exit 1; }
printf 'ROLLBACK;\n\\q\n' >&3; exec 3>&-
wait "$holder"; wait "$contender"
[[ "$(<"$race/holder")" == $'1\n1' && ! -s "$race/ack" &&
   "$(psql_run -Atc "SELECT to_jsonb(intent) FROM public.ingest_session_cleanup_intents AS intent WHERE $intent_predicate")" == "$intent_snapshot" ]] || {
  printf 'acknowledgement consumed or changed a claim that expired during the lock wait\n' >&2; exit 1;
}
printf 'cleanup acknowledgement refused the claim that expired during the lock wait\n'
printf '\\q\n' >&"${RACE_MONITOR[1]}"
wait "$monitor_pid"
psql_run <<'SQL'
BEGIN;
DELETE FROM public.ingest_session_cleanup_intents AS c
USING public.ingest_session_reservations AS s
WHERE c.session_id = s.id AND s.principal_id = 'digest-test-owner'
  AND s.library_id = '11000000-0000-4000-8000-000000000001';
DELETE FROM public.ingest_session_reservations
WHERE principal_id = 'digest-test-owner' AND library_id = '11000000-0000-4000-8000-000000000001';
COMMIT;
SQL
