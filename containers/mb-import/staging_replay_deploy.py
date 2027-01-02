#!/usr/bin/python3 -I

import fcntl
import hashlib
import json
import os
import re
import sqlite3
import subprocess
import tempfile
import time
import tomllib
import urllib.parse
from collections.abc import Callable
from contextlib import AbstractContextManager, ExitStack, closing, contextmanager, nullcontext
from pathlib import Path
from typing import cast

APPLIER_LOCKS = (Path("/var/lib/nntunev2-mb-replay/replay.lock"), Path("/var/lib/nntunev2-mb-refresh/refresh.lock"))
REPOSITORY = "https://github.com/TogetherWeOwn/nntunev2.git"
DEPLOY = Path("/var/lib/nntunev2-mb-staging")
CONFIG = Path("/etc/nntunev2/mb-replay-deploy.json")
WORK = Path("/var/lib/nntunev2-mb-replay")
CODE = Path("/opt/nntunev2/mb-replay-staging")
SERVICE = "nntunev2-mb-replay.service"
UNITS = Path("/etc/systemd/system")
START_TIMEOUT = 1900
TIMER = "nntunev2-mb-replay.timer"
MIGRATION = "migrations/0064_mb_cc0_refresh_state.sql"
MIGRATION_SHA = "016fd75a3d8209117e06d5299bc8d57f89862557ba2a4244dd452c0d1124fe28"
MIRROR_HOST_SHA = "aeda05082fbd91613870e53d44b28d54cca9a07edf29735035753d7acda728ec"
CURSOR_SHA = "ecca282b8b4acc7ec1bfdb94afca694b9d4509e4f51b7a89a12bdb5032edeea1"
CHECKPOINT = "public.mb_cc0_refresh_state"
BASELINE = "190836|31|5451e4cafee47272e75801f386a8ffd36c7b08e8ee96ab357cf3689862aedc29"
BASELINE_FILE_SHA = "9fe759d0baab8db4ca1d3a50770d043720f258ee765f624dbfa3fc9aa85ac546"
PUBLISHED = "2026-11-28T00:22:06.607977Z"
SEED = f"""INSERT INTO {CHECKPOINT} VALUES
    (true,190836,31,'{PUBLISHED}','{BASELINE.split('|')[2]}');"""
ENV = {"PATH": "/usr/bin:/bin", "LC_ALL": "C", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null"}
JOB_FILES = ("check_feed_access.py", "compact_replay.py", "etl.py", "live_alert.py", "live_feed.py", "live_job.py",
             "live_projection.py", "live_replay.py", "live_source.py", "placement.py", "refresh.py", "stream_extract.py")
MODULES = {name: f"containers/mb-import/{name}" for name in JOB_FILES}
MODULES["json_boundary.py"] = ".github/scripts/json_boundary.py"
TABLES = ("artist", "release_group", "release", "recording", "track", "url", "artist_url",
          "recording_url", "recording_music_video", "recording_isrc")
CURSORS = """pg_catalog.encode(pg_catalog.sha256(pg_catalog.convert_to((
    SELECT string_agg(concat_ws('|',table_name,dump_id,lines_done), E'\n' ORDER BY table_name COLLATE "C")
    FROM public.mb_import_cursor), 'UTF8')), 'hex')"""
MIRROR_SCHEMA = {
    "0001_mb_mirror.sql": "047b8ddb3028503811f31c8384b0de2b1d55dfe0305d5a8abe78d95629a05de2",
    "0014_mb_import_resume_dlq.sql": "aa278e6ea3d1b104e38f6250a71909949a903f23bc8ef31efed6eb48cc42cb67",
    "0016_mb_track.sql": "cbe47051a2c03aa3dd727ed0b62235c3277318cc99ce4261a0940bcdd047c29d",
    "0017_mb_replication_packet_ledger.sql": "e16f45cfaccf7218265808ac9b6d8a5538b9ec75e713d61c710d87ec857cbe1c",
    "0030_mb_mirror_w6b.sql": "8b6ac63e26c45b34db151e8c1e0ef703d630b7993c7162cb819e3e2ff04543a1",
    "0064_mb_cc0_refresh_state.sql": "01c4e5389b2a8f7a3c06e3d72e45a4e8e65818b8861f720574b123182b440df9",
    "0065_mb_mirror_slim.sql": "c0e8c4fe4c13a9fe1f0255d93fcd115cd7a879906d3503844def8132b285a93d",
    "0070_mb_recording_credits.sql": "1c02beb2effc873918a7e3c8f1990371f9535244febc32046f61d2df0a91139e",
    "0071_mb_url_link_indexes.sql": "5ff6121589ef433b879e4a7555820a4d5ac623b7c01452917ebd1a2e9b8e19a8",
    "0077_mb_search_views.sql": "91e06b677b3aa01f1fc88d3499fb707e2302b48908b7c16831fe69182aa1b17a",
    "0078_mb_suggest_indexes.sql": "f0fad0a7d4d885521847c941cde131efa3e19a6d414029243b523a928f174ca9",
    "0079_mb_drop_narrow_prefix_indexes.sql": "cf24bbf690581aa01d444499a1659f753eb9ff5d6462dc6d7522de13c010d409",
    "0080_mb_release_artist_covering_index.sql": "92e2b75a4ee88e692f600f10d960b24315397f730cafdd8e06bfccda71371bdc",
    "0081_mb_search_track_next.sql": "3d938ff59c68426785851a01eefe023ce7ff24dc2537c4b1b2ed71fae88b7382",
    "0083_mb_search_track_swap.sql": "92e2b75a4ee88e692f600f10d960b24315397f730cafdd8e06bfccda71371bdc",
    "0086_mb_recording_credit.sql": "d68819642b3a087d910b6e62a83ac880c8b1b29d26f0a8f25f7bf404eac3a396",
    "0087_mb_mirror_extras.sql": "f6c441474916c5773a5e6f8e4de0c228bb6a5f7589c3f44822d714f5431146db",
    "0088_mb_recording_display_title.sql": "5e100327f7c4fe79cbadd863049c987f171070befbec3e6e8f5f13ea3f5be34a",
    "0091_mb_release_barcode.sql": "708bb918046dc251138a26452c88755cdcdfc0b17668a4074832f2445a62a211",
    "0097_mb_release_label_by_label.sql": "38bfcb831270557caede60c082132ed729992720b75bde6ed3deaeff312ee824",
    "0100_mb_credit_and_year_indexes.sql": "5d845de764aea56df567b4889a8a343037f86dcba43c1d198d3487493bcf7436",
    "0105_mb_track_title.sql": "0e1d7aa7a22c58875b04b497793f59e92239597bcf8c83912e5b4b44eb6bcdfc",
    "0114_mb_release_disambiguation.sql": "a45600c10470c078df6410e5753bf74e8fa6ed77d40ca4f8a7be07e650418223",
    "0115_mb_release_group_title_prefix.sql": "67cf282f4f8758fab1592cff7fae52b7826aff73c9851714de56beab94fbb45a",
    "0116_mb_artist_title_indexes.sql": "5a64136fc9dbf54b571a707ee87e563c644fdc1e75f2ff73ff971a8223d0f72e",
    "0117_mb_search_album_pair.sql": "5b6f8fab903c6132683104c29a95636bf51683ed095b41e5152f667a978ebbc7",
    "0121_mb_title_confirmation.sql": "817ad0c5cd21f1769aaf2fe50fec32c4e59680d1f7246853a38315de36af4101",
    "0122_mb_search_edition.sql": "a19469cbf3384eca8eb491543efd20c51dea12cd6fb6e4ced26db9de48168805",
}
# Every object, as OBJECTS reads it, that the runner's ledger and the mirror migrations through each file make in an
# empty PostgreSQL 18 database. A bootstrap that stopped part way holds exactly these.
MIRROR_OBJECTS = {
    "0001_mb_mirror.sql": "eb8be3d53aebd132a73fdb9722193d47801752a4461d1cbd8da234789f488477",
    "0014_mb_import_resume_dlq.sql": "aabd5f350de5595c34b6d7c1e1c88d2bebc52335924f46101d9149dd93f62cd0",
    "0016_mb_track.sql": "bc67b3ba93e4dfbb4a5c91cb6e3a6087107bd56782e007424886e2c463569bcc",
    "0017_mb_replication_packet_ledger.sql": "b0192d46ab79c4fbfebe6a4d331954cee28ed1354241f9cca20563c08a71830b",
    "0030_mb_mirror_w6b.sql": "91b24cb337efc5611820a17af0f4fd265891b17eba62bb32bfb020da0829d458",
    "0064_mb_cc0_refresh_state.sql": "e5449f9a7588dcef8e4bb114ca72c29e3d27268c5b8db974056769fddecbedac",
    "0065_mb_mirror_slim.sql": "1a2422a02e254a8956f978c34d20dfb2cda8b6fa7be960883921459776498677",
    "0070_mb_recording_credits.sql": "2d1b36a2a7f3b1f5c2c7851126e42643d3983c84108e73d2eff32138a13a70e1",
    "0071_mb_url_link_indexes.sql": "8f8377be786498bc6f481b3a364525f5c9dd7947a4381395b46ce3cf4c958e4e",
    "0077_mb_search_views.sql": "0493e0184b4dd32008ed0413131423029ffe1d0d14872b875c7659fdeb7eee83",
    "0078_mb_suggest_indexes.sql": "fbe35fd2d4bde0fa2f85ad73321a2a7b540a97ce21956c5463ecd8f63811e38b",
    "0079_mb_drop_narrow_prefix_indexes.sql": "b0f859f3355024a794a06a2b05e0ae7eef80f090fa21278beed02bc7c14078b9",
    "0080_mb_release_artist_covering_index.sql": "b01d4e93453270f05409920bc32e29d3b33a3d98e5a0603d28e883dfc0315f7c",
    "0081_mb_search_track_next.sql": "82fed9b2bd4bf51532ca3353dc783c735e839c780493074c01a57dee4f68fa79",
    "0083_mb_search_track_swap.sql": "b01d4e93453270f05409920bc32e29d3b33a3d98e5a0603d28e883dfc0315f7c",
    "0086_mb_recording_credit.sql": "f8547ca081ed07f6197b16d95e885de40072c7f862c9d39b9fd1c4717624a5fd",
    "0087_mb_mirror_extras.sql": "dbfac54d26cb4f065d10c3350496dd2640f79b374019400406b95b90038f298b",
    "0088_mb_recording_display_title.sql": "33fa6973e6e68a76138483b70087e1b77248fe6ad20d7b5c3b85d2155b60a80e",
    "0091_mb_release_barcode.sql": "be3051fc1b52f37007e18e442360e160037e9e27f7a440d69aa7ab2675ecf679",
    "0097_mb_release_label_by_label.sql": "fdd5a5e9349c61f76106a83370e078a3e84f1193f81d69b9785f7c41e41eb1ae",
    "0100_mb_credit_and_year_indexes.sql": "d7535b7eefad1c64c1dd111e07c8b927909eea63bf44334b2f49cc4b561729a5",
    "0105_mb_track_title.sql": "d7535b7eefad1c64c1dd111e07c8b927909eea63bf44334b2f49cc4b561729a5",
    "0114_mb_release_disambiguation.sql": "d7535b7eefad1c64c1dd111e07c8b927909eea63bf44334b2f49cc4b561729a5",
    "0115_mb_release_group_title_prefix.sql": "e883b627f1f54dcca82aeb307ae25aaaa875c31e96bacc326b5bf0a4ce1d9497",
    "0116_mb_artist_title_indexes.sql": "1e88304943a89195db3f5c0364ffe0f95cb212720a9193b10686854d29092678",
    "0117_mb_search_album_pair.sql": "ee80d3ff3f76b08cda84b3aa341dd544a6d37e91d805f6e8b30291cc1efe83a9",
    "0121_mb_title_confirmation.sql": "abeb93d120858f3795c639dd63c9399bfe52790d402c9c298fb434cf9ddbde7c",
    "0122_mb_search_edition.sql": "3f582f02abb4fef47d090da30652b520fa9e058c1476c00ac8f1e7deaece95de",
}
DISK_CAP = 50 * 1024 ** 3
# titles-clear's export and clear each read or rewrite every titled row, and a mirror without the checkpoint table is
# read whole before it takes the seed. The server cancels such a statement at this limit; psql waits a minute
# longer, for connecting and its transaction's short statements.
TITLES_STATEMENT_LIMIT = 20 * 60
TITLES_CLIENT_LIMIT = TITLES_STATEMENT_LIMIT + 60
TITLE_CAP = 2 << 30
COPY_ESCAPES = str.maketrans({"\b": "\\b", "\f": "\\f", "\n": "\\n", "\r": "\\r", "\t": "\\t", "\v": "\\v",
                              "\\": "\\\\"})
TITLES = """SELECT l.gid,r.gid,m.position,t.position,t.name FROM track t JOIN medium m ON m.id=t.medium
    JOIN recording r ON r.id=t.recording JOIN release l ON l.id=m.release WHERE t.name<>r.name
    ORDER BY l.gid,m.position,t.position"""
GRANT = "title-release.json"
CAPACITY = "containers/mb-import/title-capacity.json"
EVIDENCE_AGE = 12 * 3600
EVIDENCE_SKEW = 600
# The volume metric can trail the moment it is read, so a report counts only from this long after the appliers'
# last write ended. An estimate: the metric's sample interval is unconfirmed.
EVIDENCE_LAG = 300
QUIET = "quiet.json"
# A dispatch's marker, from its start until a stop removes it, and the mirror steps' plan receipt.
ARMED = "armed"
STOP_EPOCH = "stop.epoch"
MIRROR_RECEIPT = "mirror-plan.json"
VOLUME = {"database": "nntunev2-mb", "branch": "main"}
MIRROR_METRICS = """SELECT json_build_object(
    'database', pg_catalog.current_database(),
    'database_bytes', pg_catalog.pg_database_size(pg_catalog.current_database()),
    'mb_track_bytes', pg_catalog.pg_total_relation_size('public.mb_track'),
    'archiver_failing', (SELECT coalesce(last_failed_time > coalesce(last_archived_time, '-infinity'), false)
                         FROM pg_catalog.pg_stat_archiver),
    'inactive_slots', (SELECT count(*) FROM pg_catalog.pg_replication_slots WHERE NOT active),
    'read_at', floor(extract(epoch FROM pg_catalog.now()))::bigint)"""
RUNNER = (".github/scripts/apply_migration.py", ".github/scripts/migration_history.py", "migrations/manifest.toml")
# The runner commits its ledger table in a transaction of its own, before the migration's. On a database without the
# ledger, a refused or interrupted first migration would leave only that table, and the database would never read as
# new again. There the runner's own statements run in one transaction.
WITH_LEDGER = """import os, sys
sys.path.insert(0, ".github/scripts")
import apply_migration as runner
file, applied_by, *record_only = sys.argv[1:]
try:
    sql, name, _, target = runner.compose(file, "migrations/manifest.toml", applied_by, bool(record_only),
                                          expect_database="postgres")
    runner.psql(runner.connection_env(os.environ["DATABASE_URL"]), runner.ddl_sql("postgres") + sql, True)
except runner.ApplyError as error:
    sys.exit(f"apply-migration: {error}" + (f" [{error.reason}]" if error.reason else ""))
print(f"apply-migration: {name} ({target}) recorded for {applied_by}")
"""
APPROVALS = "containers/mb-import/mirror-approvals.json"
SELF = "containers/mb-import/staging_replay_deploy.py"
MIRROR_MODES = ("mirror-plan", "mirror-record", "mirror-apply", "titles-clear")
COMPACT_WRITES = ("compact-activate", "compact-resume", "compact-retire", "compact-undo")
COMPACT_MODES = ("compact-pause", "compact-build", "compact-status", *COMPACT_WRITES)
ALL_LAYOUTS = frozenset(("row", "compact", "retired"))
ROW_ONLY = frozenset(("row",))
BEFORE_RETIRE = frozenset(("row", "compact"))
PACKED_ONLY = frozenset(("compact", "retired"))
COMMANDS: dict[str, tuple[bool, frozenset[str]]] = {
    "plan": (False, ROW_ONLY),
    "apply": (True, ROW_ONLY),
    "mirror-plan": (False, BEFORE_RETIRE),
    "mirror-record": (True, ROW_ONLY),
    "mirror-apply": (True, ROW_ONLY),
    "titles-clear": (True, BEFORE_RETIRE),
    "compact-pause": (False, ALL_LAYOUTS),
    "compact-status": (False, ALL_LAYOUTS),
    "compact-build": (False, ROW_ONLY),
    "compact-activate": (True, BEFORE_RETIRE),
    "compact-retire": (True, PACKED_ONLY),
    "compact-undo": (True, BEFORE_RETIRE),
    "compact-resume": (True, ALL_LAYOUTS),
}
COMPACT_STATE = "mb_pruned.mb_cc0_refresh_state"
COMPACT_MARKER = "mb_pruned.mb_cutover_active"
COMPACT_ARTIFACT = "mb_pruned.mb_build_artifact"
# A same-sequence title recheck can change either layout without changing SQLite publication state.
COMPACT_MATCH = f"""SELECT a.sha FROM {COMPACT_ARTIFACT} a, {CHECKPOINT} r, {COMPACT_STATE} p
    WHERE r.singleton AND p.singleton
      AND to_jsonb(a)->'checkpoint' = jsonb_build_array(r.sequence,r.schema_sequence,r.snapshot_sha256,
                                                       r.titles_sequence,r.revision)
      AND to_jsonb(a)->'checkpoint' = jsonb_build_array(p.sequence,p.schema_sequence,p.snapshot_sha256,
                                                       p.titles_sequence,p.revision)"""
# This standalone command cannot import the replay job. Pin the sorted live_projection.LINKS set.
COMPACT_LINKS_SHA = "028945c4fc74da6bbf8d214fa8195f6876196c5bbbfbe379f09700b5d55fd24d"
COMPACT_SQL = ("prune-mirror.sql", "compact-delta.sql")
# Serialize catalogue layout changes with ci/production-mb-reader.mjs.
COMPACT_GRANT_LOCK = "SELECT pg_advisory_xact_lock(392204, 164);"
# 70% of the included 10 GiB tier, less a 1 GiB WAL reserve and observed non-database use.
COMPACT_RELATION_CAP = 5_589_530_303
# The packed layout shows the row barcodes under its own overlay, so the two are equal exactly when each overlay entry
# equals the row's barcode, or is NULL where there is no row. That holds only while both layouts are at one checkpoint:
# after a switch, the overlay alone has the barcodes of new releases. An index probe for each entry, in key order.
BARCODE_LOST = """SELECT FROM (SELECT * FROM mb_pruned.delta_release_barcode ORDER BY release_mbid) d
                WHERE d.barcode IS DISTINCT FROM (
                    SELECT b.barcode FROM public.mb_release_barcode b WHERE b.release_mbid = d.release_mbid)"""
# The API switches layout once the marker commits, so its own role must first find a known release through each packed
# read. Plain names need no LIKE escapes and always use the trigram index. A long one matches few others.
COMPACT_PROOF = """DO $proof$
        DECLARE known record; printed record; credit record; titled record; confirmed boolean;
        BEGIN
            SELECT * INTO known FROM (
                SELECT r.mbid AS release, r.title, r.release_group_mbid AS release_group, a.mbid AS artist, a.name,
                       i.recording_mbid AS recording, i.isrc
                FROM public.mb_recording_isrc i JOIN public.mb_track t USING (recording_mbid)
                JOIN public.mb_release r ON r.mbid=t.release_mbid JOIN public.mb_artist a ON a.mbid=r.artist_mbid
                WHERE r.release_group_mbid IS NOT NULL
                  AND r.title COLLATE "C" ~ '^[0-9A-Za-z ]*[0-9A-Za-z]{3}[0-9A-Za-z ]*$'
                  AND a.name COLLATE "C" ~ '^[0-9A-Za-z ]*[0-9A-Za-z]{3}[0-9A-Za-z ]*$'
                  AND NOT EXISTS (SELECT FROM mb_pruned.delta_release d WHERE d.mbid=r.mbid)
                  AND NOT EXISTS (SELECT FROM mb_pruned.delta_artist d WHERE d.mbid=a.mbid)
                LIMIT 100) plain
            ORDER BY least(length(title), length(name)) DESC LIMIT 1;
            SELECT titles_sequence IS NOT DISTINCT FROM sequence INTO STRICT confirmed
            FROM public.mb_cc0_refresh_state WHERE singleton;
            IF EXISTS (""" + BARCODE_LOST + """)
            THEN RAISE EXCEPTION 'the packed layout lacks a barcode'; END IF;
            EXECUTE format('SET LOCAL ROLE %I', current_setting('nntune.compact_api_reader'));
            PERFORM s.sequence, (j ->> 'revision')::bigint
            FROM mb_pruned.mb_cc0_refresh_state s, to_jsonb(s) j
            WHERE s.singleton AND j ->> 'titles_sequence' = s.sequence::text AND j ->> 'revision' IS NOT NULL;
            IF FOUND <> confirmed THEN RAISE EXCEPTION 'the API reader cannot confirm packed titles'; END IF;
            -- Either table may be empty. The login then has to find no row, which still takes the right to look.
            SELECT * INTO printed FROM public.mb_release_barcode LIMIT 1;
            -- Policies may hide only some of the reader's rows from the view owner.
            IF (SELECT relrowsecurity FROM pg_class WHERE oid = 'public.mb_release_barcode'::regclass) THEN
                IF EXISTS (SELECT release_mbid, barcode FROM public.mb_release_barcode
                           EXCEPT SELECT release_mbid, barcode FROM mb_pruned.mb_release_barcode)
                THEN RAISE EXCEPTION 'the packed layout lacks a reader-visible barcode'; END IF;
            END IF;
            SELECT * INTO credit FROM public.mb_recording_credit c WHERE NOT EXISTS (
                SELECT FROM mb_pruned.delta_recording_credit d
                WHERE (d.recording_mbid, d.position) = (c.recording_mbid, c.position)) LIMIT 1;
            SELECT * INTO titled FROM public.mb_recording_display_title t WHERE NOT EXISTS (
                SELECT FROM mb_pruned.delta_recording_display_title d WHERE d.recording_mbid = t.recording_mbid) LIMIT 1;
            IF (known.name = (SELECT name FROM mb_pruned.mb_artist_lookup(ARRAY[known.artist]))
                AND known.title = (SELECT title FROM mb_pruned.mb_release_lookup(ARRAY[known.release]))
                AND known.recording = (SELECT mbid FROM mb_pruned.mb_recording_lookup(ARRAY[known.recording]))
                AND known.recording IN (SELECT recording_mbid FROM mb_pruned.mb_tracks_for_release(known.release))
                AND known.release IN (SELECT release_mbid FROM mb_pruned.mb_tracks_for_recording(known.recording))
                AND known.recording IN (SELECT recording_mbid FROM mb_pruned.mb_isrc_recordings(ARRAY[known.isrc]))
                AND known.isrc IN (SELECT mb_pruned.mb_recording_isrcs(known.recording))
                AND printed.barcode IS NOT DISTINCT FROM (SELECT barcode FROM mb_pruned.mb_release_barcode
                    WHERE release_mbid=printed.release_mbid)
                AND known.release IN (SELECT mb_pruned.mb_linked_releases(known.release_group, 'group'))
                AND known.artist IN (SELECT mbid FROM mb_pruned.mb_artist_like('%' || known.name || '%'))
                AND known.release IN (SELECT mb_pruned.mb_release_like('%' || known.title || '%'))
                AND EXISTS (SELECT FROM mb_pruned.mb_release_first('%', 1))) IS NOT TRUE  -- Reads the ranked pages.
                OR credit.credited_name IS DISTINCT FROM (SELECT c.credited_name FROM mb_pruned.mb_recording_credit c
                    WHERE (c.recording_mbid, c.position) = (credit.recording_mbid, credit.position))
                OR titled.title IS DISTINCT FROM (SELECT t.title FROM mb_pruned.mb_recording_display_title t
                    WHERE t.recording_mbid = titled.recording_mbid)
            THEN RAISE EXCEPTION 'the API reader cannot read the packed layout'; END IF;
            RESET ROLE;
        END
        $proof$;"""
MB = "c.relnamespace='public'::regnamespace AND left(c.relname,3)='mb_'"
# compact-delta.sql puts these two triggers on a row table, and they go with the packed copy. The mirror's schema leaves
# out exactly them, so that mirror-plan works beside a packed copy and any other trigger still changes the digest.
BARCODES_RETURN = ("CREATE TRIGGER barcodes_return AFTER UPDATE ON public.mb_cc0_refresh_state "
                   "FOR EACH ROW EXECUTE FUNCTION mb_pruned.mb_barcodes_return()")
RECORDINGS_RETURN = ("CREATE TRIGGER recordings_return AFTER UPDATE ON public.mb_cc0_refresh_state "
                     "FOR EACH ROW EXECUTE FUNCTION mb_pruned.mb_recordings_return()")
SCHEMA = f"""pg_catalog.encode(pg_catalog.sha256(pg_catalog.convert_to((
    SELECT string_agg(line, E'\n' ORDER BY line COLLATE "C") FROM (
    SELECT concat_ws('|','col',c.relname,a.attnum,a.attname,pg_catalog.format_type(a.atttypid,a.atttypmod),
        a.attnotnull,pg_catalog.pg_get_expr(d.adbin,d.adrelid)) line
    FROM pg_catalog.pg_class c JOIN pg_catalog.pg_attribute a ON a.attrelid=c.oid AND a.attnum>0 AND NOT a.attisdropped
    LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid=c.oid AND d.adnum=a.attnum WHERE {MB} AND c.relkind IN ('r','p')
    UNION ALL SELECT concat_ws('|','con',c.relname,o.conname,pg_catalog.pg_get_constraintdef(o.oid))
    FROM pg_catalog.pg_constraint o JOIN pg_catalog.pg_class c ON c.oid=o.conrelid WHERE {MB}
    UNION ALL SELECT concat_ws('|','idx',c.relname,pg_catalog.pg_get_indexdef(x.indexrelid))
    FROM pg_catalog.pg_index x JOIN pg_catalog.pg_class c ON c.oid=x.indrelid WHERE {MB}
    UNION ALL SELECT concat_ws('|','trg',c.relname,pg_catalog.pg_get_triggerdef(t.oid))
    FROM pg_catalog.pg_trigger t JOIN pg_catalog.pg_class c ON c.oid=t.tgrelid WHERE {MB} AND NOT t.tgisinternal
      AND pg_catalog.pg_get_triggerdef(t.oid) NOT IN ('{BARCODES_RETURN}', '{RECORDINGS_RETURN}')
    UNION ALL SELECT concat_ws('|','view',c.relname,c.reloptions,pg_catalog.pg_get_viewdef(c.oid))
    FROM pg_catalog.pg_class c WHERE {MB} AND c.relkind='v' AND c.relname='mb_search_edition'
    ) lines), 'UTF8')), 'hex')"""
# Whether relation c holds a row, read without scanning past the first. Only inside a CASE does PostgreSQL run it
# after the conditions that pick c.
FILLED = """(pg_catalog.xpath('/row/n/text()', pg_catalog.query_to_xml(pg_catalog.format(
    'SELECT count(*) n FROM (SELECT FROM %s LIMIT 1) s', c.oid::pg_catalog.regclass), false, true, '')))[1]::text = '1'"""
# A digest of every object some role made in this database, by kind and qualified name: initdb's own take OIDs below
# 16384. Sessions leave their temporary schemas behind, so those do not count. TOAST storage and the triggers
# PostgreSQL makes for constraints are named by OID, so they are left to the tables and constraints they belong to, as
# enum labels are left to their type. PostgreSQL names large objects by pg_largeobject, not by the catalog listing them.
OBJECTS = """pg_catalog.encode(pg_catalog.sha256(pg_catalog.convert_to(coalesce((
    SELECT string_agg(CASE WHEN c.relnamespace = 'pg_catalog'::pg_catalog.regnamespace AND c.relkind = 'r'
        AND NOT c.relisshared AND pg_catalog.has_table_privilege(c.oid, 'SELECT')
        AND EXISTS (SELECT FROM pg_catalog.pg_attribute a WHERE a.attrelid = c.oid AND a.attname = 'oid')
    THEN (pg_catalog.xpath('/row/s/text()', pg_catalog.query_to_xml(pg_catalog.format(
        'SELECT string_agg(l, pg_catalog.chr(10) ORDER BY l COLLATE "C") s FROM pg_catalog.%I x, '
        'pg_catalog.pg_identify_object(%s, x.oid, 0) i, pg_catalog.concat(i.type, ''|'', i.identity) l '
        'WHERE x.oid >= 16384%s', c.relname, CASE c.relname WHEN 'pg_largeobject_metadata'
            THEN 'pg_catalog.pg_largeobject'::pg_catalog.regclass::pg_catalog.oid ELSE c.oid END, CASE c.relname
            WHEN 'pg_namespace' THEN ' AND x.nspname !~ ''^pg_(toast_)?temp_[0-9]+$'''
            WHEN 'pg_class' THEN ' AND x.relnamespace <> ''pg_toast''::pg_catalog.regnamespace'
            WHEN 'pg_trigger' THEN ' AND NOT x.tgisinternal' WHEN 'pg_enum' THEN ' AND false' ELSE '' END),
        false, true, '')))[1]::text END, pg_catalog.chr(10) ORDER BY c.relname COLLATE "C")
    FROM pg_catalog.pg_class c), ''), 'UTF8')), 'hex')"""
NOTHING = hashlib.sha256(b"").hexdigest()
# The receipts' author on a mirror that the mirror steps built from a new database.
BOOTSTRAP = "mb-mirror-bootstrap"


class Refused(Exception):
    pass


class FirstCycleRunning(Refused):
    """The first catch-up outlived the wait; it keeps running under the unit's own start timeout."""


def require(condition, reason):
    if not condition:
        raise Refused(reason)


def command(*args: str, env: dict[str, str] = ENV, data: bytes | None = None, timeout: int = 30,
            cwd: Path | None = None, begin: AbstractContextManager[None] = nullcontext()) -> bytes:
    """Run a command and return its output. A write passes `begin=unstopped(...)`, held while the command starts."""
    with begin:
        process = subprocess.Popen(args, stdin=None if data is None else subprocess.PIPE, stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE, env=env, cwd=cwd)
    stdout, _ = finish(process, data, timeout)
    if process.returncode:
        raise Refused(f"{Path(args[0]).name}_failed")
    return stdout


def finish(process, data, timeout):
    """Feed and wait for a started command as subprocess.run does, killing it if the wait fails."""
    with process:
        try:
            return process.communicate(data, timeout=timeout)
        except BaseException:
            process.kill()
            raise


def parse(request: str):
    parts = request.split()
    require(len(parts) in (2, 3) and (parts[0] == "rollback" or parts[0] in COMMANDS), "invalid_request")
    mode, ref, *proof = parts
    require(re.fullmatch(r"[a-f0-9]{40}", ref), "invalid_ref")
    needs_plan = False if mode == "rollback" else COMMANDS[mode][0]
    require(needs_plan == bool(proof), "incorrect_plan_argument")
    if proof:
        require(re.fullmatch(r"[a-f0-9]{64}", proof[0]), "invalid_plan_digest")
    return mode, ref, proof[0] if proof else None


def revision(ref) -> Callable[[str], bytes]:
    git = ("git", "-C", str(DEPLOY), "-c", "core.hooksPath=/dev/null")
    command(*git, "fetch", "--depth=1", "--no-tags", REPOSITORY, "+refs/heads/main:refs/remotes/staging/main")
    require(command(*git, "rev-parse", "refs/remotes/staging/main").decode().strip() == ref, "ref_is_not_main")
    return lambda path: command(*git, "show", f"{ref}:{path}")


def connection(config, role) -> dict[str, str]:
    host = config["host"]
    require(re.fullmatch(r"[a-z0-9.-]+\.psdb\.cloud", host) and
            hashlib.sha256(host.encode()).hexdigest() == MIRROR_HOST_SHA, "unexpected_mirror_endpoint")
    user, password = (config[role][key] for key in ("user", "password"))
    require(bool(user and password) and all(c not in user + password for c in "\r\n\0"), "invalid_custody")
    return {**ENV, "PGHOST": host, "PGPORT": "5432", "PGDATABASE": "postgres",
            "PGUSER": user, "PGPASSWORD": password, "PGSSLMODE": "verify-full",
            "PGSSLROOTCERT": "/etc/ssl/certs/ca-certificates.crt", "PGCONNECT_TIMEOUT": "8",
            "PGGSSENCMODE": "disable"}


def sql(env: dict[str, str], statement: str, *, variables: tuple[str, ...] = (),
        begin: AbstractContextManager[None] = nullcontext(), timeout: int = 30) -> str:
    return command("psql", "-XAtqw", "-v", "ON_ERROR_STOP=1", *variables, env=env,
                   data=statement.encode(), begin=begin, timeout=timeout).decode().strip()


def mirror_state(env, entries=None):
    """An imported mirror's checkpoint: its row, "" without one, or "absent" without its table. Only the mirror steps,
    which pass the manifest's mirror `entries`, accept a database nothing was imported into: see new_state."""
    database, imported = sql(env, f"""BEGIN READ ONLY; SET LOCAL statement_timeout='5s';
        SET LOCAL search_path = pg_catalog;
        SELECT current_database(), EXISTS (SELECT FROM pg_catalog.pg_class c
            WHERE CASE WHEN c.oid = pg_catalog.to_regclass('public.mb_import_cursor') THEN {FILLED} END);
        ROLLBACK;""").split("|")
    require(database == "postgres", "unexpected_mirror_database")
    if imported != "t":
        require(entries is not None, "mirror_not_imported")
        return new_state(env, entries)
    result = sql(env, f"""BEGIN READ ONLY; SET LOCAL statement_timeout='5s';
        SELECT current_database(), {CURSORS}, to_regclass('{CHECKPOINT}') IS NOT NULL;
        ROLLBACK;""")
    require(result in (f"postgres|{CURSOR_SHA}|f", f"postgres|{CURSOR_SHA}|t"), "unexpected_mirror_database")
    if result.endswith("|f"):
        return "absent"
    return sql(env, f"""BEGIN READ ONLY; SET LOCAL statement_timeout='5s';
        SELECT sequence,schema_sequence,snapshot_sha256 FROM {CHECKPOINT} WHERE singleton;
        ROLLBACK;""")


def new_state(env, entries):
    """ "new" for a database holding nothing any role made, or exactly the objects of the mirror migrations that
    bootstrap steps applied and none of their rows but 0001's import state; "seeded" once the bootstrap seeded the
    checkpoint. A database without mirror tables, or with an empty checkpoint, may hold anything, so neither reads as
    new by itself."""
    objects, filled, ledger = sql(env, f"""BEGIN READ ONLY; SET LOCAL statement_timeout='15s';
        SET LOCAL search_path = pg_catalog;
        SELECT {OBJECTS}, (SELECT string_agg(c.relname, ' ') FROM pg_catalog.pg_class c
                        WHERE CASE WHEN {MB} AND c.relkind IN ('r','p') THEN {FILLED} END),
            pg_catalog.to_regclass('public.schema_migrations') IS NOT NULL AND
            pg_catalog.to_regclass('public.mb_import_state') IS NOT NULL;
        ROLLBACK;""").split("|")
    if objects == NOTHING:
        return "new"
    filled = set(filled.split())
    require(ledger == "t" and filled <= {"mb_import_state", "mb_cc0_refresh_state"}, "unexpected_mirror_database")
    authored, untouched = sql(env, f"""BEGIN READ ONLY; SET LOCAL statement_timeout='5s';
        SELECT (SELECT bool_and(applied_by ~ '^{BOOTSTRAP} [a-f0-9]{{40}}$') FROM public.schema_migrations),
            (SELECT count(*) FROM public.mb_import_state WHERE id = 1 AND last_packet = 0 AND last_applied_at IS NULL);
        ROLLBACK;""").split("|")
    seeded = "mb_cc0_refresh_state" in filled
    plan = mirror_plan(env, entries)
    require(authored == "t" and untouched == "1" and not plan["record"] and
            objects == MIRROR_OBJECTS.get(plan["schema"]) and
            (not seeded or sql(env, f"""BEGIN READ ONLY; SET LOCAL statement_timeout='5s';
                SELECT sequence,schema_sequence,snapshot_sha256 FROM {CHECKPOINT} WHERE singleton;
                ROLLBACK;""") == BASELINE), "unexpected_mirror_database")
    return "seeded" if seeded else "new"


def moved(env):
    """Whether a mirror without the checkpoint table once had it, so may be past the seed: a receipt for the table's
    migration, or a row that replay or the export refresh stamped with a packet's time, which is later than the seed's,
    where the import stamps its dump's. Moves that only deleted rows leave no trace; replay then stops at the first
    packet that needs a deleted row."""
    ledger = sql(env, "SELECT to_regclass('public.schema_migrations') IS NOT NULL;") == "t"
    receipts = sql(env, """BEGIN READ ONLY; SET LOCAL statement_timeout='5s';
        SELECT file FROM public.schema_migrations; ROLLBACK;""").split() if ledger else []
    later = " OR ".join(f"EXISTS (SELECT FROM public.mb_{name} WHERE updated_at > '{PUBLISHED}')" for name in TABLES)
    return any(file >= Path(MIGRATION).name for file in receipts) or sql(env, f"""BEGIN READ ONLY;
        SET LOCAL statement_timeout='{TITLES_STATEMENT_LIMIT}s'; SELECT {later}; ROLLBACK;""",
        timeout=TITLES_CLIENT_LIMIT) != "f"


def source_state(remote: str):
    file = WORK / "source.sqlite"
    if remote == "absent":
        with file.open("rb") as source:
            require(hashlib.file_digest(source, "sha256").hexdigest() == BASELINE_FILE_SHA, "baseline_digest_mismatch")
    with closing(sqlite3.connect(f"{file.as_uri()}?mode=ro", uri=True)) as db:
        db.execute("PRAGMA trusted_schema=OFF")
        seq, digest, outbox = db.execute("SELECT seq,digest,length(sql) FROM state").fetchone()
    local = f"{seq}|31|{digest}"
    if local != remote:
        next_packet = remote.split("|")
        require((remote == "absent" and local == BASELINE) or
                (len(next_packet) == 3 and next_packet[1] == "31" and seq == int(next_packet[0]) + 1 and outbox),
                "source_checkpoint_diverged")
    return local


def free(path):
    disk = os.statvfs(path)
    return disk.f_bavail * disk.f_frsize


def titles_confirmed(env):
    return sql(env, f"SELECT titles_sequence=sequence FROM {CHECKPOINT} WHERE singleton;") == "t"


def pending_titles(local: str, env: dict[str, str]) -> dict[str, str | int] | None:
    with closing(sqlite3.connect(f"{(WORK / 'source.sqlite').as_uri()}?mode=ro", uri=True)) as db:
        db.execute("PRAGMA trusted_schema=OFF")
        if not db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='track_title'").fetchone():
            return None
        published = db.execute("SELECT state FROM track_title").fetchone()[0] == "published"
        if published and titles_confirmed(env):
            return None
        if db.execute("SELECT 1 FROM track WHERE name IS NULL LIMIT 1").fetchone():
            require(not published, "track_titles_unnamed")
            return None
        digest, rows, size = hashlib.sha256(local.encode()), 0, 0
        for release, recording, medium, track, name in db.execute(TITLES):
            line = "\t".join((release.lower(), recording.lower(), str(int(medium)), str(int(track)),
                              name.translate(COPY_ESCAPES))).encode() + b"\n"
            digest.update(line)
            rows, size = rows + 1, size + len(line)
    require(size + (1 << 20) <= TITLE_CAP, "title_backfill_too_large")
    require(free(WORK) >= 2 * size, "insufficient_host_headroom")
    return {"checkpoint": local, "titles": rows, "title_bytes": size, "title_digest": digest.hexdigest()}


def title_state() -> str:
    with closing(sqlite3.connect(f"{(WORK / 'source.sqlite').as_uri()}?mode=ro", uri=True)) as db:
        db.execute("PRAGMA trusted_schema=OFF")
        if db.execute("PRAGMA user_version").fetchone()[0] == 2:
            return "cleared"
        return cast(str, db.execute("SELECT state FROM track_title").fetchone()[0])


def compact_links():
    with closing(sqlite3.connect(f"{(WORK / 'source.sqlite').as_uri()}?mode=ro", uri=True)) as db:
        db.execute("PRAGMA trusted_schema=OFF")
        if not db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='projection_link'").fetchone():
            return None
        rows = cast(list[tuple[str]], db.execute("SELECT gid FROM projection_link ORDER BY gid").fetchall())
        links = "\n".join(gid for gid, in rows)
        return hashlib.sha256(links.encode()).hexdigest()


def prepare_cleared_store(migrator: dict[str, str]):
    # A downgrade also leaves format 2 if the mirror transaction failed. Only upgrade after proving it committed.
    require(sql(migrator, "SELECT NOT EXISTS (SELECT FROM public.mb_track WHERE title IS NOT NULL);",
                timeout=TITLES_CLIENT_LIMIT) == "t", "track_titles_unchecked")
    store = WORK / "source.sqlite"
    with closing(sqlite3.connect(f"{store.as_uri()}?mode=rw", uri=True)) as db, db:
        db.execute("PRAGMA trusted_schema=OFF")
        db.execute("PRAGMA synchronous=EXTRA")
        with unstopped("stopped_during_compact_step"):
            db.execute("BEGIN IMMEDIATE")
        require(cast(int, db.execute("PRAGMA user_version").fetchone()[0]) == 2, "unknown_store_format")
        db.execute("ALTER TABLE track ADD COLUMN name TEXT")
        journal = Path(f"{store}-journal")
        if journal.exists():
            owner = store.stat()
            os.chown(journal, owner.st_uid, owner.st_gid)
        db.execute("CREATE TABLE track_title (since INTEGER NOT NULL, state TEXT NOT NULL "
                   "CHECK (state IN ('unchecked','untitled','published')))")
        db.execute("INSERT INTO track_title SELECT seq, 'untitled' FROM state")
        db.execute("PRAGMA user_version=3")


def titles_published():
    return title_state() == "published"


def job_code(read):
    return hashlib.sha256(json.dumps(
        [hashlib.sha256(read(source)).hexdigest() for source in MODULES.values()]).encode()).hexdigest()


def count(value):
    return type(value) is int and value >= 0


def matching(pattern):
    return lambda value: isinstance(value, str) and re.fullmatch(pattern, value) is not None


def flag(value):
    return type(value) is bool


EVIDENCE = {
    "titles": {"ref": matching(r"[a-f0-9]{40}"), "job_code": matching(r"[a-f0-9]{64}"),
               "checkpoint": matching(r"[0-9]+\|31\|[a-f0-9]{64}"), "titles": count, "title_bytes": count,
               "title_digest": matching(r"[a-f0-9]{64}")},
    "mirror": {"database": matching(r"[a-z0-9_-]+"), "database_bytes": count, "mb_track_bytes": count,
               "archiver_failing": flag, "inactive_slots": count, "read_at": count, "pinned_host": flag},
    "volume": {"database": matching(r"[a-z0-9_-]+"), "branch": matching(r"[a-z0-9_-]+"),
               "identity": matching(r"[a-f0-9]{64}"), "capacity_bytes": count, "used_bytes": count, "read_at": count},
}


def evidence(report, now, settled=0):
    """Why a preflight report cannot vouch for its titles at `now` on a mirror the appliers last wrote before
    `settled`: missing, malformed, foreign or stale parts."""
    reasons = []
    for name, fields in EVIDENCE.items():
        value = report.get(name)
        if value is None:
            reasons.append(f"missing_evidence:{name}")
        elif not (isinstance(value, dict) and value.keys() == fields.keys()
                  and all(valid(value[key]) for key, valid in fields.items())):
            reasons.append(f"malformed_evidence:{name}")
    if reasons:
        return reasons
    mirror, volume = report["mirror"], report["volume"]
    read = (mirror["read_at"], volume["read_at"])
    return [reason for reason, failed in (
        ("unexpected_mirror_endpoint", not mirror["pinned_host"] or mirror["database"] != "postgres"),
        ("unexpected_volume", {key: volume[key] for key in VOLUME} != VOLUME),
        ("stale_evidence", now - min(read) > EVIDENCE_AGE or max(read) > now + EVIDENCE_SKEW or min(read) < settled + EVIDENCE_LAG),
        ("unpaired_evidence", abs(read[0] - read[1]) > EVIDENCE_SKEW),
    ) if failed]


def room(titles, mirror, volume):
    """Why the volume cannot take publishing these titles and clearing them again, and the bytes compared."""
    # On PostgreSQL 18.7 with WAL archiving stalled, publishing, a checkpoint and clearing peaked at up to 2.48
    # times mb_track (titles 8% of it). That held no checkpoint mid-publish; on a table larger than
    # max_wal_size, only an archiver that keeps up bounds the WAL.
    need = 3 * mirror["mb_track_bytes"] + 4 * titles["title_bytes"]
    free = volume["capacity_bytes"] - volume["used_bytes"]
    reasons = [reason for reason, failed in (
        ("title_backfill_too_large", titles["title_bytes"] + (1 << 20) > TITLE_CAP),
        ("wal_archiving_failing", mirror["archiver_failing"]),
        ("replication_slot_retains_wal", mirror["inactive_slots"] > 0),
        ("insufficient_mirror_headroom", need > free),
    ) if failed]
    return reasons, need, free


def live_mirror(env):
    return json.loads(sql(env, f"BEGIN READ ONLY; SET LOCAL statement_timeout='15s'; {MIRROR_METRICS}; ROLLBACK;"))


def capacity(read, migrator, titles, settled, volume):
    """The planned ref of the committed preflight report that vouches for exactly these titles on this mirror now,
    measured on the volume `volume` names."""
    # A database and branch of the same name in another organization read alike, so only the host's own pin, never
    # the report, says which organization's volume counts.
    require(matching(r"[a-f0-9]{64}")(volume), "volume_unpinned")
    try:
        report = json.loads(read(CAPACITY))
    except Refused:
        raise Refused("capacity_proof_missing") from None
    except ValueError:
        raise Refused("capacity_proof_malformed") from None
    require(isinstance(report, dict) and report.get("verdict") == "pass", "capacity_proof_malformed")
    # A report read before every earlier write ended misses what a failed one left behind.
    reasons = evidence(report, int(time.time()), settled)
    require(not any(reason.startswith(("missing_", "malformed_")) for reason in reasons), "capacity_proof_malformed")
    require(report["volume"]["identity"] == volume, "unexpected_volume")
    if reasons:
        raise Refused(reasons[0])
    require({**report["titles"], "ref": titles["ref"]} == titles, "capacity_proof_mismatch")
    live = live_mirror(migrator)
    # Whatever the mirror grew since the report was read is no longer free.
    grown = max(0, live["database_bytes"] - report["mirror"]["database_bytes"])
    reasons, _, _ = room(titles, live, {**report["volume"], "used_bytes": report["volume"]["used_bytes"] + grown})
    if reasons:
        raise Refused(reasons[0])
    return report["titles"]["ref"]


def runtime_role(env, migrator, check_grants=False):
    privileges = "true"
    if check_grants:
        names = ",".join(f"'public.mb_{name}'" for name in TABLES)
        privileges = f"""(SELECT bool_and(has_table_privilege(name, privilege))
            FROM unnest(ARRAY[{names}]) name CROSS JOIN unnest(ARRAY['SELECT','INSERT','UPDATE','DELETE']) privilege)"""
    result = sql(env, f"""BEGIN READ ONLY; SET LOCAL statement_timeout='5s';
        SELECT current_user,
            has_database_privilege(current_database(),'TEMP') AND
            has_schema_privilege('public','USAGE') AND
            NOT has_database_privilege(current_database(),'CREATE') AND
            NOT has_schema_privilege('public','CREATE') AND
            NOT pg_has_role(current_user, :'migrator', 'MEMBER') AND
            NOT (SELECT rolsuper OR rolcreaterole OR rolcreatedb OR rolbypassrls OR rolreplication
                 FROM pg_catalog.pg_roles WHERE rolname=current_user) AND
            NOT EXISTS (SELECT FROM pg_catalog.pg_class WHERE relnamespace='public'::regnamespace
                        AND left(relname,3)='mb_'
                        AND relowner=(SELECT oid FROM pg_catalog.pg_roles WHERE rolname=current_user))
            AND {privileges};
        ROLLBACK;""", variables=("-v", f"migrator={migrator}"))
    role, _, ready = result.partition("|")
    require(role and ready == "t", "replay_role_not_scoped")
    return role


def migrate(env, remote, role, read):
    migration = read(MIGRATION)
    require(hashlib.sha256(migration).hexdigest() == MIGRATION_SHA, "unexpected_migration")
    create = migration.decode() if remote == "absent" else ""
    seed = SEED if create else ""
    tables = ",".join(f"public.mb_{name}" for name in TABLES)
    sql(env, f"""BEGIN; SET LOCAL lock_timeout='10s'; SET LOCAL statement_timeout='15s';
        LOCK TABLE public.mb_import_cursor IN SHARE MODE;
        DO $$ BEGIN IF current_database() <> 'postgres' OR ({CURSORS}) IS DISTINCT FROM '{CURSOR_SHA}'
            THEN RAISE EXCEPTION 'unexpected staging mirror'; END IF; END $$;
        {create}
        {seed}
        GRANT SELECT, INSERT, UPDATE, DELETE ON {tables} TO :"replay_role";
        GRANT SELECT, UPDATE ON {CHECKPOINT} TO :"replay_role";
        {READERS}
        COMMIT;""", variables=("-v", f"replay_role={role}"), begin=unstopped("stopped_during_apply"))
    print(f"committed {'the mirror checkpoint and ' if create else ''}the replay role's and readers' grants")


# Readers print a release's own track titles only while the checkpoint row says the writer confirmed them, and no
# default privilege covers that row. So every apply gives each role that can read mb_track's titles (a table-level
# SELECT; column grants do not count) SELECT on the checkpoint, leaving out the owner, PUBLIC and the replay role,
# which holds its own grant. Repeat the search view grant for readers added after the mirror was built.
READERS = f"""SELECT pg_catalog.format('GRANT SELECT ON {CHECKPOINT} TO %s',
            pg_catalog.string_agg(DISTINCT x.grantee::pg_catalog.regrole::text, ','))
        FROM pg_catalog.pg_class c, pg_catalog.aclexplode(c.relacl) x
        WHERE c.oid = 'public.mb_track'::pg_catalog.regclass AND x.privilege_type = 'SELECT'
          AND x.grantee NOT IN (0, c.relowner) AND x.grantee <> :'replay_role'::pg_catalog.regrole
        HAVING count(*) > 0 \\gexec
        SELECT pg_catalog.format('GRANT SELECT ON public.mb_search_edition TO %s',
            pg_catalog.string_agg(DISTINCT x.grantee::pg_catalog.regrole::text, ','))
        FROM pg_catalog.pg_class c, pg_catalog.aclexplode(c.relacl) x
        WHERE c.oid = pg_catalog.to_regclass('public.mb_search_track') AND x.privilege_type = 'SELECT'
          AND pg_catalog.to_regclass('public.mb_search_edition') IS NOT NULL
          AND x.grantee NOT IN (0, c.relowner) AND x.grantee <> :'replay_role'::pg_catalog.regrole
        HAVING count(*) > 0 \\gexec"""


def seed(env):
    """Seed a bootstrapped mirror's checkpoint before anything is imported, so no imported mirror lacks one."""
    sql(env, f"""BEGIN; SET LOCAL lock_timeout='10s'; SET LOCAL statement_timeout='15s';
        LOCK TABLE public.mb_import_cursor, public.mb_import_state, {CHECKPOINT} IN SHARE MODE;
        DO $$ BEGIN IF current_database() <> 'postgres' OR EXISTS (SELECT FROM public.mb_import_cursor)
            OR EXISTS (SELECT FROM {CHECKPOINT}) OR NOT EXISTS (SELECT FROM public.mb_import_state
                WHERE id = 1 AND last_packet = 0 AND last_applied_at IS NULL)
            THEN RAISE EXCEPTION 'mirror is not new'; END IF; END $$;
        {SEED}
        COMMIT;""", begin=unstopped("stopped_during_mirror_step"))


def publish(path: Path, content: bytes, mode: int = 0o644):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as target:
        temporary = Path(target.name)
        try:
            target.write(content)
            target.flush()
            os.fchmod(target.fileno(), mode)
            os.fsync(target.fileno())
            temporary.replace(path)
        finally:
            temporary.unlink(missing_ok=True)


def stop():
    (CODE / GRANT).unlink(missing_ok=True)
    if (UNITS / TIMER).exists():
        command("systemctl", "disable", "--now", TIMER)
    if (UNITS / SERVICE).exists():
        command("systemctl", "stop", SERVICE)


def unit_off(unit):
    output = command("systemctl", "show", "--property=ActiveState,UnitFileState,Job", unit).decode().splitlines()
    inactive = {"ActiveState=inactive", "ActiveState=failed"}.intersection(output)
    enabled = {"UnitFileState=enabled", "UnitFileState=enabled-runtime"}.intersection(output)
    # A start job queued behind its ordering dependencies leaves the unit inactive.
    return bool(inactive) and not enabled and "Job=" in output


def settled(migrator, role):
    """The mirror time from which nothing has written the mirror: when a plan or apply first saw its current
    count of row writes with no session of the replay role open. An apply or mirror step that writes ends it."""
    # A job killed mid-statement leaves its session writing until that statement ends. The count includes
    # aborted writes and holds a session's writes once it closes. Unit state cannot stand in: systemd frees a
    # finished unit that nothing references, and the record of that run with it.
    for _ in range(5):
        sessions, now, writes, tracked = sql(migrator, """BEGIN READ ONLY; SET LOCAL statement_timeout='5s';
            SELECT count(*) FILTER (WHERE usename = :'role'), floor(extract(epoch FROM now()))::bigint,
                   (SELECT coalesce(sum(n_tup_ins + n_tup_upd + n_tup_del), 0)
                    FROM pg_catalog.pg_stat_user_tables WHERE schemaname = 'public'),
                   current_setting('track_counts')
            FROM pg_catalog.pg_stat_activity;
            ROLLBACK;""", variables=("-v", f"role={role}")).split("|")
        if sessions == "0":
            break
        time.sleep(1)
    else:
        raise Refused("replay_still_writing")
    require(tracked == "on", "write_counts_untracked")
    record = DEPLOY / QUIET
    try:
        quiet = json.loads(record.read_bytes())
    except (OSError, ValueError):
        quiet = None
    if not (isinstance(quiet, dict) and quiet.get("writes") == writes):
        quiet = {"since": int(now), "writes": writes}
        publish(record, json.dumps(quiet).encode(), 0o600)
    return quiet["since"]


def check_credentials():
    for path in ("/home/ubuntu/secure-drop/metabrainz.env", "/etc/nntunev2/mb-replay-alert.url",
                 "/etc/nntunev2/musicbrainz-signing.gpg"):
        require(Path(path).is_file(), "missing_host_credential")


def install(read, runtime, titles, *, compact=False, start=True):
    grant = CODE / GRANT
    grant.unlink(missing_ok=True)
    files = {CODE / name: (read(source), 0o755 if name == "live_alert.py" else 0o644)
             for name, source in MODULES.items()}
    for name in (SERVICE, TIMER):
        unit = read(f"containers/mb-import/{name}").replace(b"/opt/nntunev2/mb-import/", str(CODE).encode() + b"/")
        files[UNITS / name] = unit, 0o644
    def quoted(value):
        return '"' + value.replace("\\", "\\\\").replace('"', '\\"') + '"'
    env_file = "".join(f"{key}={quoted(value)}\n" for key, value in runtime.items() if key.startswith("PG"))
    if compact:
        env_file += "MB_MIRROR_LAYOUT=compact\n"
    files[Path("/etc/nntunev2/mb-replay.env")] = env_file.encode(), 0o600
    # Only the journal shows that this apply's cycle ran. A start that fails on a dependency, like a cycle that
    # finds the replay lock held, leaves the unit inactive, and systemd may free a finished unit's record.
    cursor = command("journalctl", "--lines=0", "--show-cursor", "--quiet").decode().removeprefix("-- cursor: ").strip()
    # Installing takes moments, so it runs whole under the stop lock. A stop so finds none of this install
    # written, or all of it with its first cycle queued, which the stop cancels or stops.
    with unstopped("stopped_during_apply"):
        CODE.mkdir(mode=0o755, parents=True, exist_ok=True)
        for path, (content, mode) in files.items():
            publish(path, content, mode)
        command("systemctl", "daemon-reload")
        if not start:
            return
        if titles:
            # The job publishes titles only while a grant matches the exact rows it is about to write
            # to this target, so only this first cycle can publish them.
            target = [runtime["PGHOST"], runtime["PGDATABASE"]]
            publish(grant, json.dumps({**{key: titles[key] for key in ("title_digest", "titles", "title_bytes")},
                                       "target": target, "expires": int(time.time()) + START_TIMEOUT + 60}).encode())
        # Queued under the stop lock, so a later stop cancels or stops this cycle and none starts after it.
        command("systemctl", "start", "--no-block", SERVICE)
    try:
        deadline = time.monotonic() + START_TIMEOUT
        while not unit_off(SERVICE):
            # Stopping now could interrupt a SQLite write and leave a hot journal that the
            # read-only plan cannot open. The timer is still disabled, so let the cycle finish.
            if time.monotonic() > deadline:
                raise FirstCycleRunning("first_cycle_still_running")
            time.sleep(2)
        require((DEPLOY / ARMED).exists(), "stopped_during_apply")
        state = command("systemctl", "show", "--property=ActiveState", SERVICE).decode().split()
        require("ActiveState=inactive" in state, "first_cycle_failed")
        # The job reports each cycle it runs on one line, which journald can store a moment after the unit stops.
        # An earlier boot's entries can sort after the cursor by their clock, so only this boot's count.
        for _ in range(5):
            journal = command("journalctl", "--boot", f"--after-cursor={cursor}", f"--unit={SERVICE}", "--output=cat",
                              "--quiet")
            if any(cycle_report(line) for line in journal.splitlines()):
                break
            time.sleep(1)
        else:
            raise Refused("first_cycle_did_not_run")
    finally:
        grant.unlink(missing_ok=True)


def cycle_report(line):
    """Whether a journal line is the report the replay job prints for each cycle it runs."""
    try:
        report = json.loads(line)
    except ValueError:
        return False
    return isinstance(report, dict) and report.get("job") == "mb-live-replay"


def mirror_entries(read):
    entries = [(entry["file"], entry["sha256"]) for entry in
               tomllib.loads(read("migrations/manifest.toml").decode())["migration"] if entry["target"] == "mirror"]
    for file, digest in entries:
        require(hashlib.sha256(read(f"migrations/{file}")).hexdigest() == digest, "manifest_mismatch")
    return entries


def mirror_plan(env, entries):
    # A fixed search_path keeps deparsed names (public.gin_trgm_ops) independent of the role's default.
    exists, seeded, schema, size, largest = sql(env, f"""BEGIN READ ONLY; SET LOCAL statement_timeout='15s';
        SET LOCAL search_path = pg_catalog;
        SELECT to_regclass('public.schema_migrations') IS NOT NULL,
            (SELECT count(*) FROM public.mb_import_state WHERE id = 1), {SCHEMA},
            pg_catalog.pg_database_size(current_database()),
            (SELECT max(pg_catalog.pg_total_relation_size(c.oid)) FROM pg_catalog.pg_class c
             WHERE {MB} AND c.relkind='r');
        ROLLBACK;""").split("|")
    rows = sql(env, """BEGIN READ ONLY; SET LOCAL statement_timeout='5s';
        SELECT file || ' ' || sha256 FROM public.schema_migrations ORDER BY file COLLATE "C";
        ROLLBACK;""") if exists == "t" else ""
    recorded = [tuple(row.split(" ")) for row in rows.splitlines()]
    files = [file for file, _ in entries]
    state = next((file for file in files[max(len(recorded) - 1, 0):] if MIRROR_SCHEMA.get(file) == schema), None)
    require(state in files, "unexpected_mirror_schema")
    require(seeded == "1", "import_state_singleton_missing")
    done = files.index(state) + 1
    require(recorded == entries[:len(recorded)] and len(recorded) <= done, "ledger_does_not_match_schema")
    require(all(file in MIRROR_SCHEMA for file in files[done:]), "unpinned_mirror_migration")
    require(int(size) + int(largest) <= DISK_CAP, "insufficient_disk_headroom")
    return {"schema": state, "recorded": recorded, "record": entries[len(recorded):done],
            "apply": entries[done:], "database_bytes": int(size), "largest_table_bytes": int(largest)}


def apply_migration(read, ref, env, file, record_only, author="mb-mirror-migrate"):
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        for path in (*RUNNER, f"migrations/{file}"):
            (root / path).parent.mkdir(parents=True, exist_ok=True)
            (root / path).write_bytes(read(path))
        user, password = (urllib.parse.quote(env[key], safe="") for key in ("PGUSER", "PGPASSWORD"))
        url = f"postgresql://{user}:{password}@{env['PGHOST']}:5432/postgres?sslmode=verify-full"
        args = ["python3", "-E", "-s", "-B", ".github/scripts/apply_migration.py", "--file", f"migrations/{file}",
                "--applied-by", f"{author} {ref}", "--expect-database", "postgres"]
        if sql(env, "SELECT to_regclass('public.schema_migrations') IS NOT NULL;") != "t":
            args = ["python3", "-E", "-s", "-B", "-c", WITH_LEDGER, f"migrations/{file}", f"{author} {ref}"]
        with unstopped("stopped_during_mirror_step"):
            runner = subprocess.Popen(args + (["--record-only"] if record_only else []), stdout=subprocess.PIPE,
                                      stderr=subprocess.PIPE, text=True, env={**ENV, "DATABASE_URL": url}, cwd=root)
        print("".join(finish(runner, None, 300)).strip())
        require(runner.returncode == 0, f"runner_refused_{file}")


def quiet(migrator, remote, entries):
    for unit in (SERVICE, TIMER, "nntunev2-mb-refresh.service", "nntunev2-mb-refresh.timer"):
        require(unit_off(unit), "competing_service_active")
    require(remote is None or mirror_state(migrator, entries) == remote, "replay_checkpoint_moved")


def approved(read, mode, digest, planned_ref):
    def unique(pairs):
        keys = [key for key, _ in pairs]
        require(len(keys) == len(set(keys)), "invalid_approvals")
        return dict(pairs)
    document = json.loads(read(APPROVALS), object_pairs_hook=unique)
    require(isinstance(document, dict) and set(document) == {"approvals"} and
            isinstance(document["approvals"], list), "invalid_approvals")
    fields = {"mode", "plan", "ref", "verdict", "model", "reference"}
    for item in document["approvals"]:
        require(isinstance(item, dict) and set(item) == fields and all(isinstance(v, str) for v in item.values())
                and item["mode"] in (*MIRROR_MODES[1:], "titles") and re.fullmatch(r"[a-f0-9]{64}", item["plan"])
                and re.fullmatch(r"[a-f0-9]{40}", item["ref"]) and item["verdict"] == "approve"
                and item["model"].strip() and item["reference"].strip(), "invalid_approvals")
    return any(item["mode"] == mode and item["plan"] == digest and planned_ref in (None, item["ref"])
               for item in document["approvals"])


def applier_locks():
    stack = ExitStack()
    for path, unit in zip(APPLIER_LOCKS, (SERVICE, "nntunev2-mb-refresh.service")):
        if not path.parent.is_dir():
            state = command("systemctl", "show", "--property=LoadState", unit).decode().strip()
            require(state == "LoadState=not-found", "applier_lock_unavailable")
        else:
            handle = stack.enter_context(path.open("a"))
            os.fchown(handle.fileno(), path.parent.stat().st_uid, path.parent.stat().st_gid)
            try:
                fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                stack.close()
                raise Refused("applier_running") from None
    return stack


def mirror(mode, ref: str, proof, read, migrator: dict[str, str], epoch: str = "", *, compact_active: bool = False):
    receipt = DEPLOY / MIRROR_RECEIPT
    issued = {"nonce": os.urandom(16).hex(), "ref": ref}
    if mode != "mirror-plan":
        with unstopped("stopped_during_mirror_step"):
            require(receipt.is_file(), "stale_plan: run mirror-plan")
            issued = cast(dict[str, str], json.loads(receipt.read_text()))
            require(issued.get("epoch") == epoch and proof == issued["plan"], "stale_plan: run mirror-plan")
            receipt.unlink()
        # These steps write, so a later capacity report must wait for the mirror to settle again.
        (DEPLOY / QUIET).unlink(missing_ok=True)
    with applier_locks():
        if compact_active:
            active, original, candidate = compact_status(migrator)
            require(active and original is not None and original == candidate, "checkpoints_differ")
        locked_mirror(mode, ref, read, migrator, issued, receipt, epoch)


def locked_mirror(mode, ref, read, migrator: dict[str, str], issued: dict[str, str], receipt, epoch: str):
    entries = mirror_entries(read)
    quiet(migrator, None, entries)
    remote = mirror_state(migrator, entries)
    # Only apply creates an imported mirror's checkpoint, seeded; these steps would leave it empty.
    require(remote != "absent", "mirror_checkpoint_absent")
    owner = sql(migrator, "SELECT current_user;")
    if remote == "new" and sql(migrator, "SELECT to_regclass('public.mb_import_state') IS NULL;") == "t":
        require(all(file in MIRROR_SCHEMA for file, _ in entries), "unpinned_mirror_migration")
        plan = {"schema": None, "recorded": [], "record": [], "apply": entries, "database_bytes": 0,
                "largest_table_bytes": 0}
    else:
        plan = mirror_plan(migrator, entries)
    # After each of its migrations a bootstrap's database must still read as new.
    require(remote not in ("new", "seeded") or all(file in MIRROR_OBJECTS for file, _ in entries),
            "unpinned_mirror_migration")
    # A bootstrap seeds the checkpoint after its migrations and before anything is imported.
    plan["seed"] = remote == "new"
    sizes = ("database_bytes", "largest_table_bytes")
    state = {key: value for key, value in plan.items() if key not in sizes}
    code = [hashlib.sha256(read(path)).hexdigest() for path in (*RUNNER, SELF)]
    branch = [migrator["PGHOST"], migrator["PGUSER"]]
    digest = plan_digest(epoch, "mirror", issued["nonce"], issued["ref"], branch, code, cast(object, entries), cast(object, state), remote, owner)
    if mode == "mirror-plan":
        with unstopped("stopped_during_plan"):
            publish(receipt, json.dumps({**issued, "epoch": epoch, "plan": digest}).encode(), 0o600)
        print(json.dumps({"plan": digest, "ref": ref, **plan}))
        return
    require(digest == issued["plan"], "stale_plan: run mirror-plan")
    require(approved(read, mode, digest, issued["ref"]), "plan_not_approved_on_main")
    if mode == "titles-clear":
        clear_titles(migrator, remote)
        quiet(migrator, remote, entries)
        return
    step = plan["record"] if mode == "mirror-record" else plan["apply"]
    seeding = mode == "mirror-apply" and plan["seed"]
    require((bool(step) or seeding) and not (mode == "mirror-apply" and plan["record"]), "nothing_to_do_in_this_step")
    author = BOOTSTRAP if remote in ("new", "seeded") else "mb-mirror-migrate"
    for file, sha in step:
        quiet(migrator, remote, entries)
        require((DEPLOY / ARMED).exists(), "stopped_during_mirror_step")
        apply_migration(read, ref, migrator, file, mode == "mirror-record", author)
        after = mirror_plan(migrator, entries)
        require(after["schema"] == (plan["schema"] if mode == "mirror-record" else file) and
                after["recorded"][-1:] == [(file, sha)], "readback_mismatch")
    if seeding:
        quiet(migrator, remote, entries)
        seed(migrator)
        remote = "seeded"
    quiet(migrator, remote, entries)
    print(json.dumps({"applied": [file for file, _ in step], **({"seeded": BASELINE} if seeding else {}),
                      **mirror_plan(migrator, entries)}))


def clear_titles(migrator: dict[str, str], remote: str):
    """Back up and clear every mirror title and return a titled store to format 2, as one retryable step."""
    store = WORK / "source.sqlite"
    # A downgrade that a crash cut off leaves a hot journal, which no read-only read gets past. Opening the store
    # for writing rolls it back, while the applier locks keep the replay job out.
    with closing(sqlite3.connect(f"{store.as_uri()}?mode=rw", uri=True)) as db:
        db.execute("PRAGMA trusted_schema=OFF")
        version = db.execute("PRAGMA user_version").fetchone()[0]
        require(version <= 3, "unknown_store_format")
        # A store that a start after a failed clear took back to format 3 has no names for a backup to keep.
        named = version == 3 and db.execute("SELECT 1 FROM track WHERE name IS NOT NULL LIMIT 1").fetchone()
    downgraded = version < 3
    require(re.fullmatch(r"[0-9]+\|31\|[a-f0-9]{64}", remote) is not None and source_state(remote) == remote,
            "checkpoints_differ")
    sequence, _, snapshot = remote.split("|")
    # Clearing rewrites every titled row, so it waits for an archiver and slots that let that WAL go.
    live = live_mirror(migrator)
    require(not live["archiver_failing"], "wal_archiving_failing")
    require(not live["inactive_slots"], "replication_slot_retains_wal")
    size = store.stat().st_size
    # A backup is named for the titles and the store it holds, so an attempt reuses only one that holds both.
    with store.open("rb") as source:
        held = hashlib.file_digest(source, "sha256").hexdigest()
    export = DEPLOY / "titles-clear.tsv"
    # An export that a failed attempt cut off would count against the headroom, and this one replaces it.
    export.unlink(missing_ok=True)
    # The export, and until the store is downgraded the rollback journal of its downgrade, which holds at most the
    # store and sits beside it. A store with names needs a copy too, unless an attempt that stopped kept one.
    journal_room = 0 if downgraded else size
    copy_room = size if named and not any(DEPLOY.glob(f"titles-clear-{sequence}-*-{held[:12]}/manifest.json")) else 0
    require(free(DEPLOY) >= TITLE_CAP + journal_room + copy_room and free(WORK) >= journal_room,
            "insufficient_host_headroom")
    # The export and the backup take long, so a stop refuses before each; the downgrade's lock is the check a
    # stop cannot slip past.
    require((DEPLOY / ARMED).exists(), "stopped_during_mirror_step")
    sql(migrator, f"""BEGIN READ ONLY; SET LOCAL statement_timeout='{TITLES_STATEMENT_LIMIT}s';
        COPY (SELECT release_mbid,medium_no,track_no,recording_mbid,title FROM public.mb_track
              WHERE title IS NOT NULL ORDER BY release_mbid,medium_no,track_no) TO STDOUT;
        ROLLBACK;""", variables=("-o", str(export)), timeout=TITLES_CLIENT_LIMIT)
    with export.open("rb") as rows:
        content = hashlib.file_digest(rows, "sha256").hexdigest()
        rows.seek(0)
        titled = sum(1 for _ in rows)
    backup = DEPLOY / f"titles-clear-{sequence}-{content[:12]}-{held[:12]}"
    if not (DEPLOY / ARMED).exists():
        export.unlink()
        raise Refused("stopped_during_mirror_step")
    # A store without names has nothing of its own to keep, so the latest backup at this sequence holds what an
    # earlier downgrade dropped: one of these titles, or any once the clear has committed and the export is empty.
    if not named:
        titles = content[:12] if titled else "*"
        kept = sorted(DEPLOY.glob(f"titles-clear-{sequence}-{titles}-*/manifest.json"), key=os.path.getmtime)
        backup = kept[-1].parent if kept else backup
    if (backup / "manifest.json").is_file():
        export.unlink()
    else:
        # Only a new backup copies the store; a retry reuses the one an attempt that stopped or failed had finished.
        if free(DEPLOY) < size + journal_room:
            export.unlink()
            raise Refused("insufficient_host_headroom")
        backup.mkdir(mode=0o700, exist_ok=True)
        export.replace(backup / "titles.tsv")
        with closing(sqlite3.connect(f"{store.as_uri()}?mode=ro", uri=True)) as db, \
                closing(sqlite3.connect(backup / "source.sqlite")) as copy:
            db.backup(copy)
        publish(backup / "manifest.json", json.dumps({"checkpoint": remote, "titles": titled, "sha256": content}).encode(),
                0o600)
    # The store forgets its titles before the mirror does. A store still marked published over a
    # cleared mirror would replay titles into packets; a mirror still titled under an unnamed store
    # stops replay with track_titles_unnamed until this step is retried.
    owner = store.stat()
    with closing(sqlite3.connect(store)) as db:
        db.execute("PRAGMA trusted_schema=OFF")
        db.execute("PRAGMA synchronous=EXTRA")
        with db:
            with unstopped("stopped_during_mirror_step"):
                db.execute("BEGIN IMMEDIATE")
            version = db.execute("PRAGMA user_version").fetchone()[0]
            require(version <= 3, "unknown_store_format")
            if version == 3:
                db.execute("ALTER TABLE track DROP COLUMN name")
                journal = Path(f"{store}-journal")
                if journal.exists():
                    # Should this process die now, the replay user must be able to roll the journal back.
                    os.chown(journal, owner.st_uid, owner.st_gid)
                db.execute("DROP TABLE track_title")
                db.execute("PRAGMA user_version=2")
                version = 2
    print(json.dumps({"store_format": version}))
    sql(migrator, f"""BEGIN; SET LOCAL lock_timeout='10s'; SET LOCAL statement_timeout='{TITLES_STATEMENT_LIMIT}s';
        SET LOCAL search_path = pg_catalog;
        {COMPACT_GRANT_LOCK}
        DO $$ DECLARE cleared bigint; BEGIN
            IF NOT EXISTS (SELECT FROM {CHECKPOINT} WHERE singleton AND sequence={sequence} AND schema_sequence=31
                           AND snapshot_sha256='{snapshot}' FOR UPDATE) THEN
                RAISE EXCEPTION 'mirror checkpoint changed'; END IF;
            IF to_regclass('{COMPACT_MARKER}') IS NOT NULL THEN
                IF NOT EXISTS (SELECT FROM {COMPACT_STATE} WHERE singleton AND sequence={sequence}
                               AND schema_sequence=31 AND snapshot_sha256='{snapshot}' FOR UPDATE) THEN
                    RAISE EXCEPTION 'packed checkpoint changed'; END IF;
                UPDATE mb_pruned.mb_track_pages
                    SET titles = array_fill(NULL::text, ARRAY[cardinality(titles)])
                    WHERE cardinality(array_remove(titles, NULL)) > 0;
                UPDATE mb_pruned.delta_track SET title = NULL WHERE title IS NOT NULL;
                UPDATE {COMPACT_STATE} SET titles_sequence = NULL, revision = revision + 1 WHERE singleton;
                DELETE FROM {COMPACT_ARTIFACT};
            END IF;
            LOCK TABLE public.mb_track IN SHARE ROW EXCLUSIVE MODE;
            UPDATE public.mb_track SET title = NULL WHERE title IS NOT NULL;
            GET DIAGNOSTICS cleared = ROW_COUNT;
            IF cleared <> {titled} THEN RAISE EXCEPTION 'titles differ from the backup'; END IF;
            -- Where the writer confirms titles (titles_sequence), readers stop trusting them in this transaction.
            IF EXISTS (SELECT FROM pg_catalog.pg_attribute WHERE attrelid = '{CHECKPOINT}'::pg_catalog.regclass
                       AND attname = 'titles_sequence' AND NOT attisdropped) THEN
                EXECUTE 'UPDATE {CHECKPOINT} SET titles_sequence = NULL, revision = revision + 1
                         WHERE singleton AND (titles_sequence IS NOT NULL OR $1 > 0)' USING cleared;
            END IF;
        END $$;
        COMMIT;""", begin=unstopped("stopped_during_mirror_step"), timeout=TITLES_CLIENT_LIMIT)
    print(json.dumps({"cleared": titled, "backup": backup.name, "store_format": version}))


def stopping():
    """The short lock that orders a stop against a dispatch arming, issuing a plan or starting a write."""
    handle = (DEPLOY / "stop.lock").open("a")
    fcntl.flock(handle, fcntl.LOCK_EX)
    return handle


@contextmanager
def unstopped(reason: str):
    """The stop lock, held only while a plan is issued or a write starts, and only while no stop has come since
    this dispatch armed. A stop so finds each write refused or under way, and one under way runs to its end.
    Callers may refuse earlier, before preparing a write; this check is the one a stop cannot slip past."""
    with stopping():
        require((DEPLOY / ARMED).exists(), reason)
        yield


def stop_epoch() -> str:
    path = DEPLOY / STOP_EPOCH
    return path.read_text().strip() if path.is_file() else ""


def plan_digest(epoch: str, *parts: object) -> str:
    return hashlib.sha256(json.dumps([epoch, *parts]).encode()).hexdigest()


def layout_state(active: bool, has_rows: bool) -> str:
    return ("compact" if has_rows else "retired") if active else "row"


def mirror_layout(migrator: dict[str, str]) -> str:
    active, has_rows = sql(migrator, """BEGIN READ ONLY; SET LOCAL statement_timeout='5s';
        SET LOCAL search_path = pg_catalog;
        SELECT EXISTS (SELECT FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
                       WHERE n.nspname = 'mb_pruned' AND c.relname = 'mb_cutover_active'),
               EXISTS (SELECT FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
                       WHERE n.nspname = 'public' AND c.relname = 'mb_cc0_refresh_state');
        ROLLBACK;""").split("|")
    require(active in ("t", "f") and has_rows in ("t", "f"), "unexpected_mirror_database")
    return layout_state(active == "t", has_rows == "t")


def require_layout(mode: str, layout: str):
    if layout in COMMANDS[mode][1]:
        return
    if layout == "row":
        raise Refused("compact_layout_inactive: run compact-activate")
    if layout == "retired":
        raise Refused("compact_layout_retired: run compact-resume")
    recovery = "compact-resume or compact-undo" if mode in ("plan", "apply") else "compact-undo"
    raise Refused(f"compact_layout_active: run {recovery}")


def check_compact_identity(migrator: dict[str, str]):
    identity = sql(migrator, f"BEGIN READ ONLY; SELECT current_database(), {CURSORS}; ROLLBACK;")
    require(identity == f"postgres|{CURSOR_SHA}", "unexpected_mirror_database")


def compact_status(migrator: dict[str, str]):
    check_compact_identity(migrator)
    active, original, candidate = sql(migrator, f"""BEGIN READ ONLY;
        SELECT to_regclass('{COMPACT_MARKER}') IS NOT NULL,
               to_regclass('{CHECKPOINT}') IS NOT NULL, to_regclass('{COMPACT_STATE}') IS NOT NULL;
        ROLLBACK;""").split("|")

    def checkpoint(present, relation):
        if present == "f":
            return None
        seq = sql(migrator, f"""BEGIN READ ONLY; SET LOCAL statement_timeout='5s';
            SELECT sequence,schema_sequence,snapshot_sha256 FROM {relation} WHERE singleton;
            ROLLBACK;""")
        require(re.fullmatch(r"[1-9][0-9]*\|31\|[a-f0-9]{64}", seq), "invalid_compact_checkpoint")
        return seq

    return active == "t", checkpoint(original, CHECKPOINT), checkpoint(candidate, COMPACT_STATE)


def compact_receipt(ref: str, active: bool, original: str | None, candidate: str | None, migrator: dict[str, str], epoch: str = ""):
    return plan_digest(epoch, "compact", ref, active, original, candidate, migrator["PGHOST"], migrator["PGUSER"])


def compact_sql(migrator: dict[str, str], source: bytes, checkpoint: str, artifact: str):
    command("psql", "-XAtqw", "-v", "ON_ERROR_STOP=1",
            "-v", f"compact_expected_checkpoint={checkpoint}", "-v", f"compact_build_sha={artifact}",
            env=migrator, data=source, timeout=4500, begin=unstopped("stopped_during_compact_step"))


def check_api_reader(migrator: dict[str, str], reader: object):
    """Refuse unless `reader` is a login that reads all the row tables, can change nothing, and lets `migrator` act as it."""
    if not isinstance(reader, str) or not reader:
        raise Refused("compact_api_reader_missing")
    tables = ",".join(f"'public.mb_{name}'" for name in TABLES)
    scoped, _, usable = sql(migrator, f"""BEGIN READ ONLY; SET LOCAL statement_timeout='5s';
        SET LOCAL search_path=pg_catalog;
        SELECT r.rolcanlogin
            AND (SELECT bool_and(has_table_privilege(r.oid, name, 'SELECT')) FROM unnest(ARRAY[{tables}]) name)
            AND NOT EXISTS (SELECT FROM pg_roles x WHERE pg_has_role(r.oid, x.oid, 'MEMBER') AND (
                x.rolsuper OR x.rolcreaterole OR x.rolcreatedb OR x.rolbypassrls OR x.rolreplication
                OR has_database_privilege(x.oid, current_database(), 'CREATE')
                OR has_schema_privilege(x.oid, 'public', 'CREATE') OR has_schema_privilege(x.oid, 'mb_pruned', 'CREATE')
                OR has_table_privilege(x.oid, '{COMPACT_ARTIFACT}', 'SELECT')
                OR EXISTS (SELECT FROM pg_class c WHERE c.relkind IN ('r','p','v','m')
                    AND c.relnamespace IN ('public'::regnamespace, 'mb_pruned'::regnamespace)
                    AND (has_any_column_privilege(x.oid, c.oid, 'INSERT,UPDATE,REFERENCES')
                        OR has_table_privilege(x.oid, c.oid, 'DELETE,TRUNCATE,TRIGGER,SELECT WITH GRANT OPTION'))))),
            pg_has_role(session_user, r.oid, 'SET')
        FROM pg_roles r WHERE r.rolname::text=:'reader';
        ROLLBACK;""", variables=("-v", f"reader={reader}")).partition("|")
    require(scoped == "t", "compact_api_reader_not_scoped")
    require(usable == "t", "compact_api_reader_needs_set_role")
    return reader


def activate_compact(migrator: dict[str, str], role: str, api_reader: str):
    catalogue = ",".join(f"'mb_{name}'" for name in TABLES)
    delta = ",".join(f"mb_pruned.delta_{name}" for name in TABLES)
    sql(migrator, f"""BEGIN; SET LOCAL lock_timeout='5s'; SET LOCAL statement_timeout='20s';
        SET LOCAL search_path=pg_catalog;
        -- Match chunk_layout.py's lock order and keep the verified checkpoints stable through marker commit.
        SELECT FROM {CHECKPOINT} WHERE singleton FOR SHARE;
        SELECT FROM {COMPACT_STATE} WHERE singleton FOR SHARE;
        {COMPACT_GRANT_LOCK}
        DO $$ BEGIN
            IF NOT EXISTS ({COMPACT_MATCH}) THEN
                RAISE EXCEPTION 'packed checkpoint changed since build';
            END IF;
        END $$;
        SELECT set_config('nntune.compact_replay_role', :'runtime', true),
               set_config('nntune.compact_api_reader', :'api_reader', true);
        REVOKE ALL ON ALL TABLES IN SCHEMA mb_pruned FROM PUBLIC;
        DO $grants$
        DECLARE reader name;
        BEGIN
            FOR reader IN
                SELECT current_setting('nntune.compact_api_reader')::name
                UNION
                SELECT r.rolname
                FROM pg_class c CROSS JOIN LATERAL aclexplode(c.relacl) acl
                JOIN pg_roles r ON r.oid=acl.grantee
                WHERE c.relnamespace='public'::regnamespace AND c.relname IN ({catalogue})
                  AND r.rolname NOT IN (current_user, current_setting('nntune.compact_replay_role'))
                GROUP BY r.rolname
                HAVING count(DISTINCT c.relname) FILTER (WHERE acl.privilege_type='SELECT')={len(TABLES)}
                   AND bool_and(acl.privilege_type='SELECT' AND NOT acl.is_grantable)
            LOOP
                EXECUTE format('GRANT USAGE ON SCHEMA mb_pruned TO %I', reader);
                EXECUTE format('GRANT SELECT ON ALL TABLES IN SCHEMA mb_pruned TO %I', reader);
                EXECUTE format('REVOKE ALL ON {COMPACT_ARTIFACT} FROM %I', reader);
            END LOOP;
        END
        $grants$;
        GRANT USAGE ON SCHEMA mb_pruned TO :"runtime";
        GRANT SELECT ON ALL TABLES IN SCHEMA mb_pruned TO :"runtime";
        REVOKE ALL ON {COMPACT_ARTIFACT} FROM :"runtime";
        GRANT INSERT, UPDATE, DELETE ON {delta} TO :"runtime";
        GRANT UPDATE ON {COMPACT_STATE} TO :"runtime";
        {COMPACT_PROOF}
        CREATE TABLE IF NOT EXISTS {COMPACT_MARKER} (singleton boolean PRIMARY KEY CHECK (singleton));
        COMMIT;""", variables=("-v", f"runtime={role}", "-v", f"api_reader={api_reader}"),
        begin=unstopped("stopped_during_compact_step"))


def compact_digest(migrator: dict[str, str], digest: str, candidate: str | None, *, building: bool):
    # Link and title backfills can change the copied rows without advancing the checkpoint.
    titles = title_state()
    require(titles != "unchecked", "track_titles_unchecked")
    links = compact_links()
    if not building:
        require(links == COMPACT_LINKS_SHA, "compact_link_backfill_required")
    if titles == "cleared":
        require(building and candidate is None, "compact_build_artifact_mismatch")
        prepare_cleared_store(migrator)
        titles = "untitled"
    return hashlib.sha256(f"{digest}|{titles}|{links}".encode()).hexdigest()


def compact_artifact(migrator: dict[str, str], digest: str):
    require(sql(migrator, COMPACT_MATCH) == digest, "compact_build_artifact_mismatch")
    return sql(migrator, "SELECT to_regclass('mb_pruned.delta_recording') IS NOT NULL;") == "t"


def undo_compact(migrator: dict[str, str]):
    sql(migrator, f"""BEGIN; SET LOCAL lock_timeout='5s'; SET LOCAL search_path=pg_catalog;
        {COMPACT_GRANT_LOCK}
        DROP TABLE {COMPACT_MARKER};
        DO $grants$
        DECLARE reader name;
        BEGIN
            FOR reader IN SELECT r.rolname FROM pg_namespace n
                CROSS JOIN LATERAL aclexplode(n.nspacl) acl JOIN pg_roles r ON r.oid=acl.grantee
                WHERE n.nspname='mb_pruned' AND r.oid <> n.nspowner AND acl.privilege_type='USAGE'
            LOOP
                EXECUTE format('REVOKE USAGE ON SCHEMA mb_pruned FROM %I', reader);
            END LOOP;
        END
        $grants$;
        COMMIT;""", begin=unstopped("stopped_during_compact_step"))


def compact(mode: str, ref: str, proof: str | None, read: Callable[[str], bytes], migrator: dict[str, str],
            runtime: dict[str, str] | None, api_reader: object = None, epoch: str = ""):
    require(Path(__file__).read_bytes() == read(SELF), "installed_command_differs_from_main")
    if mode == "compact-pause":
        command("systemctl", "disable", "--now", TIMER)
        quiet(migrator, None, None)
        print("replay timer disabled and appliers idle")
        return

    scripts = [read(f"containers/mb-import/{name}") for name in COMPACT_SQL]
    digest = hashlib.sha256(b"\0".join(scripts)).hexdigest()

    def read_status():
        active, original, candidate = compact_status(migrator)
        receipt = compact_receipt(ref, active, original, candidate, migrator, epoch)
        size = sql(migrator, """SELECT coalesce(sum(pg_total_relation_size(c.oid)),0)
            FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
            WHERE c.relkind='r' AND (n.nspname='mb_pruned'
                OR (n.nspname='public' AND c.relname='mb_release_barcode'));""")
        payload = json.dumps({"active": active, "row_sequence": original.split("|")[0] if original else None,
                              "compact_sequence": candidate.split("|")[0] if candidate else None,
                              "compact_bytes": int(size), "plan": receipt, "ref": ref})
        return active, original, candidate, receipt, int(size), payload

    if mode == "compact-status":
        *_, payload = read_status()
        with unstopped("stopped_during_plan"):
            print(payload)
        return
    with applier_locks():
        quiet(migrator, None, None)
        active, original, candidate, receipt, size, _ = read_status()
        require_layout(mode, layout_state(active, original is not None))
        if mode == "compact-build":
            if not original or source_state(original) != original:
                raise Refused("compact_source_moved")
            require(candidate in (None, original), "compact_snapshot_checkpoint_moved")
            # Reserve the packed relation budget plus an equal allowance for temporary build files.
            if candidate is None:
                used = int(sql(migrator, "SELECT pg_database_size(current_database());"))
                require(used + 2 * COMPACT_RELATION_CAP <= DISK_CAP, "insufficient_disk_headroom")
            # This login owns the packed views of both tables and the hand-back after an undo, and runs their loads.
            require(sql(migrator, f"""SELECT bool_and(has_table_privilege(name, privilege)) FROM (VALUES
                    ('{CHECKPOINT}', '{{TRIGGER,UPDATE}}'::text[]),
                    ('public.mb_recording_credit', '{{SELECT,INSERT,UPDATE,DELETE}}'),
                    ('public.mb_recording_display_title', '{{SELECT,INSERT,UPDATE,DELETE}}')
                ) needed(name, privileges) CROSS JOIN LATERAL unnest(privileges) privilege;""") == "t",
                    "compact_recording_rights_missing")
            # SHARE blocks the loader's ROW EXCLUSIVE lock. Any one of these four rights permits SHARE.
            require(sql(migrator, """SELECT has_table_privilege(barcodes, 'SELECT')
                    AND has_table_privilege(barcodes, 'UPDATE, DELETE, TRUNCATE, MAINTAIN')
                FROM to_regclass('public.mb_release_barcode') AS barcodes;""") == "t",
                    "compact_barcode_rights_missing")
            # The same for the packed view of the barcodes.
            require(sql(migrator, """SELECT bool_and(has_table_privilege('public.mb_release_barcode', privilege))
                FROM unnest('{SELECT,INSERT,UPDATE}'::text[]) privilege;""") == "t", "compact_barcode_rights_missing")
            digest = compact_digest(migrator, digest, candidate, building=True)
            sql(migrator, "CREATE EXTENSION IF NOT EXISTS roaringbitmap WITH SCHEMA public;",
                begin=unstopped("stopped_during_compact_step"))
            if candidate is None:
                compact_sql(migrator, scripts[0], original, digest)
            if not compact_artifact(migrator, digest):
                compact_sql(migrator, scripts[1], original, digest)
            require(compact_status(migrator) == (False, original, original), "compact_build_readback_mismatch")
            print(read_status()[-1])
            return
        require(proof == receipt, "stale_compact_plan: run compact-status")
        if mode == "compact-activate":
            require(original and candidate == original and source_state(original) == original,
                    "compact_cutover_checkpoint_moved")
            digest = compact_digest(migrator, digest, candidate, building=False)
            require(size < COMPACT_RELATION_CAP and compact_artifact(migrator, digest), "compact_candidate_not_ready")
            check_credentials()
            role = runtime_role(runtime, sql(migrator, "SELECT current_user;"))
            api_reader = check_api_reader(migrator, api_reader)
            # COMPACT_PROOF asks again under its lock, but by then the install has changed the host.
            require(sql(migrator, f"""BEGIN READ ONLY; SET LOCAL statement_timeout='20s';
                SELECT EXISTS ({BARCODE_LOST}); ROLLBACK;""") == "f", "compact_barcode_entry_missing")
            # A failed install must leave readers on the old layout and both appliers paused.
            install(read, runtime, None, compact=True, start=False)
            activate_compact(migrator, role, api_reader)
            require(compact_status(migrator) == (True, original, candidate), "compact_activation_readback_mismatch")
        elif mode == "compact-retire":
            if not candidate or source_state(candidate) != candidate:
                raise Refused("compact_retire_checkpoint_moved")
            require(size < COMPACT_RELATION_CAP, "compact_candidate_exceeds_disk_budget")
            if original:
                require(int(candidate.split("|")[0]) > int(original.split("|")[0]), "compact_replay_has_not_advanced")
                # Search and the credit/title foreign keys still need the row layout for reads and undo.
                raise Refused("compact_retire_requires_dependent_migrations")
            require(compact_status(migrator) == (True, None, candidate), "compact_retire_readback_mismatch")
        elif mode == "compact-undo":
            require(original and source_state(original) == original,
                    "compact_undo_needs_restored_source")
            install(read, runtime, None, start=False)
            if active:
                undo_compact(migrator)
            require(compact_status(migrator) == (False, original, candidate), "compact_undo_readback_mismatch")
        else:
            checkpoint = candidate if active else original
            if mode != "compact-resume" or not checkpoint:
                raise Refused("compact_resume_checkpoint_moved")
            source_state(checkpoint)  # A pending outbox is validated and retried by replay itself.
            check_credentials()
            install(read, runtime, None, compact=active, start=False)
    # A persistent timer may start replay immediately, so release its lock first.
    if mode == "compact-resume":
        with unstopped("stopped_during_compact_step"):
            command("systemctl", "enable", "--now", TIMER)
        print("replay timer enabled")
        return
    print(read_status()[-1])


def run(request: str):
    mode, ref, proof = parse(request)
    armed = DEPLOY / ARMED
    receipt = DEPLOY / "plan.sha256"
    if mode == "rollback":
        with stopping():
            armed.unlink(missing_ok=True)
            publish(DEPLOY / STOP_EPOCH, os.urandom(16).hex().encode(), 0o600)
            for plan in (receipt, DEPLOY / MIRROR_RECEIPT):
                plan.unlink(missing_ok=True)
            stop()
        print("staging timer disabled; checkpoints preserved; a running dispatch starts no further write")
        return
    with (DEPLOY / "deploy.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        with stopping():
            epoch = stop_epoch()
            issued = receipt.read_text().split() if mode == "apply" and receipt.is_file() else []
            publish(armed, b"", 0o600)
        read = revision(ref)
        require(Path(__file__).read_bytes() == read(SELF), "installed_command_differs_from_main")
        stat = CONFIG.lstat()
        require(stat.st_uid == 0 and stat.st_mode & 0o777 == 0o600 and not CONFIG.is_symlink(), "invalid_custody")
        config: dict[str, object] = json.loads(CONFIG.read_bytes())
        migrator, runtime = (connection(config, role) for role in ("migrator", "replay"))
        require(migrator["PGUSER"] != runtime["PGUSER"], "shared_database_identity")
        if COMMANDS[mode][1] != ALL_LAYOUTS:
            layout = mirror_layout(migrator)
            require_layout(mode, layout)
            if mode in MIRROR_MODES:
                mirror(mode, ref, proof, read, migrator, epoch, compact_active=layout == "compact")
                return
        if mode in COMPACT_MODES:
            compact(mode, ref, proof, read, migrator, runtime, config.get("api_reader"), epoch)
            return
        for unit in (SERVICE, TIMER, "nntunev2-mb-refresh.service", "nntunev2-mb-refresh.timer"):
            require(unit_off(unit), "competing_service_active")
        check_credentials()
        # Released before install: the first cycle needs the replay lock and skips while it is held.
        with applier_locks():
            remote = mirror_state(migrator)
            require(remote != "absent" or not moved(migrator), "checkpoint_table_dropped")
            local = source_state(remote)
            titles = None
            if remote != "absent":
                pending = mirror_plan(migrator, mirror_entries(read))
                require(not pending["record"] and not pending["apply"], "mirror_migration_pending")
                titles = pending_titles(local, migrator)
                if titles:
                    # The first cycle writes only the titles its report covers, so no packet may wait to go first.
                    require(local == remote, "checkpoints_differ")
                    titles.update(ref=ref, job_code=job_code(read))
            owner = sql(migrator, "SELECT current_user;")
            role = runtime_role(runtime, owner)
            settled_at = settled(migrator, role)
            nonce = issued[0] if issued else os.urandom(16).hex()
            plan = plan_digest(epoch, "apply", nonce, ref, remote, local, owner, role, titles)
            if mode == "plan":
                with unstopped("stopped_during_plan"):
                    publish(receipt, f"{nonce} {plan}".encode(), 0o600)
                if titles:
                    print(json.dumps(titles))
                print(f"staging mirror 0064 and timer plan {plan}")
                return
            require(len(issued) == 2 and proof == plan == issued[1], "stale_plan: run plan")
            if titles:
                require(approved(read, "titles", titles["title_digest"], None), "titles_not_approved_on_main")
                planned = capacity(read, migrator, titles, settled_at, config.get("volume_identity"))
                require(approved(read, "titles", titles["title_digest"], planned), "capacity_proof_mismatch")
        require(armed.exists(), "stopped_during_apply")
        # This apply writes from here, so a later capacity report must wait for the mirror to settle again.
        (DEPLOY / QUIET).unlink(missing_ok=True)
        migrate(migrator, remote, role, read)
        require(runtime_role(runtime, owner, check_grants=True) == role, "replay_role_changed")
        try:
            install(read, runtime, titles)
            caught_up = mirror_state(migrator)
            require(int(caught_up.split("|")[0]) > 190836 and source_state(caught_up) == caught_up,
                    "first_cycle_not_committed")
            require(not titles or (titles_published() and titles_confirmed(migrator)), "titles_not_published")
            with unstopped("stopped_during_apply"):
                # The timer is persistent, so it would run at once for an hour it missed while off. Forgetting its
                # last run leaves the next ordinary cycle to the next quarter past the hour.
                command("systemctl", "clean", "--what=state", TIMER)
                command("systemctl", "enable", "--now", TIMER)
        except FirstCycleRunning:
            raise
        except Exception:
            stop()
            raise
        print(f"staging timer enabled after first cycle at {caught_up.split('|')[0]}")


if __name__ == "__main__":
    try:
        run(os.environ.get("SSH_ORIGINAL_COMMAND", ""))
    except Exception as error:
        print(f"staging mirror refused: {error if isinstance(error, Refused) else 'host_operation_failed'}")
        raise SystemExit(1) from None
