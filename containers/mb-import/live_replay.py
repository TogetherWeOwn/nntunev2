import hashlib
import json
import os
import re
import sqlite3
import tempfile
import time
from datetime import datetime
from pathlib import Path
from typing import cast

import placement
from compact_replay import STATE as COMPACT_STATE, packed, write_compact_changes
from live_feed import Packet
from live_projection import Projection
from live_projection import BACKFILL_TABLES, LEGACY_LINKS, LINKS, link_rows, project, scopes, title_rows
from live_source import LINK_FORMAT, mutate
from refresh import SCHEMA_SEQUENCE, STATE, TABLES, RefreshError, emit, psql, write_changes, write_delta

MAX_OUTBOX = 128 << 20
MAX_BACKFILL = 2 << 30
GRANT = Path(__file__).with_name("title-release.json")


def local_state(db: sqlite3.Connection) -> tuple[tuple[int, str], datetime, bytes]:
    rows = db.execute("SELECT seq,digest,timestamp,sql FROM state LIMIT 2").fetchall()
    if len(rows) != 1:
        raise RefreshError("source_checkpoint_missing")
    sequence, digest, timestamp, sql = cast(tuple[int, str, str, bytes], rows[0])
    return (sequence, digest), datetime.fromisoformat(timestamp), sql


def mirror_state(compact=False):
    state = COMPACT_STATE if compact else STATE
    # Require title confirmation support on either mirror before staging a packet.
    result = psql(statement=f"SELECT sequence,schema_sequence,snapshot_sha256,revision,titles_sequence "
                            f"FROM {state} WHERE singleton")
    fields = result.split("|") if result else []
    if len(fields) != 5:
        raise RefreshError("mirror_checkpoint_missing")
    sequence, schema, digest = fields[:3]
    if schema != str(SCHEMA_SEQUENCE):
        raise RefreshError("schema_sequence_change")
    return int(sequence), digest


def prepare_mirror_sql(previous: tuple[int, str], packet: Packet, before: Projection, after: Projection,
                       work: Path, compact=False, titled=False):
    state, target_prefix = STATE, "public.mb_"
    if compact:
        state, target_prefix = COMPACT_STATE, "mb_pruned.delta_"
        before, after = packed(before), packed(after)
    old_seq, old_digest = previous
    if not re.fullmatch(r"[a-f0-9]{64}", old_digest) or not re.fullmatch(r"[a-f0-9]{64}", packet.digest):
        raise RefreshError("invalid_checkpoint_digest")
    with tempfile.TemporaryFile(dir=work) as sql, tempfile.TemporaryDirectory(dir=work) as directory:
        emit(sql, "BEGIN;", "SET LOCAL search_path = pg_catalog, pg_temp;", "DO $$ BEGIN",
             f"IF NOT EXISTS (SELECT FROM {state} WHERE singleton AND sequence={old_seq} "
             f"AND schema_sequence={SCHEMA_SEQUENCE} AND snapshot_sha256='{old_digest}' FOR UPDATE) THEN",
             "RAISE EXCEPTION 'mirror checkpoint changed'; END IF; END $$;")
        if before != after:
            emit(sql, "LOCK TABLE " + ",".join(f"{target_prefix}{table}" for table in TABLES) + " IN SHARE ROW EXCLUSIVE MODE;")
            for table in TABLES:
                old, new = Path(directory) / "old", Path(directory) / "new"
                for path, rows in ((old, before[table]), (new, after[table])):
                    with path.open("wb") as stream:
                        stream.writelines(rows[key] for key in sorted(rows))
                write_delta(table, old, new, sql, target_prefix)
            if compact:
                write_compact_changes(sql)
            else:
                write_changes(sql, packet.timestamp)
        # A delta can carry existing confirmation forward. Only a full comparison can establish it.
        titles = f"CASE WHEN titles_sequence={old_seq} THEN {packet.sequence} END" if titled else "NULL"
        confirmation = f",revision=revision+1,titles_sequence={titles}"
        emit(sql, f"UPDATE {state} SET sequence={packet.sequence},snapshot_sha256='{packet.digest}',"
             f"published_at='{packet.timestamp.isoformat()}'{confirmation} WHERE singleton;", "COMMIT;")
        if sql.tell() > MAX_OUTBOX:
            raise RefreshError("mirror_delta_too_large")
        sql.seek(0)
        return sql.read()


def stage_packet(db: sqlite3.Connection, packet: Packet, work: Path, compact=False):
    # A layout built without edition titles would fail every publish after the store had moved.
    if compact and psql(statement="SELECT count(*) FROM pg_catalog.pg_attribute WHERE attname = 'title' "
                                  "AND attrelid = to_regclass('mb_pruned.delta_track')") != "1":
        raise RefreshError("compact_track_titles_unsupported")
    with db:
        db.execute("BEGIN IMMEDIATE")
        previous, timestamp, _ = local_state(db)
        if packet.sequence <= previous[0]:
            return False
        if packet.sequence != previous[0] + 1 or packet.timestamp <= timestamp:
            raise RefreshError("sequence_gap")
        titles = cast(str, db.execute("SELECT state FROM track_title").fetchone()[0])
        if titles == "unchecked":
            raise RefreshError("track_titles_unchecked")
        db.execute("DELETE FROM dirty")
        db.execute("SAVEPOINT candidate")
        for change in packet.changes:
            mutate(db, change)
        owners = scopes(db)
        dirty = db.execute("SELECT kind, id FROM dirty").fetchall()
        db.execute("ROLLBACK TO candidate")
        db.execute("RELEASE candidate")
        db.executemany("INSERT INTO dirty VALUES (?,?)", dirty)
        owners.update(scopes(db))
        before = project(db, owners, timestamp)
        for change in packet.changes:
            mutate(db, change)
        after = project(db, owners, packet.timestamp)
        sql = prepare_mirror_sql(previous, packet, before, after, work, compact, titles == "published")
        db.execute("UPDATE state SET seq=?,digest=?,timestamp=?,sql=?",
                   (packet.sequence, packet.digest, packet.timestamp.isoformat(), sql))
    return True


def publish(db: sqlite3.Connection, work: Path, compact=False):
    state = COMPACT_STATE if compact else STATE
    local, timestamp, sql = local_state(db)
    remote = mirror_state(compact)
    if local == remote:
        if sql:
            psql(statement=placement.recover("packet", *local, compact=compact))
        return local[0], timestamp
    if local[0] != remote[0] + 1 or not sql:
        raise RefreshError("checkpoint_diverged")
    # Validate the layout before closing admission, including for previously staged outboxes.
    if not sql.startswith(b"BEGIN;\n"):
        raise RefreshError("invalid_mirror_transaction")
    if f"UPDATE {state} SET sequence=".encode() not in sql.splitlines()[-2]:
        raise RefreshError("outbox_mirror_layout_changed")
    close, guard, finish = placement.claim("packet", remote, local, compact=compact)
    with tempfile.TemporaryFile(dir=work) as script:
        emit(script, "BEGIN;", guard)
        script.write(sql[len(b"BEGIN;\n"):])
        script.seek(0)
        psql(statement=close)
        psql(script=script)
    if mirror_state(compact) != local:
        raise RefreshError("checkpoint_diverged")
    psql(statement=finish)
    return local[0], timestamp


def published_links(db: sqlite3.Connection) -> tuple[str, ...]:
    if db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='projection_link'").fetchone() is None:
        return LEGACY_LINKS
    rows = cast(list[tuple[str]], db.execute("SELECT gid FROM projection_link").fetchall())
    return tuple(gid for (gid,) in rows)


def backfill_links(db: sqlite3.Connection, work: Path):
    published = published_links(db)
    if set(published) - set(LINKS):
        raise RefreshError("link_allowlist_narrowed")
    added = [gid for gid in LINKS if gid not in published]
    if not added:
        return 0
    (sequence, digest), timestamp, _ = local_state(db)
    if mirror_state() != (sequence, digest):
        raise RefreshError("checkpoint_diverged")
    # Fence off older replay builds before the mirror can hold backfilled rows.
    # EXTRA also syncs the journal unlink, so power loss cannot undo the fence.
    db.execute("PRAGMA synchronous=EXTRA")
    version = cast(int, db.execute("PRAGMA user_version").fetchone()[0])
    db.execute(f"PRAGMA user_version={max(LINK_FORMAT, version)}")
    db.execute("PRAGMA synchronous=FULL")
    rows = 0
    with tempfile.TemporaryFile(dir=work) as sql:
        emit(sql, "BEGIN;", "SET LOCAL statement_timeout = '20min';",
             "SET LOCAL search_path = pg_catalog, pg_temp;", "DO $$ BEGIN",
             f"IF NOT EXISTS (SELECT FROM {STATE} WHERE singleton AND sequence={sequence} "
             f"AND schema_sequence={SCHEMA_SEQUENCE} AND snapshot_sha256='{digest}' FOR UPDATE) THEN",
             "RAISE EXCEPTION 'mirror checkpoint changed'; END IF; END $$;",
             "LOCK TABLE " + ",".join(f"public.mb_{table}" for table in BACKFILL_TABLES)
             + " IN SHARE ROW EXCLUSIVE MODE;")
        for table, lines in link_rows(db, added, timestamp):
            names, keys, _ = TABLES[table]
            columns = names.split()
            key = ",".join(columns[i] for i in keys)
            emit(sql, f"CREATE TEMP TABLE new_{table} (LIKE public.mb_{table} INCLUDING DEFAULTS, PRIMARY KEY ({key}));",
                 f"COPY new_{table} ({','.join(columns)}) FROM STDIN;")
            for line in lines:
                sql.write(line)
                rows += 1
                if sql.tell() > MAX_BACKFILL:
                    raise RefreshError("link_backfill_too_large")
            emit(sql, r"\.", "DO $$ BEGIN",
                 f"IF EXISTS (SELECT FROM new_{table} new JOIN public.mb_{table} live USING ({key}) WHERE "
                 f"ROW({','.join(f'live.{c}' for c in columns)}) IS DISTINCT FROM "
                 f"ROW({','.join(f'new.{c}' for c in columns)})) THEN",
                 "RAISE EXCEPTION 'mirror differs from the link backfill'; END IF; END $$;",
                 f"INSERT INTO public.mb_{table} ({','.join(columns)},updated_at) SELECT {','.join(columns)},"
                 f"'{timestamp.isoformat()}' FROM new_{table} ON CONFLICT ({key}) DO NOTHING;")
        emit(sql, f"UPDATE {STATE} SET revision=revision+1 WHERE singleton;", "COMMIT;")
        sql.seek(0)
        psql(script=sql)
    with db:
        db.execute("BEGIN IMMEDIATE")
        db.execute("CREATE TABLE IF NOT EXISTS projection_link (gid TEXT PRIMARY KEY)")
        db.executemany("INSERT OR IGNORE INTO projection_link VALUES (?)", ((gid,) for gid in LINKS))
    return rows


def grant():
    """The unexpired grant a protected apply left for this mirror, naming the title rows it may publish."""
    try:
        value = json.loads(GRANT.read_bytes())
    except (OSError, ValueError):
        return None
    fields = {"title_digest", "titles", "title_bytes", "target", "expires"}
    target = [os.environ.get("PGHOST"), os.environ.get("PGDATABASE")]
    if (isinstance(value, dict) and value.keys() == fields and value["target"] == target
            and type(value["expires"]) is int and value["expires"] > time.time()):
        return value
    return None


def releasing():
    """Whether this run is the first cycle of a protected apply, which writes only the release it was granted."""
    return grant() is not None


def backfill_titles(db: sqlite3.Connection, work: Path) -> int:
    state = cast(str, db.execute("SELECT state FROM track_title").fetchone()[0])
    if state == "published" and not releasing():
        return 0
    if state == "unchecked":
        # Replay projects no titles before `published`, so it runs only over a mirror without any. Another session
        # of this role may be a cut-short publish that can still commit, so while one is open nothing is decided.
        # Titles are read in a later statement: one statement's snapshot predates its session read, so it could
        # miss a publish that commits and leaves in between.
        if psql(statement="""SELECT EXISTS (SELECT FROM pg_catalog.pg_stat_activity WHERE usename = current_user
                AND datname = current_database() AND pid <> pg_catalog.pg_backend_pid())""") != "f":
            raise RefreshError("replay_still_writing")
        # This scans a legacy mb_track once, like the backfill, and fails on a mirror without the column.
        if psql(statement="SELECT EXISTS (SELECT FROM public.mb_track WHERE title IS NOT NULL)",
                statement_timeout=1_200_000) == "f":
            with db:
                db.execute("UPDATE track_title SET state='untitled'")
            state = "untitled"
    if db.execute("SELECT 1 FROM track WHERE name IS NULL LIMIT 1").fetchone():
        if state != "untitled":
            raise RefreshError("track_titles_unnamed")
        return 0
    # Only the first cycle of a protected apply holds a grant; every other run keeps the titles back.
    if not (granted := grant()):
        return 0
    (sequence, digest), timestamp, _ = local_state(db)
    if mirror_state() != (sequence, digest):
        raise RefreshError("checkpoint_diverged")
    rows, size = 0, 0
    content = hashlib.sha256(f"{sequence}|{SCHEMA_SEQUENCE}|{digest}".encode())
    key = "release_mbid,medium_no,track_no"
    with tempfile.TemporaryFile(dir=work) as sql:
        emit(sql, "BEGIN;", "SET LOCAL statement_timeout = '20min';",
             "SET LOCAL search_path = pg_catalog, pg_temp;", "DO $$ BEGIN",
             f"IF NOT EXISTS (SELECT FROM {STATE} WHERE singleton AND sequence={sequence} "
             f"AND schema_sequence={SCHEMA_SEQUENCE} AND snapshot_sha256='{digest}' FOR UPDATE) THEN",
             "RAISE EXCEPTION 'mirror checkpoint changed'; END IF; END $$;",
             "LOCK TABLE public.mb_track IN SHARE ROW EXCLUSIVE MODE;",
             f"CREATE TEMP TABLE new_track (LIKE public.mb_track INCLUDING DEFAULTS, PRIMARY KEY ({key}));",
             f"COPY new_track ({TABLES['track'][0].replace(' ', ',')}) FROM STDIN;")
        for line in title_rows(db, timestamp):
            sql.write(line)
            content.update(line)
            rows, size = rows + 1, size + len(line)
            if sql.tell() > MAX_BACKFILL:
                raise RefreshError("title_backfill_too_large")
        if [content.hexdigest(), rows, size] != [granted["title_digest"], granted["titles"], granted["title_bytes"]]:
            return 0
        # A published store is being rechecked. Even a missing title is a mismatch, never a repair.
        differs = "IS DISTINCT FROM" if state == "published" else "<>"
        emit(sql, r"\.", "DO $$ BEGIN",
             f"IF EXISTS (SELECT FROM new_track new LEFT JOIN public.mb_track live USING ({key}) WHERE "
             f"live.recording_mbid IS DISTINCT FROM new.recording_mbid OR live.title {differs} new.title) OR EXISTS ("
             f"SELECT FROM public.mb_track live LEFT JOIN new_track new USING ({key}) "
             "WHERE live.title IS NOT NULL AND new.title IS NULL) THEN",
             "RAISE EXCEPTION 'mirror differs from the title backfill'; END IF; END $$;",
             # A retry with matching titles and confirmation leaves the cache revision alone.
             f"WITH named AS (UPDATE public.mb_track live SET title=new.title, updated_at='{timestamp.isoformat()}' "
             "FROM new_track new WHERE live.release_mbid=new.release_mbid AND live.medium_no=new.medium_no "
             "AND live.track_no=new.track_no AND live.title IS NULL RETURNING 1) "
             f"UPDATE {STATE} SET titles_sequence=sequence,revision=revision+1 WHERE singleton "
             "AND (titles_sequence IS DISTINCT FROM sequence OR EXISTS (SELECT FROM named));",
             "COMMIT;")
        # A publish cut short may still have committed. Unless a later run finds the mirror without titles, replay
        # stops (track_titles_unchecked) until a granted run retries it, rather than stage packets whose renames
        # the mirror's titles would miss.
        if state != "published":
            with db:
                db.execute("UPDATE track_title SET state='unchecked'")
        sql.seek(0)
        psql(script=sql)
    if state != "published":
        with db:
            db.execute("UPDATE track_title SET state='published'")
    return rows
