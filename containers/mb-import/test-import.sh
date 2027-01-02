#!/usr/bin/env bash
set -euo pipefail

: "${DATABASE_URL:?set DATABASE_URL to a scratch database (never staging/prod)}"
[[ "${ALLOW_TEST_TRUNCATE:-}" == "1" ]] || {
  echo "test-import: refusing without ALLOW_TEST_TRUNCATE=1 (this test truncates mirror tables)" >&2
  exit 2
}
command -v psql >/dev/null || { echo "test-import: psql not on PATH" >&2; exit 2; }
command -v python3 >/dev/null || { echo "test-import: python3 not on PATH" >&2; exit 2; }

SELF_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
VALIDATE_BIN="${MB_VALIDATE_BIN:-mb-validate}"
if [[ "$VALIDATE_BIN" == */* ]]; then
  [[ -x "$VALIDATE_BIN" ]] || { echo "test-import: mb-validate not executable at $VALIDATE_BIN" >&2; exit 2; }
else
  command -v "$VALIDATE_BIN" >/dev/null || { echo "test-import: mb-validate not on PATH (set MB_VALIDATE_BIN)" >&2; exit 2; }
fi
export MB_VALIDATE_BIN="$VALIDATE_BIN"
export MB_IMPORT_CHUNK_LINES=25

SCRATCH_DB=nntune_mb_import_scratch
dsn_re="^host=(localhost|127\\.0\\.0\\.1|::1) port=[0-9]+ user=[a-z_]+ dbname=$SCRATCH_DB\$"
[[ "$DATABASE_URL" =~ $dsn_re ]] || { echo "test-import: refusing non-disposable DATABASE_URL" >&2; exit 2; }
for name in "${!PG@}"; do unset "$name"; done
GUARD="DO \$\$ BEGIN IF current_database() <> '$SCRATCH_DB' THEN RAISE EXCEPTION 'not the scratch database'; END IF; END \$\$;"
db() { psql "$DATABASE_URL" -q -v ON_ERROR_STOP=1 -tAX -c "$GUARD" "$@"; }
db_show() { psql "$DATABASE_URL" -qX -v ON_ERROR_STOP=1 -c "$GUARD" "$@"; }
dump_id() { sha256sum "$1" | cut -d ' ' -f 1; }
cursor() { db -c "SELECT lines_done FROM mb_import_cursor WHERE table_name='$1' AND dump_id='$(dump_id "$2")';"; }

fail=0
check() {
  local desc="$1" want="$2" got="$3"
  if [[ "$got" == "$want" ]]; then
    echo "ok: $desc ($got)"
  else
    echo "FAIL: $desc (want $want, got $got)" >&2
    fail=1
  fi
}

# The shipped image runs only this mounted test script. Model the offline
# coordinator in the guarded scratch database, never in the importer.
db -c "CREATE TABLE public.nntune_placement_gate_v1 (
    singleton boolean PRIMARY KEY CHECK (singleton), installed boolean NOT NULL,
    offline boolean NOT NULL, in_flight bigint NOT NULL CHECK (in_flight >= 0),
    writer uuid, operation text, CHECK ((writer IS NULL) = (operation IS NULL))
);
INSERT INTO public.nntune_placement_gate_v1 VALUES (true, true, true, 0);
CREATE TABLE public.nntune_placement_claims_v1 (
    claim uuid PRIMARY KEY, publisher text NOT NULL, app_xid xid8,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(), retired_at timestamptz
);
-- The offline loader test has no publisher and cannot attest to any transaction.
CREATE FUNCTION public.nntune_placement_ready_v2(uuid,text[],xid8[]) RETURNS boolean
    LANGUAGE sql RETURN false;
CREATE FUNCTION public.nntune_placement_disconnect_v2(uuid) RETURNS void
    LANGUAGE sql RETURN NULL::void;" >/dev/null

reset_db() {
  db -c "UPDATE public.nntune_placement_gate_v1 SET writer=NULL, operation=NULL, offline=true" >/dev/null
  db -c "TRUNCATE mb_release_barcode, mb_recording_display_title, mb_recording_credit, mb_recording_artist, mb_recording_redirect, mb_artist_redirect, mb_track, mb_recording_isrc, mb_recording_music_video, mb_recording_url, mb_artist_url, mb_recording, mb_release, mb_url, mb_release_group, mb_artist, mb_import_dlq;" \
     -c "UPDATE mb_import_cursor SET lines_done = 0;" \
     -c "UPDATE mb_import_state SET last_packet = 0, last_applied_at = NULL, lag_seconds = NULL;" >/dev/null
}

FIX="$SELF_DIR/.test-fixtures"
rm -rf "$FIX"
mkdir -p "$FIX"
python3 - "$FIX" <<'EOF'
import sys, uuid
d = sys.argv[1]
def eid(n): return str(uuid.UUID(int=n))
N_ART, N_GRP, N_REL, N_REC, N_URL = 120, 30, 60, 60, 10
with open(f'{d}/mbdump-artist.tsv', 'w') as f:
    for i in range(1, N_ART + 1):
        if i == 2:
            f.write(f'{eid(i)}\tÉcho\\tLine\\nBack\\\\slash\t\\\\N\t\\N\t\\x55\\x53\t2024-05-01T12:00:00Z\n')
        else:
            f.write(f'{eid(i)}\tBand {i}\t{i}, Band\tGroup\tUS\t2024-05-01T12:00:00Z\n')
    f.write('not-a-uuid\tBad\tBad\tGroup\tUS\t2024-05-01T12:00:00Z\n')
    f.write(f'{eid(9001)}\tBad TS\tBad TS\tGroup\tUS\tnot-a-date\n')
    f.write(f'{eid(9002)}\tShort\n')
with open(f'{d}/mbdump-release_group.tsv', 'w') as f:
    for i in range(1, N_GRP + 1):
        f.write(f'{eid(400000+i)}\tGroup {i}\t{eid((i % N_ART) + 1)}\tAlbum\t2024-05-02T00:00:00Z\n')
    f.write('not-a-group\tBad\t\\N\tAlbum\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-release.tsv', 'w') as f:
    for i in range(1, N_REL + 1):
        f.write(f'{eid(100000+i)}\t{eid((i % N_ART) + 1)}\tAlbum {i}\tAlbum\t2024\t\\N\t{eid(400000 + (i % N_GRP) + 1)}\t2024-05-02T00:00:00Z\n')
    f.write('also-bad\t\\N\tBad\tAlbum\t2024\t\\N\t\\N\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording.tsv', 'w') as f:
    for i in range(1, N_REC + 1):
        f.write(f'{eid(200000+i)}\t{eid(100000 + (i % N_REL) + 1)}\tTrack {i}\t{(i % 12) + 1}\t180000\t2024-05-03T00:00:00Z\n')
with open(f'{d}/mbdump-track.tsv', 'w') as f:
    for i in range(1, N_REC + 1):
        f.write(f'{eid(100000 + (i % N_REL) + 1)}\t{eid(200000+i)}\t1\t{(i % 12) + 1}\t\\N\t2024-05-03T00:00:00Z\n')
    f.write(f'{eid(100001)}\t{eid(200001)}\t2\t1\tLive take\t2024-05-03T00:00:00Z\n')
with open(f'{d}/mbdump-url.tsv', 'w') as f:
    for i in range(1, N_URL + 1):
        f.write(f'{eid(500000+i)}\thttps://example.test/u{i}\t2024-05-02T00:00:00Z\n')
    f.write(f'{eid(599999)}\tBad URL\tnot-a-date\n')
with open(f'{d}/mbdump-artist_url.tsv', 'w') as f:
    for i in range(1, N_ART + 1):
        f.write(f'{eid(i)}\t{eid(500000 + (i % N_URL) + 1)}\tyoutube\t2024-05-02T00:00:00Z\n')
    f.write(f'not-an-artist\t{eid(500001)}\tyoutube\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording_url.tsv', 'w') as f:
    for i in range(1, N_REC + 1):
        video = 'true' if i % 2 == 0 else 'false'
        f.write(f'{eid(200000+i)}\t{eid(500000 + (i % N_URL) + 1)}\tfree streaming\t{video}\t2024-05-02T00:00:00Z\n')
    f.write(f'{eid(200001)}\t{eid(500001)}\tfree streaming\tyes\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording_music_video.tsv', 'w') as f:
    for i in range(1, N_REC // 2 + 1):
        f.write(f'{eid(200000+i)}\t{eid(200000 + N_REC // 2 + i)}\t2024-05-02T00:00:00Z\n')
    f.write(f'{eid(200001)}\tShort\n')
with open(f'{d}/mbdump-recording_isrc.tsv', 'w') as f:
    for i in range(1, N_REC + 1):
        f.write(f'{eid(200000+i)}\tusabc{i:07d}\t2024-05-02T00:00:00Z\n')
    f.write(f'{eid(200001)}\tBOGUS\t2024-05-02T00:00:00Z\n')
EOF

echo "--- target: $(db -c "SELECT current_database() || chr(47) || current_user || '@' || coalesce(inet_server_addr()::text, 'socket');")"

echo "=== 1. full import: counts, cursor, DLQ ==="
reset_db
db -c "UPDATE public.nntune_placement_gate_v1 SET offline=false"
if bash "$SELF_DIR/import.sh" "$FIX" >/dev/null 2>&1; then
  echo "FAIL: import into a serving catalogue" >&2
  exit 1
fi
check "online target refused before cursors" "0" "$(db -c 'SELECT count(*) FROM mb_import_cursor;')"
db -c "UPDATE public.nntune_placement_gate_v1 SET offline=true"
bash "$SELF_DIR/import.sh" "$FIX" >/dev/null
check "artists loaded" "120" "$(db -c 'SELECT count(*) FROM mb_artist;')"
check "artist COPY name bytes" "c38963686f094c696e650a4261636b5c736c617368" \
  "$(db -c "SELECT encode(convert_to(name, 'UTF8'), 'hex') FROM mb_artist WHERE mbid='00000000-0000-0000-0000-000000000002';")"
check "artist COPY literal backslash-N" "5c4e" \
  "$(db -c "SELECT encode(convert_to(sort_name, 'UTF8'), 'hex') FROM mb_artist WHERE mbid='00000000-0000-0000-0000-000000000002';")"
check "artist COPY null type" "t" \
  "$(db -c "SELECT type IS NULL FROM mb_artist WHERE mbid='00000000-0000-0000-0000-000000000002';")"
check "artist COPY escaped country" "US" \
  "$(db -c "SELECT country FROM mb_artist WHERE mbid='00000000-0000-0000-0000-000000000002';")"
check "release groups loaded" "30" "$(db -c 'SELECT count(*) FROM mb_release_group;')"
check "releases loaded" "60" "$(db -c 'SELECT count(*) FROM mb_release;')"
check "releases carry group" "60" "$(db -c 'SELECT count(*) FROM mb_release WHERE release_group_mbid IS NOT NULL;')"
check "recordings loaded" "60" "$(db -c 'SELECT count(*) FROM mb_recording;')"
check "tracks loaded" "61" "$(db -c 'SELECT count(*) FROM mb_track;')"
check "urls loaded" "10" "$(db -c 'SELECT count(*) FROM mb_url;')"
check "artist urls loaded" "120" "$(db -c 'SELECT count(*) FROM mb_artist_url;')"
check "recording urls loaded" "60" "$(db -c 'SELECT count(*) FROM mb_recording_url;')"
check "music videos loaded" "30" "$(db -c 'SELECT count(*) FROM mb_recording_music_video;')"
check "isrcs loaded" "60" "$(db -c 'SELECT count(*) FROM mb_recording_isrc;')"
check "isrcs stored uppercase" "USABC0000001" "$(db -c "SELECT isrc FROM mb_recording_isrc WHERE recording_mbid='$(python3 -c 'import uuid; print(uuid.UUID(int=200001))')';")"
check "shared recording keeps both memberships" "2" \
  "$(db -c "SELECT count(*) FROM mb_track WHERE recording_mbid='$(python3 -c 'import uuid; print(uuid.UUID(int=200001))')';")"
check "artist cursor" "123" "$(cursor artist "$FIX/mbdump-artist.tsv")"
check "release group cursor" "31" "$(cursor release_group "$FIX/mbdump-release_group.tsv")"
check "release cursor" "61" "$(cursor release "$FIX/mbdump-release.tsv")"
check "recording cursor" "60" "$(cursor recording "$FIX/mbdump-recording.tsv")"
check "track cursor" "61" "$(cursor track "$FIX/mbdump-track.tsv")"
check "track title stored only where given" "1|Live take" "$(db -c 'SELECT count(title) || chr(124) || max(title) FROM mb_track;')"
check "url cursor" "11" "$(cursor url "$FIX/mbdump-url.tsv")"
check "artist url cursor" "121" "$(cursor artist_url "$FIX/mbdump-artist_url.tsv")"
check "recording url cursor" "61" "$(cursor recording_url "$FIX/mbdump-recording_url.tsv")"
check "music video cursor" "31" "$(cursor recording_music_video "$FIX/mbdump-recording_music_video.tsv")"
check "isrc cursor" "61" "$(cursor recording_isrc "$FIX/mbdump-recording_isrc.tsv")"
check "dlq rows" "10" "$(db -c 'SELECT count(*) FROM mb_import_dlq;')"
check "dlq reasons" "bad_uuid,bad_timestamp,column_count,bad_uuid,bad_isrc,column_count,bad_bool,bad_uuid,bad_uuid,bad_timestamp" \
  "$(db -c "SELECT string_agg(reason, ',' ORDER BY table_name, line_no) FROM mb_import_dlq;")"
check "dlq line_nos" "121,122,123,121,61,31,61,61,31,11" \
  "$(db -c "SELECT string_agg(line_no::text, ',' ORDER BY table_name, line_no) FROM mb_import_dlq;")"
check "dlq raw round-trips raw key" "not-a-uuid" \
  "$(db -c "SELECT split_part(raw_line, chr(9), 1) FROM mb_import_dlq WHERE reason='bad_uuid' AND table_name='artist';")"
check "artist dupes" "0" "$(db -c 'SELECT count(*) FROM (SELECT mbid FROM mb_artist GROUP BY mbid HAVING count(*)>1) d;')"
check "artist url triples unique" "0" "$(db -c 'SELECT count(*) FROM (SELECT artist_mbid, url_mbid, link_name FROM mb_artist_url GROUP BY 1, 2, 3 HAVING count(*)>1) d;')"
check "isrc pairs unique" "0" "$(db -c 'SELECT count(*) FROM (SELECT recording_mbid, isrc FROM mb_recording_isrc GROUP BY 1, 2 HAVING count(*)>1) d;')"
check "artist line range" "1|120|120" \
  "$(db -c 'SELECT min(line_no) || CHR(124) || max(line_no) || CHR(124) || count(*) FROM mb_artist;')"
check "operator DLQ query works" "1" \
  "$(db -c "SELECT count(*) FROM mb_import_dlq WHERE table_name='artist' AND reason='bad_uuid';")"

echo "=== 2. rerun over same dump: zero dupes, zero movement ==="
before="$(db -c 'SELECT (SELECT count(*) FROM mb_artist), (SELECT count(*) FROM mb_release_group), (SELECT count(*) FROM mb_release), (SELECT count(*) FROM mb_recording), (SELECT count(*) FROM mb_track), (SELECT count(*) FROM mb_url), (SELECT count(*) FROM mb_artist_url), (SELECT count(*) FROM mb_recording_url), (SELECT count(*) FROM mb_recording_music_video), (SELECT count(*) FROM mb_recording_isrc), (SELECT count(*) FROM mb_import_dlq), (SELECT sum(lines_done) FROM mb_import_cursor);')"
bash "$SELF_DIR/import.sh" "$FIX" >/dev/null
after="$(db -c 'SELECT (SELECT count(*) FROM mb_artist), (SELECT count(*) FROM mb_release_group), (SELECT count(*) FROM mb_release), (SELECT count(*) FROM mb_recording), (SELECT count(*) FROM mb_track), (SELECT count(*) FROM mb_url), (SELECT count(*) FROM mb_artist_url), (SELECT count(*) FROM mb_recording_url), (SELECT count(*) FROM mb_recording_music_video), (SELECT count(*) FROM mb_recording_isrc), (SELECT count(*) FROM mb_import_dlq), (SELECT sum(lines_done) FROM mb_import_cursor);')"
check "rerun changes nothing" "$before" "$after"

echo "=== 3. same-sized newer dump upserts rows and isolates cursor/DLQ ==="
NEWER="$FIX-newer"
rm -rf "$NEWER"
cp -R "$FIX" "$NEWER"
python3 - "$NEWER/mbdump-artist.tsv" <<'EOF'
import sys
from pathlib import Path
p = Path(sys.argv[1])
lines = p.read_text().splitlines()
fields = lines[0].split('\t')
fields[1] = 'Band 9'
fields[5] = '2025-05-01T12:00:00Z'
lines[0] = '\t'.join(fields)
p.write_text('\n'.join(lines) + '\n')
EOF
[[ "$(wc -c <"$FIX/mbdump-artist.tsv")" == "$(wc -c <"$NEWER/mbdump-artist.tsv")" ]]
bash "$SELF_DIR/import.sh" "$NEWER" >/dev/null
check "new dump updates existing artist" "Band 9|2025-05-01 12:00:00+00"   "$(db -c "SELECT name || '|' || updated_at FROM mb_artist WHERE mbid='00000000-0000-0000-0000-000000000001';")"
check "new dump preserves table row counts" "120|30|60|60|61|10|120|60|30|60"   "$(db -c 'SELECT (SELECT count(*) FROM mb_artist) || chr(124) || (SELECT count(*) FROM mb_release_group) || chr(124) || (SELECT count(*) FROM mb_release) || chr(124) || (SELECT count(*) FROM mb_recording) || chr(124) || (SELECT count(*) FROM mb_track) || chr(124) || (SELECT count(*) FROM mb_url) || chr(124) || (SELECT count(*) FROM mb_artist_url) || chr(124) || (SELECT count(*) FROM mb_recording_url) || chr(124) || (SELECT count(*) FROM mb_recording_music_video) || chr(124) || (SELECT count(*) FROM mb_recording_isrc);')"
check "new dump starts an independent cursor" "123" "$(cursor artist "$NEWER/mbdump-artist.tsv")"
check "DLQ retains poison from both dumps" "13" "$(db -c 'SELECT count(*) FROM mb_import_dlq;')"
check "same line poison is keyed by dump" "2" \
  "$(db -c "SELECT count(DISTINCT dump_id) FROM mb_import_dlq WHERE table_name='artist' AND line_no=121;")"

echo "=== 4. kill -9 mid-import resumes from cursor ==="
reset_db
# Own process group (`set -m`): the kill below must take the in-flight psql
# chunk transaction with the bash. Killing only the bash orphans the psql
# child; if it commits after the resume run reads the cursor, the resume's
# conditional cursor UPDATE matches nothing and the suite fails spuriously.
# Monitor mode puts this background job in its own group (pgid == $!, set at
# fork and kept after `set +m`), so the group kill below is deterministic —
# unlike setsid, which forks (and strands $! on a dead parent) whenever the
# parent shell already gave the job its own group.
set -m
bash "$SELF_DIR/import.sh" "$FIX" >/dev/null 2>&1 &
imp=$!
set +m
killed_at=""
for _ in $(seq 1 1200); do
  sleep 0.05
  cur="$(cursor artist "$FIX/mbdump-artist.tsv")"
  if [[ "$cur" =~ ^[0-9]+$ ]] && (( 10#$cur >= 25 )); then
    killed_at="$cur"
    break
  fi
done
if [[ -z "$killed_at" ]]; then
  echo "FAIL: import never reached line 25 (cannot test kill-resume)" >&2
  kill -- "-$imp" 2>/dev/null || true
  wait "$imp" 2>/dev/null || true
  fail=1
elif ! kill -0 "$imp" 2>/dev/null; then
  echo "FAIL: importer already exited before kill -9 (cursor=$killed_at); resume untested" >&2
  wait "$imp" 2>/dev/null || true
  fail=1
else
  rel_at="$(cursor release "$FIX/mbdump-release.tsv")"
  rec_at="$(cursor recording "$FIX/mbdump-recording.tsv")"
  trk_at="$(cursor track "$FIX/mbdump-track.tsv")"
  rg_at="$(cursor release_group "$FIX/mbdump-release_group.tsv")"
  url_at="$(cursor url "$FIX/mbdump-url.tsv")"
  aurl_at="$(cursor artist_url "$FIX/mbdump-artist_url.tsv")"
  rurl_at="$(cursor recording_url "$FIX/mbdump-recording_url.tsv")"
  mv_at="$(cursor recording_music_video "$FIX/mbdump-recording_music_video.tsv")"
  isrc_at="$(cursor recording_isrc "$FIX/mbdump-recording_isrc.tsv")"
  if [[ "$killed_at" == "123" && "$rel_at" == "61" && "$rec_at" == "60" && "$trk_at" == "61" && "$rg_at" == "31" && "$url_at" == "11" && "$aurl_at" == "121" && "$rurl_at" == "61" && "$mv_at" == "31" && "$isrc_at" == "61" ]]; then
    echo "FAIL: import completed before kill -9 (nothing to resume)" >&2
    kill -- "-$imp" 2>/dev/null || true
    wait "$imp" 2>/dev/null || true
    fail=1
  else
    kill -9 -- "-$imp" 2>/dev/null
    kstatus=0
    wait "$imp" 2>/dev/null || kstatus=$?
    if (( kstatus == 0 )); then
      echo "FAIL: importer exited 0 before kill -9 landed; resume untested" >&2
      fail=1
    else
      echo "killed mid-flight at cursor artist=$killed_at release=$rel_at recording=$rec_at track=$trk_at (signal, wait=$kstatus); resuming"
      partial="$(db -c 'SELECT (SELECT count(*) FROM mb_artist), (SELECT count(*) FROM mb_release), (SELECT count(*) FROM mb_recording), (SELECT count(*) FROM mb_track), (SELECT count(*) FROM mb_release_group), (SELECT count(*) FROM mb_url), (SELECT count(*) FROM mb_artist_url), (SELECT count(*) FROM mb_recording_url), (SELECT count(*) FROM mb_recording_music_video), (SELECT count(*) FROM mb_recording_isrc);')"
      if [[ "$partial" == "120|60|60|61|30|10|120|60|30|60" ]]; then
        echo "FAIL: kill left nothing to resume ($partial already fully loaded)" >&2
        fail=1
      else
        bash "$SELF_DIR/import.sh" "$FIX" >/dev/null
        check "resume: artists" "120" "$(db -c 'SELECT count(*) FROM mb_artist;')"
        check "resume: releases" "60" "$(db -c 'SELECT count(*) FROM mb_release;')"
        check "resume: recordings" "60" "$(db -c 'SELECT count(*) FROM mb_recording;')"
        check "resume: tracks" "61" "$(db -c 'SELECT count(*) FROM mb_track;')"
        check "resume: release groups" "30" "$(db -c 'SELECT count(*) FROM mb_release_group;')"
        check "resume: urls" "10" "$(db -c 'SELECT count(*) FROM mb_url;')"
        check "resume: artist urls" "120" "$(db -c 'SELECT count(*) FROM mb_artist_url;')"
        check "resume: recording urls" "60" "$(db -c 'SELECT count(*) FROM mb_recording_url;')"
        check "resume: music videos" "30" "$(db -c 'SELECT count(*) FROM mb_recording_music_video;')"
        check "resume: isrcs" "60" "$(db -c 'SELECT count(*) FROM mb_recording_isrc;')"
        check "resume: dlq" "10" "$(db -c 'SELECT count(*) FROM mb_import_dlq;')"
        check "resume: artist dupes" "0" "$(db -c 'SELECT count(*) FROM (SELECT mbid FROM mb_artist GROUP BY mbid HAVING count(*)>1) d;')"
        check "resume: release dupes" "0" "$(db -c 'SELECT count(*) FROM (SELECT mbid FROM mb_release GROUP BY mbid HAVING count(*)>1) d;')"
        check "resume: recording dupes" "0" "$(db -c 'SELECT count(*) FROM (SELECT mbid FROM mb_recording GROUP BY mbid HAVING count(*)>1) d;')"
        check "resume: artist cursor" "123" "$(cursor artist "$FIX/mbdump-artist.tsv")"
      fi
    fi
  fi
fi

echo "=== 5. duplicate MBID anywhere in one dump is refused, an uppercase alias included ==="
DUPE="$FIX-dupe"
for alias in exact upper; do
  reset_db
  rm -rf "$DUPE"
  mkdir -p "$DUPE"
  cp "$FIX/mbdump-release_group.tsv" "$FIX/mbdump-release.tsv" "$FIX/mbdump-recording.tsv" "$FIX/mbdump-track.tsv" "$FIX/mbdump-url.tsv" "$FIX/mbdump-artist_url.tsv" "$FIX/mbdump-recording_url.tsv" "$FIX/mbdump-recording_music_video.tsv" "$FIX/mbdump-recording_isrc.tsv" "$DUPE/"
  python3 - "$DUPE" "$alias" <<'EOF'
import sys, uuid
d, alias = sys.argv[1], sys.argv[2]
def eid(n): return str(uuid.UUID(int=n))
with open(f'{d}/mbdump-artist.tsv', 'w') as f:
    for i in range(1, 31):
        m = eid(i)
        if i == 30:
            m = eid(10).upper() if alias == 'upper' else eid(10)
        f.write(f'{m}\tBand {i}\t{i}, Band\tGroup\tUS\t2024-05-01T12:00:00Z\n')
EOF
  if MB_IMPORT_CHUNK_LINES=10 bash "$SELF_DIR/import.sh" "$DUPE" >/dev/null 2>&1; then
    echo "FAIL: $alias dupe dump imported without error" >&2
    fail=1
  else
    echo "ok: $alias dupe dump refused"
  fi
  check "$alias dupe: cursor remains at zero" "0" "$(cursor artist "$DUPE/mbdump-artist.tsv")"
  check "$alias dupe: no rows loaded" "0" "$(db -c 'SELECT count(*) FROM mb_artist;')"
done

echo "=== 6. cursor ahead of dump is refused ==="
reset_db
bash "$SELF_DIR/import.sh" "$FIX" >/dev/null
db -c "UPDATE mb_import_cursor SET lines_done = 9999 WHERE table_name='artist' AND dump_id='$(dump_id "$FIX/mbdump-artist.tsv")';" >/dev/null
if bash "$SELF_DIR/import.sh" "$FIX" >/dev/null 2>&1; then
  echo "FAIL: shrunken dump imported without error" >&2
  fail=1
else
  echo "ok: shrunken dump refused"
fi
db -c "UPDATE mb_import_cursor SET lines_done = 123 WHERE table_name='artist' AND dump_id='$(dump_id "$FIX/mbdump-artist.tsv")';" >/dev/null

bash "$SELF_DIR/import.sh" "$FIX" >/dev/null
echo "=== 7. DUMP_SEQ seeds forward only ==="
db -c "UPDATE mb_import_state SET last_packet = 0;" >/dev/null
DUMP_SEQ=7 bash "$SELF_DIR/import.sh" "$FIX" >/dev/null
check "seed advances" "7" "$(db -c 'SELECT last_packet FROM mb_import_state WHERE id = 1;')"
DUMP_SEQ=5 bash "$SELF_DIR/import.sh" "$FIX" >/dev/null
check "older seed never rewinds" "7" "$(db -c 'SELECT last_packet FROM mb_import_state WHERE id = 1;')"

echo "=== 8. FK orphans land in DLQ, chunk still commits ==="
reset_db
FKDIR="$FIX-fk"
rm -rf "$FKDIR"
mkdir -p "$FKDIR"
python3 - "$FKDIR" <<'EOF'
import sys, uuid
d = sys.argv[1]
def eid(n): return str(uuid.UUID(int=n))
with open(f'{d}/mbdump-artist.tsv', 'w') as f:
    f.write(f'{eid(1)}\tBand 1\t1, Band\tGroup\tUS\t2024-05-01T12:00:00Z\n')
    f.write('not-a-uuid\tBad\tBad\tGroup\tUS\t2024-05-01T12:00:00Z\n')
with open(f'{d}/mbdump-release_group.tsv', 'w') as f:
    f.write(f'{eid(400001)}\tGood Group\t{eid(1)}\tAlbum\t2024-05-02T00:00:00Z\n')
    f.write(f'{eid(400002)}\tOrphan Group\t{eid(434343)}\tAlbum\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-release.tsv', 'w') as f:
    f.write(f'{eid(100001)}\t{eid(1)}\tGood Album\tAlbum\t2024\t\\N\t{eid(400001)}\t2024-05-02T00:00:00Z\n')
    f.write(f'{eid(100002)}\t{eid(424242)}\tOrphan Album\tAlbum\t2024\t\\N\t{eid(400001)}\t2024-05-02T00:00:00Z\n')
    f.write(f'{eid(100003)}\t{eid(1)}\tSecond Album\tEP\t2023\t\\N\t{eid(400001)}\t2024-05-02T00:00:00Z\n')
    f.write(f'{eid(100004)}\t{eid(1)}\tGroup Orphan Album\tAlbum\t2024\t\\N\t{eid(434343)}\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording.tsv', 'w') as f:
    f.write(f'{eid(200001)}\t{eid(100001)}\tGood Track\t1\t180000\t2024-05-03T00:00:00Z\n')
    f.write(f'{eid(200002)}\t{eid(100002)}\tOrphan Track\t1\t180000\t2024-05-03T00:00:00Z\n')
    f.write(f'{eid(200003)}\t{eid(100003)}\tSecond Track\t1\t180000\t2024-05-03T00:00:00Z\n')
with open(f'{d}/mbdump-track.tsv', 'w') as f:
    f.write(f'{eid(100001)}\t{eid(200001)}\t1\t1\t\\N\t2024-05-03T00:00:00Z\n')
    f.write(f'{eid(100002)}\t{eid(200001)}\t1\t1\t\\N\t2024-05-03T00:00:00Z\n')
    f.write(f'{eid(100001)}\t{eid(200002)}\t1\t2\t\\N\t2024-05-03T00:00:00Z\n')
with open(f'{d}/mbdump-url.tsv', 'w') as f:
    f.write(f'{eid(500001)}\thttps://example.test/good\t2024-05-02T00:00:00Z\n')
    f.write(f'{eid(500002)}\thttps://example.test/spare\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-artist_url.tsv', 'w') as f:
    f.write(f'{eid(1)}\t{eid(500001)}\tyoutube\t2024-05-02T00:00:00Z\n')
    f.write(f'{eid(1)}\t{eid(535353)}\tyoutube\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording_url.tsv', 'w') as f:
    f.write(f'{eid(200001)}\t{eid(500001)}\tfree streaming\ttrue\t2024-05-02T00:00:00Z\n')
    f.write(f'{eid(545454)}\t{eid(500001)}\tfree streaming\tfalse\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording_music_video.tsv', 'w') as f:
    f.write(f'{eid(200001)}\t{eid(200003)}\t2024-05-02T00:00:00Z\n')
    f.write(f'{eid(200001)}\t{eid(565656)}\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording_isrc.tsv', 'w') as f:
    f.write(f'{eid(200001)}\tUSABC2400001\t2024-05-02T00:00:00Z\n')
    f.write(f'{eid(575757)}\tUSABC2400002\t2024-05-02T00:00:00Z\n')
EOF
if ! bash "$SELF_DIR/import.sh" "$FKDIR" >/dev/null 2>&1; then
  echo "FAIL: import aborted on FK orphan rows (poison must never abort)" >&2
  fail=1
else
  echo "ok: import completed with FK orphans present"
fi
check "fk: artists loaded" "1" "$(db -c 'SELECT count(*) FROM mb_artist;')"
check "fk: release groups loaded" "1" "$(db -c 'SELECT count(*) FROM mb_release_group;')"
check "fk: releases loaded" "2" "$(db -c 'SELECT count(*) FROM mb_release;')"
check "fk: recordings loaded" "2" "$(db -c 'SELECT count(*) FROM mb_recording;')"
check "fk: tracks loaded" "1" "$(db -c 'SELECT count(*) FROM mb_track;')"
check "fk: urls loaded" "2" "$(db -c 'SELECT count(*) FROM mb_url;')"
check "fk: artist urls loaded" "1" "$(db -c 'SELECT count(*) FROM mb_artist_url;')"
check "fk: recording urls loaded" "1" "$(db -c 'SELECT count(*) FROM mb_recording_url;')"
check "fk: music videos loaded" "1" "$(db -c 'SELECT count(*) FROM mb_recording_music_video;')"
check "fk: isrcs loaded" "1" "$(db -c 'SELECT count(*) FROM mb_recording_isrc;')"
check "fk: artist cursor" "2" "$(cursor artist "$FKDIR/mbdump-artist.tsv")"
check "fk: release group cursor" "2" "$(cursor release_group "$FKDIR/mbdump-release_group.tsv")"
check "fk: release cursor" "4" "$(cursor release "$FKDIR/mbdump-release.tsv")"
check "fk: recording cursor" "3" "$(cursor recording "$FKDIR/mbdump-recording.tsv")"
check "fk: track cursor" "3" "$(cursor track "$FKDIR/mbdump-track.tsv")"
check "fk: url cursor" "2" "$(cursor url "$FKDIR/mbdump-url.tsv")"
check "fk: artist url cursor" "2" "$(cursor artist_url "$FKDIR/mbdump-artist_url.tsv")"
check "fk: recording url cursor" "2" "$(cursor recording_url "$FKDIR/mbdump-recording_url.tsv")"
check "fk: music video cursor" "2" "$(cursor recording_music_video "$FKDIR/mbdump-recording_music_video.tsv")"
check "fk: isrc cursor" "2" "$(cursor recording_isrc "$FKDIR/mbdump-recording_isrc.tsv")"
check "fk: dlq rows" "11" "$(db -c 'SELECT count(*) FROM mb_import_dlq;')"
check "fk: dlq reasons" "bad_uuid,fk_missing_url,fk_missing_release,fk_missing_recording,fk_missing_recording,fk_missing_recording,fk_missing_artist,fk_missing_release_group,fk_missing_artist,fk_missing_release,fk_missing_recording" \
  "$(db -c "SELECT string_agg(reason, ',' ORDER BY table_name, line_no) FROM mb_import_dlq;")"
check "fk: orphan raw keeps dump key" "$(python3 -c 'import uuid; print(uuid.UUID(int=100002))')" \
  "$(db -c "SELECT split_part(raw_line, chr(9), 1) FROM mb_import_dlq WHERE reason='fk_missing_artist' AND table_name='release';")"

echo "=== 9. validator write failure exits non-zero ==="
if [[ -c /dev/full ]]; then
  printf '%s\n' "$(python3 -c 'import uuid; print(f"{uuid.UUID(int=5)}\tBand\tBand\tGroup\tUS\t2024-05-01T12:00:00Z")')" >"$FIX/io.tsv"
  validator_code=0
  "$VALIDATE_BIN" --table artist --in "$FIX/io.tsv" --valid-out /dev/full --poison-out "$FIX/io.poison" --line-offset 0 >/dev/null 2>&1 || validator_code=$?
  check "validator exits 2 on unwritable output" "2" "$validator_code"
else
  echo "ok: /dev/full unavailable on this platform, skipping write-failure check"
fi

echo "=== 10. all-poison dump is refused, replication state untouched ==="
reset_db
POISON="$FIX-poison"
rm -rf "$POISON"
mkdir -p "$POISON"
python3 - "$POISON" <<'EOF'
import sys, uuid
d = sys.argv[1]
def eid(n): return str(uuid.UUID(int=n))
with open(f'{d}/mbdump-artist.tsv', 'w') as f:
    for i in range(5):
        f.write(f'not-a-uuid-{i}\tBad {i}\tBad {i}\tGroup\tUS\tnot-a-date\n')
with open(f'{d}/mbdump-release.tsv', 'w') as f:
    for i in range(1, 4):
        f.write(f'{eid(300000+i)}\t\\N\tAlbum {i}\tAlbum\t2024\t\\N\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording.tsv', 'w') as f:
    for i in range(1, 4):
        f.write(f'{eid(400000+i)}\t\\N\tTrack {i}\t1\t180000\t2024-05-03T00:00:00Z\n')
with open(f'{d}/mbdump-track.tsv', 'w') as f:
    for i in range(1, 4):
        f.write(f'{eid(300000+i)}\t{eid(400000+i)}\t1\t{i}\t\\N\t2024-05-03T00:00:00Z\n')
with open(f'{d}/mbdump-release_group.tsv', 'w') as f:
    for i in range(1, 3):
        f.write(f'{eid(600000+i)}\tGroup {i}\t\\N\tAlbum\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-url.tsv', 'w') as f:
    for i in range(1, 3):
        f.write(f'{eid(700000+i)}\thttps://example.test/p{i}\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-artist_url.tsv', 'w') as f:
    for i in range(1, 3):
        f.write(f'\\N\t{eid(700000+i)}\tyoutube\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording_url.tsv', 'w') as f:
    for i in range(1, 3):
        f.write(f'\\N\t{eid(700000+i)}\tfree streaming\ttrue\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording_music_video.tsv', 'w') as f:
    for i in range(1, 3):
        f.write(f'{eid(800000+i)}\t{eid(800000+i+10)}\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording_isrc.tsv', 'w') as f:
    for i in range(1, 3):
        f.write(f'{eid(800000+i)}\tUSABC240{i:04d}\t2024-05-02T00:00:00Z\n')
EOF
if DUMP_SEQ=500 bash "$SELF_DIR/import.sh" "$POISON" >/dev/null 2>&1; then
  echo "FAIL: all-poison dump imported without error" >&2
  fail=1
else
  echo "ok: all-poison dump refused on first run"
fi
check "poison: no rows loaded" "0" "$(db -c 'SELECT count(*) FROM mb_artist;')"
check "poison: DLQ holds every row" "5" "$(db -c "SELECT count(*) FROM mb_import_dlq WHERE table_name='artist';")"
check "poison: replication state untouched" "0" "$(db -c 'SELECT last_packet FROM mb_import_state WHERE id = 1;')"
if DUMP_SEQ=500 bash "$SELF_DIR/import.sh" "$POISON" >/dev/null 2>&1; then
  echo "FAIL: all-poison rerun imported without error (already-complete path)" >&2
  fail=1
else
  echo "ok: all-poison rerun refused on already-complete path"
fi
check "poison rerun: still no rows" "0" "$(db -c 'SELECT count(*) FROM mb_artist;')"
check "poison rerun: downstream tables never loaded" "0" "$(db -c 'SELECT (SELECT count(*) FROM mb_release_group) + (SELECT count(*) FROM mb_release) + (SELECT count(*) FROM mb_recording) + (SELECT count(*) FROM mb_track) + (SELECT count(*) FROM mb_url) + (SELECT count(*) FROM mb_artist_url) + (SELECT count(*) FROM mb_recording_url) + (SELECT count(*) FROM mb_recording_music_video) + (SELECT count(*) FROM mb_recording_isrc);')"
check "poison rerun: replication state still untouched" "0" "$(db -c 'SELECT last_packet FROM mb_import_state WHERE id = 1;')"

echo "=== 11. changed tracks: repoint replaces, dropped position is pruned ==="
reset_db
CHG="$FIX-changed"
rm -rf "$CHG" "$CHG-newer" "$CHG-old"
mkdir -p "$CHG"
python3 - "$CHG" <<'EOF'
import sys, uuid
d = sys.argv[1]
def eid(n): return str(uuid.UUID(int=n))
with open(f'{d}/mbdump-artist.tsv', 'w') as f:
    f.write(f'{eid(1)}\tBand 1\t1, Band\tGroup\tUS\t2024-05-01T12:00:00Z\n')
with open(f'{d}/mbdump-release_group.tsv', 'w') as f:
    f.write(f'{eid(400001)}\tGroup 1\t{eid(1)}\tAlbum\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-release.tsv', 'w') as f:
    f.write(f'{eid(100001)}\t{eid(1)}\tAlbum\tAlbum\t2024\t\\N\t{eid(400001)}\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording.tsv', 'w') as f:
    for i in range(1, 4):
        f.write(f'{eid(200000+i)}\t{eid(100001)}\tTrack {i}\t{i}\t180000\t2024-05-03T00:00:00Z\n')
with open(f'{d}/mbdump-track.tsv', 'w') as f:
    for i in range(1, 4):
        f.write(f'{eid(100001)}\t{eid(200000+i)}\t1\t{i}\t\\N\t2024-05-03T00:00:00Z\n')
with open(f'{d}/mbdump-url.tsv', 'w') as f:
    f.write(f'{eid(500001)}\thttps://example.test/good\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-artist_url.tsv', 'w') as f:
    f.write(f'{eid(1)}\t{eid(500001)}\tyoutube\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording_url.tsv', 'w') as f:
    f.write(f'{eid(200001)}\t{eid(500001)}\tfree streaming\ttrue\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording_music_video.tsv', 'w') as f:
    f.write(f'{eid(200001)}\t{eid(200002)}\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording_isrc.tsv', 'w') as f:
    f.write(f'{eid(200001)}\tUSABC2400001\t2024-05-02T00:00:00Z\n')
EOF
bash "$SELF_DIR/import.sh" "$CHG" >/dev/null
check "changed: tracks before" "3" "$(db -c 'SELECT count(*) FROM mb_track;')"
check "changed: track 1 before" "$(python3 -c 'import uuid; print(uuid.UUID(int=200001))')" \
  "$(db -c 'SELECT recording_mbid FROM mb_track WHERE medium_no = 1 AND track_no = 1;')"
cp -R "$CHG" "$CHG-newer"
python3 - "$CHG-newer" <<'EOF'
import sys, uuid
d = sys.argv[1]
def eid(n): return str(uuid.UUID(int=n))
with open(f'{d}/mbdump-track.tsv', 'w') as f:
    f.write(f'{eid(100001)}\t{eid(200003)}\t1\t1\t\\N\t2025-05-03T00:00:00Z\n')
    f.write(f'{eid(100001)}\t{eid(200002)}\t1\t2\t\\N\t2025-05-03T00:00:00Z\n')
EOF
bash "$SELF_DIR/import.sh" "$CHG-newer" >/dev/null
check "changed: tracks after" "2" "$(db -c 'SELECT count(*) FROM mb_track;')"
check "changed: track 1 repointed" "$(python3 -c 'import uuid; print(uuid.UUID(int=200003))')" \
  "$(db -c 'SELECT recording_mbid FROM mb_track WHERE medium_no = 1 AND track_no = 1;')"
check "changed: one row per position" "0" \
  "$(db -c 'SELECT count(*) FROM (SELECT medium_no, track_no FROM mb_track GROUP BY 1, 2 HAVING count(*)>1) d;')"
check "changed: dropped track pruned" "0" "$(db -c 'SELECT count(*) FROM mb_track WHERE track_no = 3;')"
check "changed: album order after repoint" \
  "$(python3 -c 'import uuid; print(str(uuid.UUID(int=200003)) + chr(44) + str(uuid.UUID(int=200002)))')" \
  "$(db -c 'SELECT string_agg(recording_mbid::text, chr(44) ORDER BY medium_no, track_no, recording_mbid) FROM mb_track;')"
cp -R "$CHG" "$CHG-old"
python3 - "$CHG-old" <<'EOF'
import sys, uuid
d = sys.argv[1]
def eid(n): return str(uuid.UUID(int=n))
with open(f'{d}/mbdump-track.tsv', 'w') as f:
    for i in (3, 2, 1):
        f.write(f'{eid(100001)}\t{eid(200000+i)}\t1\t{i}\t\\N\t2024-05-03T00:00:00Z\n')
EOF
bash "$SELF_DIR/import.sh" "$CHG-old" >/dev/null
check "changed: older dump leaves rows alone" "2" "$(db -c 'SELECT count(*) FROM mb_track;')"
check "changed: older dump keeps repoint" "$(python3 -c 'import uuid; print(uuid.UUID(int=200003))')" \
  "$(db -c 'SELECT recording_mbid FROM mb_track WHERE medium_no = 1 AND track_no = 1;')"

echo "=== 12. interrupted multi-chunk track import never truncates a release ==="
reset_db
SPLIT="$FIX-split"
SPLITN="$FIX-split-newer"
SPLITTOOLS="$FIX-split-tools"
rm -rf "$SPLIT" "$SPLITN" "$SPLITTOOLS"
mkdir -p "$SPLIT" "$SPLITTOOLS"
python3 - "$SPLIT" <<'EOF'
import sys, uuid
d = sys.argv[1]
def eid(n): return str(uuid.UUID(int=n))
with open(f'{d}/mbdump-artist.tsv', 'w') as f:
    f.write(f'{eid(1)}\tBand 1\t1, Band\tGroup\tUS\t2024-05-01T12:00:00Z\n')
with open(f'{d}/mbdump-release_group.tsv', 'w') as f:
    f.write(f'{eid(400001)}\tGroup 1\t{eid(1)}\tAlbum\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-release.tsv', 'w') as f:
    f.write(f'{eid(100001)}\t{eid(1)}\tAlbum\tAlbum\t2024\t\\N\t{eid(400001)}\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording.tsv', 'w') as f:
    for i in range(1, 11):
        f.write(f'{eid(200000+i)}\t{eid(100001)}\tTrack {i}\t{i}\t180000\t2024-05-03T00:00:00Z\n')
with open(f'{d}/mbdump-track.tsv', 'w') as f:
    for i in range(1, 11):
        f.write(f'{eid(100001)}\t{eid(200000+i)}\t1\t{i}\t\\N\t2024-05-03T00:00:00Z\n')
with open(f'{d}/mbdump-url.tsv', 'w') as f:
    f.write(f'{eid(500001)}\thttps://example.test/good\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-artist_url.tsv', 'w') as f:
    f.write(f'{eid(1)}\t{eid(500001)}\tyoutube\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording_url.tsv', 'w') as f:
    f.write(f'{eid(200001)}\t{eid(500001)}\tfree streaming\ttrue\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording_music_video.tsv', 'w') as f:
    f.write(f'{eid(200001)}\t{eid(200002)}\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording_isrc.tsv', 'w') as f:
    f.write(f'{eid(200001)}\tUSABC2400001\t2024-05-02T00:00:00Z\n')
EOF
bash "$SELF_DIR/import.sh" "$SPLIT" >/dev/null
check "split: tracks before" "10" "$(db -c 'SELECT count(*) FROM mb_track;')"
cp -R "$SPLIT" "$SPLITN"
python3 - "$SPLITN" <<'EOF'
import sys, uuid
d = sys.argv[1]
def eid(n): return str(uuid.UUID(int=n))
with open(f'{d}/mbdump-track.tsv', 'w') as f:
    f.write(f'{eid(100001)}\t{eid(200010)}\t1\t1\t\\N\t2025-05-03T00:00:00Z\n')
    for i in range(2, 10):
        f.write(f'{eid(100001)}\t{eid(200000+i)}\t1\t{i}\t\\N\t2025-05-03T00:00:00Z\n')
EOF
python3 - "$SPLITTOOLS/fail-second-track-validate" "$VALIDATE_BIN" "$SPLITTOOLS/track-validate-count" <<'EOF'
import os, sys
path, real, count = sys.argv[1], sys.argv[2], sys.argv[3]
script = f"""#!/usr/bin/env bash
if [[ "${{2:-}}" == "track" ]]; then
  n=0
  [[ -f '{count}' ]] && n="$(cat '{count}')"
  n=$((n + 1))
  printf '%s' "$n" >'{count}'
  if (( n == 2 )); then
    echo "injected validator failure on track chunk 2" >&2
    exit 1
  fi
fi
exec '{real}' "$@"
"""
with open(path, 'w') as f:
    f.write(script)
os.chmod(path, 0o755)
EOF
if MB_IMPORT_CHUNK_LINES=4 MB_VALIDATE_BIN="$SPLITTOOLS/fail-second-track-validate" bash "$SELF_DIR/import.sh" "$SPLITN" >/dev/null 2>&1; then
  echo "FAIL: split dump imported without the injected validator failure" >&2
  fail=1
else
  echo "ok: injected failure stopped the split import between track chunks"
fi
check "split: fence survives interruption" "t" "$(db -c 'SELECT offline AND writer IS NOT NULL FROM public.nntune_placement_gate_v1;')"
if bash "$SELF_DIR/import.sh" "$SPLIT" >/dev/null 2>&1; then
  echo "FAIL: a different dump took over the interrupted import" >&2
  exit 1
fi
check "split: track cursor stopped after chunk 1" "4" "$(cursor track "$SPLITN/mbdump-track.tsv")"
check "split: interrupted import keeps all 10 old positions" "10" "$(db -c 'SELECT count(*) FROM mb_track;')"
check "split: not-yet-reloaded position 10 still present" "1" "$(db -c 'SELECT count(*) FROM mb_track WHERE track_no = 10;')"
check "split: positions unchanged while interrupted" "1,2,3,4,5,6,7,8,9,10" \
  "$(db -c 'SELECT string_agg(track_no::text, chr(44) ORDER BY track_no) FROM mb_track;')"
MB_IMPORT_CHUNK_LINES=4 bash "$SELF_DIR/import.sh" "$SPLITN" >/dev/null
check "split: finished but still offline" "t" "$(db -c 'SELECT offline AND writer IS NULL FROM public.nntune_placement_gate_v1;')"
check "split: resumed import completes cursor" "9" "$(cursor track "$SPLITN/mbdump-track.tsv")"
check "split: final prune drops position 10" "9" "$(db -c 'SELECT count(*) FROM mb_track;')"
check "split: track 1 repointed after resume" "$(python3 -c 'import uuid; print(uuid.UUID(int=200010))')" \
  "$(db -c 'SELECT recording_mbid FROM mb_track WHERE medium_no = 1 AND track_no = 1;')"
check "split: final positions" "1,2,3,4,5,6,7,8,9" \
  "$(db -c 'SELECT string_agg(track_no::text, chr(44) ORDER BY track_no) FROM mb_track;')"

echo "=== 13. dropped relationships are pruned; direct video URLs resolve ==="
reset_db
REL="$FIX-rel"
rm -rf "$REL" "$REL-newer" "$REL-old"
mkdir -p "$REL"
python3 - "$REL" <<'EOF'
import sys, uuid
d = sys.argv[1]
def eid(n): return str(uuid.UUID(int=n))
with open(f'{d}/mbdump-artist.tsv', 'w') as f:
    f.write(f'{eid(1)}\tBand 1\t1, Band\tGroup\tUS\t2024-05-01T12:00:00Z\n')
with open(f'{d}/mbdump-release_group.tsv', 'w') as f:
    f.write(f'{eid(400001)}\tGroup 1\t{eid(1)}\tAlbum\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-release.tsv', 'w') as f:
    f.write(f'{eid(100001)}\t{eid(1)}\tAlbum\tAlbum\t2024\t\\N\t{eid(400001)}\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording.tsv', 'w') as f:
    for i in range(1, 4):
        f.write(f'{eid(200000+i)}\t{eid(100001)}\tTrack {i}\t{i}\t180000\t2024-05-03T00:00:00Z\n')
with open(f'{d}/mbdump-track.tsv', 'w') as f:
    for i in range(1, 4):
        f.write(f'{eid(100001)}\t{eid(200000+i)}\t1\t{i}\t\\N\t2024-05-03T00:00:00Z\n')
with open(f'{d}/mbdump-url.tsv', 'w') as f:
    f.write(f'{eid(500001)}\thttps://example.test/vid\t2024-05-02T00:00:00Z\n')
    f.write(f'{eid(500002)}\thttps://example.test/stale\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-artist_url.tsv', 'w') as f:
    f.write(f'{eid(1)}\t{eid(500001)}\tyoutube\t2024-05-02T00:00:00Z\n')
    f.write(f'{eid(1)}\t{eid(500002)}\tfree streaming\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording_url.tsv', 'w') as f:
    f.write(f'{eid(200001)}\t{eid(500001)}\tfree streaming\ttrue\t2024-05-02T00:00:00Z\n')
    f.write(f'{eid(200002)}\t{eid(500001)}\tfree streaming\ttrue\t2024-05-02T00:00:00Z\n')
    f.write(f'{eid(200003)}\t{eid(500002)}\tfree streaming\ttrue\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording_music_video.tsv', 'w') as f:
    f.write(f'{eid(200001)}\t{eid(200002)}\t2024-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording_isrc.tsv', 'w') as f:
    f.write(f'{eid(200001)}\tUSABC2400001\t2024-05-02T00:00:00Z\n')
    f.write(f'{eid(200001)}\tUSABC2400002\t2024-05-02T00:00:00Z\n')
    f.write(f'{eid(200002)}\tGBXYZ9900012\t2024-05-02T00:00:00Z\n')
EOF
bash "$SELF_DIR/import.sh" "$REL" >/dev/null
check "rel: artist urls before" "2" "$(db -c 'SELECT count(*) FROM mb_artist_url;')"
check "rel: recording urls before" "3" "$(db -c 'SELECT count(*) FROM mb_recording_url;')"
check "rel: music videos before" "1" "$(db -c 'SELECT count(*) FROM mb_recording_music_video;')"
check "rel: isrcs before" "3" "$(db -c 'SELECT count(*) FROM mb_recording_isrc;')"
cp -R "$REL" "$REL-newer"
python3 - "$REL-newer" <<'EOF'
import sys, uuid
d = sys.argv[1]
def eid(n): return str(uuid.UUID(int=n))
with open(f'{d}/mbdump-url.tsv', 'w') as f:
    f.write(f'{eid(500001)}\thttps://example.test/vid\t2025-05-02T00:00:00Z\n')
    f.write(f'{eid(500002)}\thttps://example.test/stale\t2025-05-02T00:00:00Z\n')
    f.write(f'{eid(500003)}\thttps://example.test/vid2\t2025-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-artist_url.tsv', 'w') as f:
    f.write(f'{eid(1)}\t{eid(500001)}\tyoutube\t2025-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording_url.tsv', 'w') as f:
    f.write(f'{eid(200001)}\t{eid(500001)}\tfree streaming\ttrue\t2025-05-02T00:00:00Z\n')
    f.write(f'{eid(200002)}\t{eid(500003)}\tfree streaming\ttrue\t2025-05-02T00:00:00Z\n')
    f.write(f'{eid(200003)}\t{eid(500002)}\tfree streaming\ttrue\t2025-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording_music_video.tsv', 'w') as f:
    f.write(f'{eid(200002)}\t{eid(200003)}\t2025-05-02T00:00:00Z\n')
with open(f'{d}/mbdump-recording_isrc.tsv', 'w') as f:
    f.write(f'{eid(200001)}\tUSABC2400001\t2025-05-02T00:00:00Z\n')
    f.write(f'{eid(200002)}\tGBXYZ9900012\t2025-05-02T00:00:00Z\n')
EOF
bash "$SELF_DIR/import.sh" "$REL-newer" >/dev/null
check "rel: dropped artist link pruned" "1" "$(db -c 'SELECT count(*) FROM mb_artist_url;')"
check "rel: surviving artist link kept" "youtube" "$(db -c "SELECT link_name FROM mb_artist_url WHERE artist_mbid='$(python3 -c 'import uuid; print(uuid.UUID(int=1))')';")"
check "rel: dropped recording url pruned" "0" "$(db -c "SELECT count(*) FROM mb_recording_url WHERE recording_mbid='$(python3 -c 'import uuid; print(uuid.UUID(int=200002))')' AND url_mbid='$(python3 -c 'import uuid; print(uuid.UUID(int=500001))')';")"
check "rel: superseded pair pruned" "0" "$(db -c "SELECT count(*) FROM mb_recording_music_video WHERE recording_a_mbid='$(python3 -c 'import uuid; print(uuid.UUID(int=200001))')';")"
check "rel: replacement pair kept" "1" "$(db -c 'SELECT count(*) FROM mb_recording_music_video;')"
check "rel: dropped isrc pruned" "1" "$(db -c "SELECT count(*) FROM mb_recording_isrc WHERE recording_mbid='$(python3 -c 'import uuid; print(uuid.UUID(int=200001))')';")"
check "rel: surviving isrc kept" "USABC2400001" "$(db -c "SELECT isrc FROM mb_recording_isrc WHERE recording_mbid='$(python3 -c 'import uuid; print(uuid.UUID(int=200001))')';")"
videos_for() {
  db -c "SELECT recording_mbid::text || '|' || url || '|' || link_name FROM (
    SELECT ru.recording_mbid AS recording_mbid, u.url AS url, ru.link_name AS link_name
    FROM mb_recording_url ru JOIN mb_url u ON u.mbid = ru.url_mbid
    WHERE ru.recording_mbid = '$1' AND ru.is_video
    UNION
    SELECT CASE WHEN mv.recording_a_mbid = '$1' THEN mv.recording_b_mbid ELSE mv.recording_a_mbid END, u.url, ru.link_name
    FROM mb_recording_music_video mv
    JOIN mb_recording_url ru ON ru.recording_mbid = CASE WHEN mv.recording_a_mbid = '$1' THEN mv.recording_b_mbid ELSE mv.recording_a_mbid END
    JOIN mb_url u ON u.mbid = ru.url_mbid
    WHERE (mv.recording_a_mbid = '$1' OR mv.recording_b_mbid = '$1') AND ru.is_video) AS videos
  ORDER BY 1;"
}
R1="$(python3 -c 'import uuid; print(uuid.UUID(int=200001))')"
R2="$(python3 -c 'import uuid; print(uuid.UUID(int=200002))')"
R3="$(python3 -c 'import uuid; print(uuid.UUID(int=200003))')"
U1="https://example.test/vid"
U2="https://example.test/stale"
U3="https://example.test/vid2"
check "rel: 200001 videos (direct only)" "$R1|$U1|free streaming" "$(videos_for "$R1")"
check "rel: 200002 videos (direct plus pair)" "$R2|$U3|free streaming,$R3|$U2|free streaming" "$(videos_for "$R2" | paste -sd ',' -)"
check "rel: 200003 videos (direct plus pair)" "$R2|$U3|free streaming,$R3|$U2|free streaming" "$(videos_for "$R3" | paste -sd ',' -)"
cp -R "$REL" "$REL-old"
python3 - "$REL-old" <<'EOF'
import sys
from pathlib import Path
d = Path(sys.argv[1])
for name in ("mbdump-artist_url.tsv", "mbdump-recording_url.tsv",
             "mbdump-recording_music_video.tsv", "mbdump-recording_isrc.tsv"):
    p = d / name
    p.write_text(p.read_text().replace("2024-05-02T00:00:00Z", "2024-06-02T00:00:00Z"))
EOF
refused=yes
bash "$SELF_DIR/import.sh" "$REL-old" >/dev/null 2>&1 && refused=no
check "rel: older dump refused" "yes" "$refused"
check "rel: older dump leaves artist urls alone" "1" "$(db -c 'SELECT count(*) FROM mb_artist_url;')"
check "rel: older dump leaves recording urls alone" "3" "$(db -c 'SELECT count(*) FROM mb_recording_url;')"
check "rel: older dump leaves pairs alone" "1" "$(db -c 'SELECT count(*) FROM mb_recording_music_video;')"
check "rel: older dump leaves isrcs alone" "2" "$(db -c 'SELECT count(*) FROM mb_recording_isrc;')"

echo "=== 14. MB_IMPORT_CREDITS=1: credits and redirects load, orphans DLQ, shrunk credits prune ==="
reset_db
CRED="$(mktemp -d)"
cp -R "$REL" "$CRED/a"
python3 - "$CRED/a" <<'EOF'
import sys, uuid
d = sys.argv[1]
def eid(n): return str(uuid.UUID(int=n))
ts = '2024-05-02T00:00:00Z'
with open(f'{d}/mbdump-artist.tsv', 'a') as f:
    f.write(f'{eid(2)}\tBand 2\t2, Band\tGroup\tUS\t2024-05-01T12:00:00Z\n')
with open(f'{d}/mbdump-recording_artist.tsv', 'w') as f:
    f.write(f'{eid(200001)}\t0\t{eid(1)}\t{ts}\n{eid(200001)}\t1\t{eid(2)}\t{ts}\n{eid(200001)}\t2\t{eid(1)}\t{ts}\n{eid(200002)}\t0\t{eid(9999)}\t{ts}\n')
with open(f'{d}/mbdump-recording_redirect.tsv', 'w') as f:
    f.write(f'{eid(700001)}\t{eid(200001)}\t{ts}\n{eid(700002)}\t{eid(299999)}\t{ts}\n')
with open(f'{d}/mbdump-artist_redirect.tsv', 'w') as f:
    f.write(f'{eid(800001)}\t{eid(2)}\t{ts}\n')
EOF
MB_IMPORT_CREDITS=1 bash "$SELF_DIR/import.sh" "$CRED/a" >/dev/null
A1="$(python3 -c 'import uuid; print(uuid.UUID(int=1))')"
A2="$(python3 -c 'import uuid; print(uuid.UUID(int=2))')"
credit_of() { db -c "SELECT string_agg(position || '|' || artist_mbid, ',' ORDER BY position) FROM mb_recording_artist WHERE recording_mbid='$1';"; }
check "credits: full credit loaded" "0|$A1,1|$A2,2|$A1" "$(credit_of "$R1")"
check "credits: orphans filed" "recording_artist:fk_missing_artist,recording_redirect:fk_missing_recording" \
  "$(db -c "SELECT string_agg(table_name || ':' || reason, ',' ORDER BY table_name) FROM mb_import_dlq WHERE table_name IN ('recording_artist', 'recording_redirect', 'artist_redirect');")"
check "credits: redirects resolve" "$R1|$(python3 -c 'import uuid; print(uuid.UUID(int=800001))')" \
  "$(db -c "SELECT (SELECT string_agg(recording_mbid::text, ',') FROM mb_recording_redirect) || '|' || (SELECT string_agg(old_mbid::text, ',') FROM mb_artist_redirect WHERE artist_mbid='$A2');")"
cp -R "$CRED/a" "$CRED/b"
printf '%s\t0\t%s\t2025-05-02T00:00:00Z\n%s\t1\t%s\t2025-05-02T00:00:00Z\n%s\t0\t%s\t2025-05-02T00:00:00Z\n' \
  "$R1" "$A2" "$R1" "$A1" "$R2" "$(python3 -c 'import uuid; print(uuid.UUID(int=9999))')" >"$CRED/b/mbdump-recording_artist.tsv"
MB_IMPORT_CHUNK_LINES=1 MB_IMPORT_CREDITS=1 bash "$SELF_DIR/import.sh" "$CRED/b" >/dev/null
check "credits: all-poison final chunk still prunes" "0|$A2,1|$A1" "$(credit_of "$R1")"
cp -R "$CRED/a" "$CRED/c"
cp -R "$CRED/a" "$CRED/d"
printf '%s\t0\t%s\t2026-01-01T00:00:00Z\n' "$R1" "$A1" >"$CRED/c/mbdump-recording_artist.tsv"
printf '%s\t1\t%s\t2025-06-01T00:00:00Z\n' "$R1" "$A2" >"$CRED/d/mbdump-recording_artist.tsv"
db -c "UPDATE mb_recording_artist SET artist_mbid = '$A1', updated_at = '2026-01-01T00:00:00Z' WHERE recording_mbid = '$R1' AND position = 0;"
refused=yes
MB_IMPORT_CREDITS=1 bash "$SELF_DIR/import.sh" "$CRED/d" >/dev/null 2>&1 && refused=no
check "credits: older dump refused over newer partial" "yes|0|$A1,1|$A1" "$refused|$(credit_of "$R1")"
MB_IMPORT_CREDITS=1 bash "$SELF_DIR/import.sh" "$CRED/c" >/dev/null
check "credits: newer re-run completes and prunes" "0|$A1" "$(credit_of "$R1")"
rm -r -- "$CRED"

echo "=== 15. link and credit prunes are forward only and keep recordings the dump does not list ==="
LINKS="$(mktemp -d)"
link_tsv() {
  python3 - "$@" <<'EOF'
import sys, uuid
path, table, rows = sys.argv[1:]
def eid(n): return str(uuid.UUID(int=n))
with open(path, 'w') as f:
    for row in rows.split():
        subject, link, month = (int(n) for n in row.replace('@', ':').split(':'))
        fields = {'artist_url': (eid(subject), eid(link), 'youtube'),
                  'recording_url': (eid(subject), eid(link), 'free streaming', 'true'),
                  'recording_music_video': (eid(subject), eid(subject * 16 + link)),
                  'recording_isrc': (eid(subject), f'USABC240000{link}'),
                  'recording_artist': (eid(subject), str(link), eid(link))}[table]
        f.write('\t'.join((*fields, f'2025-{month:02d}-01T00:00:00Z')) + '\n')
EOF
}
mkdir "$LINKS/base"
python3 - "$LINKS/base" <<'EOF'
import sys, uuid
d = sys.argv[1]
def eid(n): return str(uuid.UUID(int=n))
ts = '2025-01-01T00:00:00Z'
recordings = [n for s in (1, 2, 3) for n in (s, *(s * 16 + link for link in (1, 2, 3)))]
for table, rows in {
    'artist': [(eid(n), f'Band {n}', f'Band {n}', 'Group', 'US') for n in (1, 2, 3)],
    'release_group': [(eid(1), 'Group', eid(1), 'Album')],
    'release': [(eid(1), eid(1), 'Album', 'Album', '2024', '\\N', eid(1))],
    'recording': [(eid(n), eid(1), f'Track {n}', '1', '180000') for n in recordings],
    'track': [(eid(1), eid(1), '1', '1', '\\N')],
    'url': [(eid(n), f'https://example.test/{n}') for n in (1, 2, 3)],
    'recording_redirect': [(eid(901), eid(1))],
    'artist_redirect': [(eid(902), eid(1))],
}.items():
    with open(f'{d}/mbdump-{table}.tsv', 'w') as f:
        f.writelines('\t'.join((*row, ts)) + '\n' for row in rows)
EOF
cat >"$LINKS/validate" <<'EOF'
#!/usr/bin/env bash
if [[ "$2" == "$LINK_TABLE" && "${10}" != 0 ]]; then
  [[ -n "$LINK_RACE_SQL" ]] || exit 1
  psql -qX -v ON_ERROR_STOP=1 -c "$LINK_RACE_SQL" || exit 1
fi
exec "$LINK_VALIDATE_BIN" "$@"
EOF
chmod 755 "$LINKS/validate"
link_state() {
  db -c "SELECT string_agg(right($subject::text, 1) || ':' || right($link::text, 1) || '@' || extract(month FROM updated_at AT TIME ZONE 'UTC'), ' ' ORDER BY $subject, $link) FROM mb_$table;"
}
link_import() {
  local dir="$LINKS/$table" outcome=ok
  rm -rf "$dir"
  cp -R "$LINKS/base" "$dir"
  link_tsv "$dir/mbdump-$table.tsv" "$table" "$1"
  if [[ -n "${3:-}" ]]; then
    sed -i "$3" "$dir/mbdump-$table.tsv"
    sed -i "1s/2025-01/2025-02/" "$dir/mbdump-artist.tsv"
  fi
  MB_IMPORT_CHUNK_LINES="${2:-25}" bash "$SELF_DIR/import.sh" "$dir" >/dev/null 2>&1 || outcome=refused
  echo "$outcome $(link_state)"
}
interrupted_import() {
  LINK_TABLE="$table" LINK_RACE_SQL="${2:-}" LINK_VALIDATE_BIN="$VALIDATE_BIN" \
    MB_VALIDATE_BIN="$LINKS/validate" link_import "$1" 1
}
written() {
  db -c "SELECT (SELECT count(*) || '/' || sum(lines_done) FROM mb_import_cursor) || ' ' || (SELECT count(*) FROM mb_import_dlq) || ' ' || (SELECT max(updated_at) FROM mb_artist);"
}
link_specs=("artist_url artist_mbid url_mbid" "recording_url recording_mbid url_mbid"
  "recording_music_video recording_a_mbid recording_b_mbid" "recording_isrc recording_mbid isrc"
  "recording_artist recording_mbid position")
for spec in "${link_specs[@]}"; do
  read -r table _ _ <<<"$spec"
  link_tsv "$LINKS/base/mbdump-$table.tsv" "$table" "1:1@1 1:2@1 2:1@1 2:2@1"
done
for spec in "${link_specs[@]}"; do
  read -r table subject link <<<"$spec"
  if [[ "$table" == recording_artist ]]; then export MB_IMPORT_CREDITS=1; fi
  reset_db
  bash "$SELF_DIR/import.sh" "$LINKS/base" >/dev/null
  db -c "UPDATE mb_$table SET updated_at = '2025-03-01T00:00:00Z' WHERE right($subject::text, 1) = '1' AND right($link::text, 1) = '2';"
  check "$table: late dump refused, current links kept" "refused 1:1@1 1:2@3 2:1@1 2:2@1" \
    "$(link_import "1:1@2 2:1@2 2:2@2 3:1@2")"
  check "$table: subject replay stamped at the dump's timestamp is kept" "ok 1:1@1 1:2@3 2:1@3" "$(link_import "2:1@3")"
  check "$table: subject poisoned in an earlier chunk is kept" "ok 1:1@1 1:2@3 2:1@3" "$(link_import "1:10@3 2:1@3" 1)"
  check "$table: subject poisoned in the final chunk is kept" "ok 1:1@1 1:2@3 2:1@3" "$(link_import "2:1@3 1:10@3" 1)"
  before="$(written)"
  for stamp in '2025-02-01T00:00:00+00:00' '2025-02-01T01:00:00+01' '2025-02-01T00:00:00z' '2025-02-01 00:00:00Z' \
    '2025-02-01Z' '2025-02-01' '2025-02-01T00:00:00' '\\x32025-02-01T00:00:00Z' '2025-02-01T00:00:00\\x5a' '2025-02-01T00:00:00Z\r'; do
    check "$table: older row stamped $stamp refused" "refused 1:1@1 1:2@3 2:1@3" \
      "$(link_import "1:1@2 2:1@4" 25 "1s/2025.*/$stamp/")"
  done
  check "$table: mixed timestamps are refused before any write" "$before" "$(written)"
  check "$table: poison row with another timestamp still goes to the DLQ" "ok 1:1@1 1:2@3 2:1@4 bad_uuid" \
    "$(link_import "1:1@2 2:1@4" 25 '1s/^[^\t]*/bad/; 1s/Z$/+00:00/') $(db -c "SELECT string_agg(reason, ',') FROM mb_import_dlq WHERE table_name = '$table' AND raw_line LIKE 'bad%';")"
  result="$(link_import "1:1@2 1:3@13 2:1@4" 1 '1s/^[^\t]*/bad/')"
  digest="$(dump_id "$LINKS/$table/mbdump-$table.tsv")"
  check "$table: only valid rows determine the dump timestamp" "ok 1:1@1 1:2@3 2:1@4 1:bad_uuid,2:bad_timestamp" \
    "$result $(db -c "SELECT string_agg(line_no || ':' || reason, ',' ORDER BY line_no) FROM mb_import_dlq WHERE table_name = '$table' AND dump_id = '$digest';")"
  check "$table: dropped link pruned, unlisted subject kept" "ok 1:1@1 1:2@3 2:1@4" "$(link_import "2:1@4")"
  check "$table: interrupted dump prunes nothing" "refused 1:1@5 1:2@3 2:1@4" \
    "$(interrupted_import "1:1@5 2:1@5 2:3@5")"
  check "$table: older dump refused over a partial newer one" "refused 1:1@5 1:2@3 2:1@4" "$(link_import "2:1@4")"
  check "$table: resumed dump prunes subjects of earlier chunks" "ok 1:1@5 2:1@5 2:3@5" "$(link_import "1:1@5 2:1@5 2:3@5")"
  check "$table: repeated dump changes nothing" "ok 1:1@5 2:1@5 2:3@5" "$(link_import "1:1@5 2:1@5 2:3@5")"
  check "$table: escaped spelling of the dump's timestamp loads" "ok 1:1@5 2:1@5 2:3@5" \
    "$(link_import "1:1@5 2:1@5 2:3@5" 25 '1s/2025/\\x32025/')"
  for spelling in 's/Z$/\\x5a/' 's/$/\r/'; do
    check "$table: every timestamp can use $spelling" "ok 1:1@5 2:1@5 2:3@5" \
      "$(link_import "1:1@5 2:1@5 2:3@5" 25 "$spelling")"
  done
  check "$table: equal timestamp only adds" "ok 1:1@5 1:2@5 2:1@5 2:3@5 3:1@5" "$(link_import "1:2@5 3:1@5")"
  check "$table: mixed-timestamp dump refused" "refused 1:1@5 1:2@5 2:1@5 2:3@5 3:1@5" \
    "$(link_import "1:1@6 2:1@7")"
  check "$table: next dump converges" "ok 1:1@6 2:1@6 3:1@5" "$(link_import "1:1@6 2:1@6")"
  check "$table: newer link landing mid-import stops the older dump" "refused 1:1@7 2:1@6 3:1@9" \
    "$(interrupted_import "1:1@7 2:1@7" "UPDATE mb_$table SET updated_at = '2025-09-01T00:00:00Z' WHERE right($subject::text, 1) = '3';")"
done
unset MB_IMPORT_CREDITS
reset_db
bash "$SELF_DIR/import.sh" "$LINKS/base" >/dev/null

# Replay replaces ISRC 1 with 3. Commit only once the February import is waiting.
table=recording_isrc subject=recording_mbid link=isrc
coproc REPLAY { db -f -; }
writer=$!
cat >&"${REPLAY[1]}" <<'SQL'
BEGIN;
LOCK TABLE mb_recording_isrc IN SHARE ROW EXCLUSIVE MODE;
UPDATE mb_recording_isrc SET isrc = 'USABC2400003', updated_at = '2025-03-01T00:00:00Z'
WHERE recording_mbid = '00000000-0000-0000-0000-000000000001' AND isrc = 'USABC2400001';
SELECT pg_backend_pid();
SQL
read -r -t 10 replay_pid <&"${REPLAY[0]}"
link_import "1:1@2" >"$LINKS/overlap" &
importer=$!
for ((i = 0; i < 200; i++)); do
  waiting="$(db -c "SELECT EXISTS (SELECT FROM pg_stat_activity WHERE $replay_pid = ANY(pg_blocking_pids(pid)));")"
  [[ "$waiting" == t ]] && break
  sleep 0.05
done
printf 'COMMIT;\n\\q\n' >&"${REPLAY[1]}"
wait "$writer"
wait "$importer"
check "ISRC import overlapped replay" t "$waiting"
check "stale import cannot restore a replay deletion" "refused 1:2@1 1:3@3 2:1@1 2:2@1" "$(<"$LINKS/overlap")"

reset_db
bash "$SELF_DIR/import.sh" "$LINKS/base" >/dev/null
rm -rf "$LINKS/pairs"
cp -R "$LINKS/base" "$LINKS/pairs"
python3 - "$LINKS/pairs/mbdump-recording_music_video.tsv" <<'EOF'
import sys, uuid
with open(sys.argv[1], 'w') as f:
    for a, b in ((17, 18), (17, 33)):
        f.write(f'{uuid.UUID(int=a)}\t{uuid.UUID(int=b)}\t2025-04-01T00:00:00Z\n')
EOF
pair() { python3 -c 'import sys, uuid; print("/".join(str(uuid.UUID(int=int(n))) for n in sys.argv[1:]))' "$@"; }
db -c "TRUNCATE mb_recording_music_video;"
for ends in "1 17" "2 33" "18 50" "3 49"; do
  read -r first second <<<"$ends"
  IFS=/ read -r a b <<<"$(pair "$first" "$second")"
  db -c "INSERT INTO mb_recording_music_video VALUES ('$a', '$b', '2025-01-01T00:00:00Z');"
done
bash "$SELF_DIR/import.sh" "$LINKS/pairs" >/dev/null
check "pairs: either listed video prunes its old pairs, others stay" "$(pair 3 49),$(pair 17 18),$(pair 17 33)" \
  "$(db -c "SELECT string_agg(recording_a_mbid || '/' || recording_b_mbid, ',' ORDER BY recording_a_mbid, recording_b_mbid) FROM mb_recording_music_video;")"
rm -r -- "$LINKS"
db -c "DROP TABLE public.nntune_placement_claims_v1, public.nntune_placement_gate_v1;
       DROP FUNCTION public.nntune_placement_ready_v2(uuid,text[],xid8[]),
                     public.nntune_placement_disconnect_v2(uuid)"

rm -rf "$FIX" "$DUPE" "$NEWER" "$FKDIR" "$POISON" "$CHG" "$CHG-newer" "$CHG-old" "$SPLIT" "$SPLITN" "$SPLITTOOLS" "$REL" "$REL-newer" "$REL-old"
if (( fail != 0 )); then
  echo "test-import: FAILED" >&2
  exit 1
fi
echo "test-import: all checks passed"
db_show -c "SELECT table_name, dump_id, lines_done FROM mb_import_cursor ORDER BY 1, 2;" \
  -c "SELECT table_name, reason, count(*) FROM mb_import_dlq GROUP BY 1, 2 ORDER BY 1, 2;"
