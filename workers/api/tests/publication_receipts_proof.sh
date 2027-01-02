#!/usr/bin/env bash
# Commit a receipt with its publication and check the writer can tell a reused transaction apart.
# Mirror claims and server pins are simulated. The receipt query is the writer's own.
# shellcheck disable=SC2016 # Dollar parameters in single quotes are SQL's.
set -euo pipefail

: "${DATABASE_URL:?DATABASE_URL (disposable Postgres) is required}"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
fixture="$root/workers/api/tests/fixtures/flac_import_fixture.sql"
rollback="$root/workers/api/tests/fixtures/publication_receipts_rollback.sql"
identity=$(printf '%s\n' "$root"/migrations/*_flac_import_identity.sql)
receipts=$(printf '%s\n' "$root"/migrations/*_publication_receipts.sql)
# The grants and the migrations' runtime grants are named for production.
db=nntunev2_production
writer=nntune_fulfilment_ingest_production
app=nntune_launch_runtime
# The writer's application login, as its own test creates it.
reader=outcome_reader
password=disposable-receipts-proof
table=public.nntune_publication_receipts_v1
url_base="${DATABASE_URL%%\?*}"
db_url() { printf '%s/%s%s' "${url_base%/*}" "$1" "${DATABASE_URL:${#url_base}}"; }
url=$(db_url "$db")
host=$(python3 -I -c 'import sys, urllib.parse; print(urllib.parse.urlsplit(sys.argv[1]).hostname)' "$DATABASE_URL")
work="$(mktemp -d)"
export PGOPTIONS='-c search_path=public,pg_catalog -c client_min_messages=warning'

admin() { psql "$DATABASE_URL" -X -q -v ON_ERROR_STOP=1 "$@"; }
run() { psql "$url" -X -q -At -v ON_ERROR_STOP=1 "$@"; }
fail() { printf 'publication receipts proof: %s\n' "$*" >&2; exit 1; }
cleanup() {
  wait 2>/dev/null || true
  if [[ -n ${roles:-} ]]; then
    admin -c "DROP DATABASE IF EXISTS $db WITH (FORCE)" -c 'DROP DATABASE IF EXISTS receipts_restored WITH (FORCE)' \
      -c 'DROP DATABASE IF EXISTS receipts_strict WITH (FORCE)' -c "DROP ROLE IF EXISTS $app, $writer, $reader" \
      >/dev/null 2>&1 || true
  fi
  rm -rf "$work"
}
trap cleanup EXIT
ms() { echo $(( ($(date +%s%N) - $1) / 1000000 )); }

# login DATABASE ROLE ARGS: one login per call, as the Workers and the writer connect.
login() {
  local target=$1 role=$2
  shift 2
  PGPASSWORD=$password psql "$(db_url "$target")" -X -q -At -v ON_ERROR_STOP=1 -v VERBOSITY=verbose \
    -c "\\connect - $role" "$@"
}
as() { login "$db" "$@"; }
# refused STATE LABEL ROLE ARGS: the login fails with that SQLSTATE.
refused() {
  local state=$1 label=$2 out
  shift 2
  if out=$(as "$@" 2>&1); then fail "$label was accepted: $out"; fi
  [[ $out == *"ERROR:  $state:"* ]] || fail "$label: expected $state: $out"
}
deploy() {
  REQUEST_FULFILMENT_MIGRATOR_URL="${url_base%/*}/$db" REQUEST_FULFILMENT_DB_HOST=$host REQUEST_FULFILMENT_DB_OID=$oid \
    REQUEST_FULFILMENT_RUNTIME_LOGIN=$app REQUEST_FULFILMENT_IMPORTS=true python3 -I - "$root/.github/scripts" <<'PY'
import os, sys
sys.path.insert(0, sys.argv[1])
import request_fulfilment_database as step
checked = step.normalize_url
step.normalize_url = lambda raw, database: checked(raw, database).replace("sslmode=verify-full", "sslmode=disable")
sys.exit(step.main(["production"], os.environ))
PY
}

publisher=f1ac0000000040008000000000000001
other=f1ac0000000040008000000000000002
claim() { printf 'c1a10000-0000-4000-8000-%012d' "$1"; }
# publication N CLAIM END [PUBLISHER]: request fulfilment's visibility
# transaction on its own login, with synthetic publication rows (a job and a
# track) and, when CLAIM is set, that claim's receipt after the bind. It prints
# its transaction, then ends with END.
publication() {
  cat <<SQL
BEGIN ISOLATION LEVEL READ COMMITTED;
SELECT pg_current_xact_id() AS xid \gset
\echo :xid
INSERT INTO public.ingest_jobs (id, user_id, idempotency_key, status)
SELECT 'receipt-job-$1', id, 'receipt-job-$1', 'done' FROM public.users
WHERE id = 'flac-owner' AND role = 'admin' AND deleting_at IS NULL;
INSERT INTO public.tracks (release_id, medium_no, track_no, mbid, title, duration_ms)
VALUES ('f1ac0000-0000-4000-8000-000000000300', 1, $1, 'f1ac0000-0000-4000-8000-000000000301', 'Tone', 1800);
SQL
  if [[ -n $2 ]]; then printf "INSERT INTO %s (claim, publisher) VALUES ('%s', '%s');\n" "$table" "$2" "${4:-$publisher}"; fi
  printf '%s;\n' "$3"
}
publish() { publication "$@" | as "$writer" -f -; }
# rows N: publication N's job and track. left N [CLAIM]: those and the receipt naming CLAIM.
rows() {
  run -c "SELECT (SELECT count(*) FROM public.ingest_jobs WHERE id = 'receipt-job-$1') || ' ' ||
    (SELECT count(*) FROM public.tracks WHERE release_id = 'f1ac0000-0000-4000-8000-000000000300' AND track_no = $1)"
}
left() {
  echo "$(rows "$1") $(run -c "SELECT coalesce((SELECT publisher || ' ' || app_xid FROM $table
    WHERE claim = NULLIF('${2:-}', '')::uuid), 'none')")"
}
status() { run -c "SELECT pg_xact_status('$1'::xid8)"; }
# check DATABASE CLAIM:PUBLISHER:XID...: the writer's receipt check, as it sends
# it to the application primary from a read-only session. 0 lets the writer
# retire the claims, 1 waits and 2 refuses. Only its server pins are reduced.
check() {
  local target=$1 claims='' owners='' xids='' bound c p x
  shift
  for bound in "$@"; do
    IFS=: read -r c p x <<<"$bound"
    claims+="${claims:+,}$c" owners+="${owners:+,}$p" xids+="${xids:+,}$x"
  done
  PGOPTIONS='-c search_path=pg_catalog -c default_transaction_read_only=on -c client_min_messages=warning' \
    login "$target" "$reader" -c "SELECT CASE WHEN NOT pg_catalog.pg_is_in_recovery()
        AND session_user=current_user AND current_user='$reader'
        AND current_setting('transaction_read_only')='on'
        AND NOT EXISTS (SELECT FROM unnest('{$publisher}'::uuid[]) p
            WHERE NOT EXISTS (SELECT FROM public.storage_environments e WHERE e.id=p))
    THEN (SELECT coalesce(max(CASE
            WHEN state = 'committed' AND exact THEN 0
            WHEN state = 'aborted' AND NOT named THEN 0
            WHEN state IN ('committed','aborted') THEN 2
            ELSE 1 END), 0)
        FROM (SELECT pg_xact_status(b.x) AS state,
                EXISTS (SELECT FROM $table r
                        WHERE r.claim=b.c AND r.publisher=b.p AND r.app_xid=b.x) AS exact,
                EXISTS (SELECT FROM $table r WHERE r.claim=b.c OR r.app_xid=b.x) AS named
              FROM unnest('{$claims}'::uuid[], '{$owners}'::text[], '{$xids}'::xid8[])
                AS b(c, p, x)) s) END"
}
expect_check() {
  local want=$1 label=$2 got
  shift 2
  got=$(check "$@" 2>&1) || fail "$label: the check failed: $got"
  [[ $got == "$want" ]] || fail "$label: the writer's check returned $got, not $want"
}
# Every row outside the receipts, hashed. An optional OID list scopes the upgrade check.
fingerprint() {
  psql "$(db_url "${1:-$db}")" -X -q -At -v ON_ERROR_STOP=1 -v relations="${2:-}" -f - <<'SQL'
SELECT md5(string_agg(c.relname || ' ' || (xpath('/row/h/text()',
    query_to_xml(format('SELECT md5(coalesce(string_agg(t::text, E''\n'' ORDER BY t::text), '''')) AS h FROM %s t',
                        c.oid::regclass), false, true, '')))[1]::text, E'\n' ORDER BY c.relname))
FROM pg_class c WHERE c.relnamespace = 'public'::regnamespace AND c.relkind IN ('r', 'p')
  AND c.relname <> 'nntune_publication_receipts_v1'
  AND (:'relations' = '' OR c.oid = ANY(NULLIF(:'relations', '')::oid[]));
SQL
}
# Include column ACLs on all selected relations, even columns that gain their first ACL.
privileges() {
  run -v relations="$1" -v routines="$2" -f - <<'SQL'
WITH relations AS (
  SELECT oid, relacl FROM pg_class
  WHERE relnamespace = 'public'::regnamespace AND oid = ANY(:'relations'::oid[])
)
SELECT md5(string_agg(x, E'\n' ORDER BY x)) FROM (
  SELECT c.oid::regclass || ' ' || coalesce(c.relacl::text, '') FROM relations c
  UNION ALL SELECT a.attrelid::regclass || '.' || a.attname || ' ' || a.attacl::text
  FROM pg_attribute a JOIN relations c ON c.oid = a.attrelid
  WHERE a.attacl IS NOT NULL
  UNION ALL SELECT p.oid::regprocedure || ' ' || coalesce(p.proacl::text, '') FROM pg_proc p
  WHERE p.pronamespace = 'public'::regnamespace AND p.oid = ANY(:'routines'::oid[])
) s(x);
SQL
}
# Who may do what on the receipts, the owner aside.
receipt_grants() {
  run -c "SELECT coalesce(string_agg(x, ' ' ORDER BY x), 'none') FROM (
    SELECT g.grantee::regrole || ':' || g.privilege_type FROM pg_class c, aclexplode(c.relacl) g
    WHERE c.oid = '$table'::regclass AND g.grantee <> c.relowner
    UNION ALL SELECT g.grantee::regrole || ':' || g.privilege_type || '(' || a.attname || ')'
    FROM pg_attribute a, aclexplode(a.attacl) g WHERE a.attrelid = '$table'::regclass) s(x)"
}
receipt_rows() { run -c "SELECT md5(string_agg(claim || ' ' || publisher || ' ' || app_xid, E'\n' ORDER BY claim)) FROM $table"; }

# ---- Base: every migration before the receipts, as production has it, with populated state.
admin -c "CREATE ROLE $app LOGIN CONNECTION LIMIT 10 PASSWORD '$password'" \
  -c "CREATE ROLE $writer LOGIN NOINHERIT CONNECTION LIMIT 6 PASSWORD '$password'" \
  -c "CREATE ROLE $reader LOGIN CONNECTION LIMIT 1 PASSWORD '$password'" \
  -c "CREATE DATABASE $db" >/dev/null
roles=created
oid=$(run -c 'SELECT oid FROM pg_database WHERE datname = current_database()')
later=()
for f in "$root"/migrations/*.sql; do
  if [[ -f $receipts && ! $f < $receipts ]]; then
    [[ $f == "$receipts" ]] || later+=("$f")
    continue
  fi
  if [[ $f == "$identity" ]]; then
    run -f "$root/workers/api/src/ingest_session_part_schema.sql" -f "$root/workers/api/src/ingest_session_completion_schema.sql" >/dev/null
  fi
  run -f "$f" >/dev/null
done
# One published import and one staged import, waiting for its release.
run -f "$fixture" -c 'SELECT pg_temp.seed_scopes()' \
  -c "SELECT pg_temp.record(1, 'flac-owner', pg_temp.u(11), pg_temp.u(200), 1, 1)" \
  -c "SELECT pg_temp.import(1, 'flac-owner', pg_temp.u(11), pg_temp.track(pg_temp.u(200), 1, 1))" \
  -c "SELECT pg_temp.record(2, 'flac-owner', pg_temp.u(11), pg_temp.u(201), 1, 1, decoded => 'other')" \
  -c "SELECT pg_temp.stored(2, pg_temp.u(11), 'flac-owner', 'flac-job-2', pg_temp.h('stored-2'), 40002)" \
  -c "SELECT public.flac_import_publish('flac-owner', pg_temp.u(102), NULL, 'infinity')" >/dev/null
run -c "GRANT SELECT (id) ON public.storage_environments TO $reader"
out=$(deploy 2>&1) || fail "grants: $out"
# Claims the earlier application bound: one committed without a receipt, one aborted.
old_committed=$(publish 90 '' COMMIT)
old_aborted=$(publish 91 '' ROLLBACK)
staged=$(run -c "SELECT count(*) FROM public.storage_validated_digest_references
  WHERE substr(reference_id::text, 15, 1) = '8'")
[[ $staged == 1 && $(rows 90) == '1 1' && $(rows 91) == '0 0' ]] ||
  fail "the base state is not populated: $staged staged, $(rows 90), $(rows 91)"
# Later migrations can add relations and routines. Check the objects present at this point.
relations=$(run -c "SELECT ARRAY(SELECT oid FROM pg_class WHERE relnamespace = 'public'::regnamespace)")
routines=$(run -c "SELECT ARRAY(SELECT oid FROM pg_proc WHERE pronamespace = 'public'::regnamespace)")
state=$(fingerprint "$db" "$relations")
grants=$(privileges "$relations" "$routines")

# ---- Before: nothing records which claim a publication committed.
refused 42P01 'a receipt before the migration' "$writer" -c "INSERT INTO $table (claim, publisher) VALUES ('$(claim 1)', '$publisher')"
out=$(check "$db" "$(claim 90):$publisher:$old_committed" 2>&1) && fail "the writer's check ran without receipts: $out"
[[ $out == *'ERROR:  42P01:'* ]] || fail "the writer's check without receipts: $out"
echo "before: no receipt table; the publication's receipt and the writer's check both fail 42P01, so committed claim $old_committed cannot be told from a reused transaction"
[[ -f $receipts ]] || fail 'no migration creates the publication receipts'

# ---- Upgrade.
start=$(date +%s%N)
run -f "$receipts" >/dev/null
for f in "${later[@]}"; do run -f "$f" >/dev/null; done
# The new code ships before the deploy's grants step runs.
shipped="$writer:INSERT(claim) $writer:INSERT(publisher) $writer:SELECT $app:SELECT"
[[ $(receipt_grants) == "$shipped" ]] ||
  fail "the migration's receipt grants: $(receipt_grants)"
out=$(deploy 2>&1) || fail "grants after the migration: $out"
echo "upgrade: the receipts migration and the deploy's grants applied in $(ms "$start") ms"
[[ $(fingerprint "$db" "$relations") == "$state" && $(privileges "$relations" "$routines") == "$grants" ]] ||
  fail 'the upgrade changed a row or an existing grant'
shape=$(run -f - <<'SQL'
SELECT string_agg(x, E'\n' ORDER BY x) FROM (
  SELECT format('column %s %s %s%s%s', a.attnum, a.attname, format_type(a.atttypid, a.atttypmod),
                CASE WHEN a.attnotnull THEN ' not null' ELSE '' END,
                coalesce(' default ' || pg_get_expr(d.adbin, d.adrelid), ''))
  FROM pg_attribute a LEFT JOIN pg_attrdef d ON (d.adrelid, d.adnum) = (a.attrelid, a.attnum)
  WHERE a.attrelid = 'public.nntune_publication_receipts_v1'::regclass AND a.attnum > 0 AND NOT a.attisdropped
  UNION ALL SELECT format('constraint %s %s', conname, pg_get_constraintdef(oid)) FROM pg_constraint
  WHERE conrelid = 'public.nntune_publication_receipts_v1'::regclass
  UNION ALL SELECT 'index ' || pg_get_indexdef(indexrelid) FROM pg_index
  WHERE indrelid = 'public.nntune_publication_receipts_v1'::regclass
  UNION ALL SELECT format('table %s %s', relkind, relpersistence) FROM pg_class
  WHERE oid = 'public.nntune_publication_receipts_v1'::regclass) s(x);
SQL
)
# The writer's own fixture, containers/mb-import/tests/publication_receipts.sql, described the same way.
[[ $shape == "column 1 claim uuid not null
column 2 publisher text not null
column 3 app_xid xid8 not null default pg_current_xact_id()
constraint nntune_publication_receipts_v1_app_xid_check CHECK ((app_xid = pg_current_xact_id()))
constraint nntune_publication_receipts_v1_app_xid_not_null NOT NULL app_xid
constraint nntune_publication_receipts_v1_claim_not_null NOT NULL claim
constraint nntune_publication_receipts_v1_pkey PRIMARY KEY (claim)
constraint nntune_publication_receipts_v1_publisher_check CHECK ((publisher ~ '^[0-9a-f]{32}\$'::text))
constraint nntune_publication_receipts_v1_publisher_not_null NOT NULL publisher
index CREATE INDEX nntune_publication_receipts_v1_xid ON public.nntune_publication_receipts_v1 USING btree (app_xid)
index CREATE UNIQUE INDEX nntune_publication_receipts_v1_pkey ON public.nntune_publication_receipts_v1 USING btree (claim)
table r p" ]] || fail "the table does not match the writer's fixture: $shape"
echo "upgrade: the table matches the writer's fixture; every earlier row, staged reference and grant is unchanged"

# ---- Least privilege: request fulfilment adds receipts and reads them to settle; nothing edits or removes one.
[[ $(receipt_grants) == "$shipped" ]] || fail "the receipts' grants: $(receipt_grants)"
run -c "GRANT SELECT ON $table TO $reader"
[[ $(publish 1 "$(claim 1)" COMMIT) =~ ^[0-9]+$ ]] || fail 'the first publication did not commit'
for statement in "UPDATE $table SET publisher = publisher" "DELETE FROM $table" "TRUNCATE $table" \
  "INSERT INTO $table (claim, publisher, app_xid) VALUES ('$(claim 2)', '$publisher', pg_current_xact_id())"; do
  refused 42501 "request fulfilment: $statement" "$writer" -c "$statement"
done
for statement in "INSERT INTO $table (claim, publisher) VALUES ('$(claim 2)', '$publisher')" \
  "UPDATE $table SET publisher = publisher" "DELETE FROM $table" "TRUNCATE $table"; do
  refused 42501 "the writer's login: $statement" "$reader" -c "$statement"
done
for statement in "INSERT INTO $table (claim, publisher) VALUES ('$(claim 2)', '$publisher')" \
  "UPDATE $table SET publisher = publisher" "DELETE FROM $table" "TRUNCATE $table"; do
  refused 42501 "the API login: $statement" "$app" -c "$statement"
done
for statement in "UPDATE $table SET publisher = publisher" \
  "INSERT INTO $table VALUES ('$(claim 2)', '$publisher', '$old_committed')"; do
  out=$(run -c "$statement" 2>&1) && fail "the owner rewrote a receipt's transaction: $statement"
  [[ $out == *'nntune_publication_receipts_v1_app_xid_check'* ]] || fail "the owner's $statement: $out"
done
echo "least privilege: request fulfilment may only add a receipt, without its transaction, and read them; the writer's login and the API login only read; even the owner cannot keep a row's transaction through an edit"

# ---- Atomic publication: the receipt commits or aborts with the rows it publishes.
committed=$(publish 3 "$(claim 3)" COMMIT)
[[ $(status "$committed") == committed && $(left 3 "$(claim 3)") == "1 1 $publisher $committed" ]] ||
  fail "a committed publication left $(left 3 "$(claim 3)") at $(status "$committed")"
nested=$(as "$writer" -f - <<SQL
BEGIN;
SELECT pg_current_xact_id() AS top \gset
SAVEPOINT receipt;
INSERT INTO $table (claim, publisher) VALUES ('$(claim 4)', '$publisher');
RELEASE receipt;
COMMIT;
SELECT CASE WHEN app_xid = :'top'::xid8 THEN 'top' ELSE app_xid::text END FROM $table WHERE claim = '$(claim 4)';
SQL
)
[[ $nested == top ]] || fail "a receipt in a savepoint recorded $nested, not the top-level transaction"
aborted=$(publish 5 "$(claim 5)" ROLLBACK)
[[ $(status "$aborted") == aborted && $(left 5 "$(claim 5)") == '0 0 none' ]] ||
  fail "a rolled-back publication left $(left 5 "$(claim 5)") at $(status "$aborted")"
out=$(publish 6 "$(claim 6)" COMMIT "${publisher^^}" 2>&1) && fail "a malformed publisher was accepted: $out"
[[ $out == *'ERROR:  23514:'* && $(left 6 "$(claim 6)") == '0 0 none' ]] || fail "a refused receipt left $(left 6 "$(claim 6)"): $out"
out=$(publish 7 "$(claim 7)" 'SELECT pg_terminate_backend(pg_backend_pid())' 2>&1) && fail "a lost publisher committed: $out"
lost=${out%%$'\n'*}
[[ $(status "$lost") == aborted && $(left 7 "$(claim 7)") == '0 0 none' ]] ||
  fail "a lost publisher left $(left 7 "$(claim 7)") at $(status "$lost")"
echo "atomic: a commit ($committed) leaves its job, its track and the claim's receipt at its own transaction; a savepoint records the top-level transaction; a rollback ($aborted), a refused receipt and a lost publisher ($lost) leave nothing"

# ---- The writer's check against real receipts.
first=$(run -c "SELECT app_xid FROM $table WHERE claim = '$(claim 1)'")
third=$(run -c "SELECT app_xid FROM $table WHERE claim = '$(claim 3)'")
expect_check 0 'an exact receipt' "$db" "$(claim 1):$publisher:$first"
expect_check 0 'a rolled-back publication' "$db" "$(claim 5):$publisher:$aborted"
expect_check 0 'a lost publisher' "$db" "$(claim 7):$publisher:$lost"
expect_check 0 'an earlier aborted claim' "$db" "$(claim 91):$publisher:$old_aborted"
expect_check 2 'an earlier committed claim' "$db" "$(claim 90):$publisher:$old_committed"
expect_check 2 'a batch with an earlier committed claim' "$db" "$(claim 1):$publisher:$first" "$(claim 90):$publisher:$old_committed"
expect_check 2 "a claim bound to another claim's transaction" "$db" "$(claim 8):$publisher:$third"
expect_check 2 "another publisher's receipt" "$db" "$(claim 1):$other:$first"
publication 9 "$(claim 9)" 'SELECT pg_sleep(2); COMMIT' | as "$writer" -f - >"$work/running.out" &
for _ in $(seq 50); do [[ -s $work/running.out ]] && break; sleep 0.1; done
running=$(head -n1 "$work/running.out")
expect_check 1 'a publication still running' "$db" "$(claim 9):$publisher:$running"
wait
expect_check 0 'the same publication once committed' "$db" "$(claim 9):$publisher:$running"
echo "writer: retires exact receipts and aborted claims nothing names, waits for a running publication, and refuses an earlier committed claim, a reused transaction and another publisher's receipt"

# ---- Replay and conflicting receipts.
before=$(receipt_rows)
out=$(publish 10 "$(claim 1)" COMMIT 2>&1) && fail "a replayed claim published again: $out"
[[ $out == *'ERROR:  23505:'* && $(left 10) == '0 0 none' ]] || fail "a replayed claim left $(left 10): $out"
out=$(publish 11 "$(claim 1)" COMMIT "$other" 2>&1) && fail "a claim was receipted for another publisher: $out"
[[ $out == *'ERROR:  23505:'* && $(left 11) == '0 0 none' && $(receipt_rows) == "$before" ]] ||
  fail "another publisher's replay left $(left 11): $out"
for first_end in COMMIT ROLLBACK; do
  n=$([[ $first_end == COMMIT ]] && echo 12 || echo 14)
  publication "$n" "$(claim "$n")" "SELECT pg_sleep(1); $first_end" | as "$writer" -f - >"$work/first.out" &
  for _ in $(seq 50); do [[ -s $work/first.out ]] && break; sleep 0.1; done
  start=$(date +%s%N)
  if out=$(publish $((n + 1)) "$(claim "$n")" COMMIT 2>&1); then second=committed; else second=refused; fi
  waited=$(ms "$start")
  wait
  winner=$(head -n1 "$work/first.out")
  if [[ $first_end == COMMIT ]]; then
    [[ $second == refused && $out == *'ERROR:  23505:'* && $(left $((n + 1))) == '0 0 none' &&
       $(left "$n" "$(claim "$n")") == "1 1 $publisher $winner" ]] || fail "concurrent receipts after a commit: $second $out"
  else
    winner=${out%%$'\n'*}
    [[ $second == committed && $(left "$n") == '0 0 none' &&
       $(left $((n + 1)) "$(claim "$n")") == "1 1 $publisher $winner" ]] || fail "concurrent receipts after a rollback: $second $out"
  fi
  ((waited >= 500)) || fail "the competing receipt did not wait for the first ($waited ms)"
  echo "conflict: a competing receipt for the same claim waited $waited ms, then was $second after the first's $first_end"
done
echo 'replay: the same claim, for either publisher, fails 23505 and publishes nothing; every receipt is unchanged'

# ---- Logical export and restore: the check refuses every receipt it would reload.
pg_dump -Fc -f "$work/app.dump" "$url"
admin -c 'CREATE DATABASE receipts_restored' -c 'CREATE DATABASE receipts_strict' >/dev/null
code=0
pg_restore -d "$(db_url receipts_restored)" "$work/app.dump" 2>"$work/restore.err" || code=$?
[[ $code == 1 && $(grep -c 'pg_restore: error:' "$work/restore.err") == 1 ]] || fail "restore: exit $code: $(cat "$work/restore.err")"
grep -q 'COPY failed for table "nntune_publication_receipts_v1".*nntune_publication_receipts_v1_app_xid_check' "$work/restore.err" ||
  fail "restore: $(cat "$work/restore.err")"
[[ $(psql "$(db_url receipts_restored)" -X -At -c "SELECT count(*) FROM $table") == 0 &&
   $(fingerprint receipts_restored) == "$(fingerprint)" ]] || fail 'restore: the other rows did not restore unchanged'
expect_check 2 'an exact receipt after a logical restore' receipts_restored "$(claim 1):$publisher:$first"
code=0
pg_restore --single-transaction --exit-on-error -d "$(db_url receipts_strict)" "$work/app.dump" 2>/dev/null || code=$?
[[ $code == 1 && $(psql "$(db_url receipts_strict)" -X -At -c "SELECT to_regclass('public.tracks') IS NULL") == t ]] ||
  fail "a single-transaction restore kept something (exit $code)"
admin -c 'DROP DATABASE receipts_restored WITH (FORCE)' -c 'DROP DATABASE receipts_strict WITH (FORCE)' >/dev/null
echo "logical restore: an ordinary restore exits 1 and reloads every row but the receipts, so the writer refuses claim 1; a single-transaction restore stops and keeps nothing"

# ---- Rollback with receipts and earlier claims, then reapply.
state=$(fingerprint)
before=$(receipt_rows)
start=$(date +%s%N)
run -f "$rollback" >/dev/null
echo "rollback: withdrew request fulfilment's receipt grant in $(ms "$start") ms"
[[ $(receipt_grants) == "$app:SELECT $reader:SELECT" && $(fingerprint) == "$state" && $(receipt_rows) == "$before" ]] ||
  fail "the rollback changed a row or kept a grant: $(receipt_grants)"
out=$(publish 20 "$(claim 20)" COMMIT 2>&1) && fail "a receipt was written after the rollback: $out"
[[ $out == *'ERROR:  42501:'* && $(left 20 "$(claim 20)") == '0 0 none' ]] || fail "after rollback: $out"
old=$(publish 21 '' COMMIT)
[[ $(left 21) == '1 1 none' ]] || fail 'after rollback the earlier publication did not commit'
expect_check 0 'an exact receipt after the rollback' "$db" "$(claim 1):$publisher:$first"
expect_check 2 'an earlier committed claim after the rollback' "$db" "$(claim 90):$publisher:$old_committed"
echo "rollback: every receipt and row stays; a publication that writes a receipt is refused whole; one that writes none commits ($old), and the writer still refuses its claim"
start=$(date +%s%N)
run -f "$receipts" >/dev/null
out=$(deploy 2>&1) || fail "grants on reapply: $out"
echo "reapply: the migration and the deploy's grants applied again in $(ms "$start") ms"
[[ $(receipt_rows) == "$before" && $(receipt_grants) == "$shipped $reader:SELECT" ]] ||
  fail "the reapply changed a receipt or its grants: $(receipt_grants)"
xid=$(publish 22 "$(claim 22)" COMMIT)
expect_check 0 'a publication after reapply' "$db" "$(claim 22):$publisher:$xid" "$(claim 1):$publisher:$first"
expect_check 2 'an earlier committed claim after reapply' "$db" "$(claim 90):$publisher:$old_committed"
expect_check 2 'a claim committed during the rollback' "$db" "$(claim 21):$publisher:$old"
[[ $(run -c "SELECT count(*) FROM public.storage_validated_digest_references
  WHERE substr(reference_id::text, 15, 1) = '8'") == "$staged" ]] || fail 'the staged reference did not survive'
echo "reapply: every earlier receipt unchanged; a new publication writes its own; earlier claims without receipts stay refused; the staged reference stays"
echo 'publication receipts proof: passed'
