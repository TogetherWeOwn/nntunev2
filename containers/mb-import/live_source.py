import itertools
import json
import re
import shutil
import sqlite3
import tempfile
from contextlib import closing
from pathlib import Path

from etl import FIELD_COUNTS, decode_copy_text, rows, value
from refresh import SCHEMA_SEQUENCE, RefreshError

BASELINE = 190836
BASELINE_DIGEST = "5451e4cafee47272e75801f386a8ffd36c7b08e8ee96ab357cf3689862aedc29"
BASELINE_TIMESTAMP = "2026-11-28T00:22:06.607977+00:00"
SOURCE_FORMAT = 1
LINK_FORMAT = 2
TITLE_FORMAT = 3
TEXT_COLUMNS = {"gid", "name", "sort_name", "code", "url", "isrc", "entity_type0", "entity_type1"}

# Schema 31 COPY positions, in source order. The first listed field identifies
# the row or owner used to find affected projections. Sidecar-only inputs from
# FIELD_COUNTS can never change a table loaded by the Rank 157 import.
SOURCE = {
    "artist_type": ("id", "id:0 name:1"),
    "iso_3166_1": ("code", "area:0 code:1"),
    "artist": ("id", "id:0 gid:1 name:2 sort_name:3 type:10 area:11"),
    "artist_credit_name": ("artist_credit position", "artist_credit:0 position:1 artist:2"),
    "release_group_primary_type": ("id", "id:0 name:1"),
    "release_group": ("id", "id:0 gid:1 name:2 artist_credit:3 type:4"),
    "release_country": ("release country", "release:0 country:1 date_year:2"),
    "release_unknown_country": ("release", "release:0 date_year:1"),
    "release": ("id", "id:0 gid:1 name:2 artist_credit:3 release_group:4"),
    "recording": ("id", "id:0 gid:1 name:2 length:4"),
    "medium": ("id", "id:0 release:1 position:2"),
    "track": ("id", "id:0 recording:2 medium:3 position:4 name:6"),
    "url": ("id", "id:0 gid:1 url:2"),
    "link_type": ("id", "id:0 gid:3 entity_type0:4 entity_type1:5 name:6"),
    "link": ("id", "id:0 link_type:1"),
    "link_attribute_type": ("id", "id:0 gid:4"),
    "link_attribute": ("link attribute_type", "link:0 attribute_type:1"),
    "l_artist_url": ("id", "id:0 link:1 entity0:2 entity1:3"),
    "l_recording_url": ("id", "id:0 link:1 entity0:2 entity1:3"),
    "l_recording_recording": ("id", "id:0 link:1 entity0:2 entity1:3"),
    "isrc": ("id", "id:0 recording:1 isrc:2"),
}
LOOKUPS = {
    "artist": "type area", "iso_3166_1": "area", "artist_credit_name": "artist",
    "release_group": "artist_credit type", "release": "artist_credit release_group",
    "medium": "release", "track": "recording medium", "link": "link_type", "link_type": "gid",
    "link_attribute": "attribute_type", "link_attribute_type": "gid",
    "l_artist_url": "link entity0 entity1", "l_recording_url": "link entity0 entity1",
    "l_recording_recording": "link entity0 entity1", "isrc": "recording",
}
DEPENDANT_FIELDS = {
    "artist": {"id", "gid"},
    "release_group": {"id", "gid", "type"},
    "release": {"id", "gid"},
    "recording": {"id", "gid"},
}


def shape(table):
    keys, spec = SOURCE[table]
    fields = dict(pair.split(":") for pair in spec.split())
    return keys.split(), fields


def convert(column, field):
    if field is None or column in TEXT_COLUMNS:
        return field
    if not re.fullmatch(r"-?[0-9]{1,10}", field) or not -(2**31) <= int(field) < 2**31:
        raise RefreshError("invalid_source_value")
    return int(field)


def baseline_values(path, table, fields):
    for row in rows(path / table, FIELD_COUNTS[table]):
        yield tuple(convert(column, None if value(row[int(index)]) is None else decode_copy_text(row[int(index)]))
                    for column, index in fields.items())


def seed(dump, output):
    expected = {"REPLICATION_SEQUENCE": str(BASELINE), "SCHEMA_SEQUENCE": str(SCHEMA_SEQUENCE),
                "TIMESTAMP": BASELINE_TIMESTAMP.replace("T", " ").removesuffix(":00")}
    if json.loads((dump / "dump-meta.json").read_text())["meta"] != expected:
        raise RefreshError("invalid_source_baseline")
    if output.exists():
        raise RefreshError("source_store_already_exists")
    with tempfile.TemporaryDirectory(dir=output.parent) as directory:
        candidate = Path(directory) / "source.sqlite"
        with closing(sqlite3.connect(candidate)) as db, db:
            db.execute("PRAGMA temp_store=FILE")
            db.execute(f"PRAGMA user_version={SOURCE_FORMAT}")
            db.execute("CREATE TABLE state (seq INTEGER NOT NULL, digest TEXT NOT NULL, timestamp TEXT NOT NULL, "
                       "sql BLOB NOT NULL)")
            for table in SOURCE:
                keys, fields = shape(table)
                # The store must match the pinned baseline file, which has no
                # track names. connect() adds them.
                if table == "track":
                    del fields["name"]
                columns = ", ".join(f"{col} {'TEXT' if col in TEXT_COLUMNS else 'INTEGER'}"
                                    f"{' NOT NULL' if col in keys else ''}" for col in fields)
                db.execute(f"CREATE TABLE {table} ({columns}, PRIMARY KEY ({','.join(keys)}))")
                query = f"INSERT INTO {table} VALUES ({','.join('?' for _ in fields)})"
                source = iter(baseline_values(dump, table, fields))
                while batch := list(itertools.islice(source, 4096)):
                    if shutil.disk_usage(output.parent).free < 70_000_000_000:
                        raise RefreshError("source_store_headroom")
                    db.executemany(query, batch)
                for column in LOOKUPS.get(table, "").split():
                    db.execute(f"CREATE INDEX lookup_{table}_{column} ON {table}({column})")
                db.commit()
            db.execute("INSERT INTO state VALUES (?, ?, ?, X'')", (BASELINE, BASELINE_DIGEST, BASELINE_TIMESTAMP))
        # An atomic link avoids replacing a checkpoint created by another seed.
        output.hardlink_to(candidate)


def connect(path):
    if not path.is_file():
        raise RefreshError("source_checkpoint_missing")
    db = sqlite3.connect(path)
    try:
        version = db.execute("PRAGMA user_version").fetchone()[0]
        if version not in (SOURCE_FORMAT, LINK_FORMAT, TITLE_FORMAT):
            raise RefreshError("source_format_change")
        db.execute("PRAGMA synchronous=FULL")
        db.execute("PRAGMA temp_store=FILE")
        if version != TITLE_FORMAT:
            add_track_names(db)
        for name in ("dirty", "scope"):
            db.execute(f"CREATE TEMP TABLE {name} (kind TEXT NOT NULL, id INTEGER NOT NULL, PRIMARY KEY (kind,id))")
    except Exception:
        db.close()
        raise
    return db


def add_track_names(db):
    # MusicBrainz never stores an empty track name, so NULL means unknown.
    # Packets name the tracks they touch from `since` on, fill_track_names the
    # rest. An unnamed store projects no titles, so replay waits until `state`
    # says the mirror holds none or the backfill published them.
    db.execute("PRAGMA synchronous=EXTRA")
    with db:
        db.execute("BEGIN IMMEDIATE")
        db.execute("ALTER TABLE track ADD COLUMN name TEXT")
        db.execute("CREATE TABLE track_title (since INTEGER NOT NULL, state TEXT NOT NULL "
                   "CHECK (state IN ('unchecked','untitled','published')))")
        db.execute("INSERT INTO track_title SELECT seq, 'unchecked' FROM state")
        db.execute(f"PRAGMA user_version={TITLE_FORMAT}")
    db.execute("PRAGMA synchronous=FULL")


def fill_track_names(db, dump):
    meta = json.loads((dump / "dump-meta.json").read_text())["meta"]
    _, fields = shape("track")
    with db:
        db.execute("BEGIN IMMEDIATE")
        ((since, current),) = db.execute("SELECT since, seq FROM track_title, state").fetchall()
        sequence = meta.get("REPLICATION_SEQUENCE", "")
        if (meta.get("SCHEMA_SEQUENCE") != str(SCHEMA_SEQUENCE) or not sequence.isdigit()
                or not since <= int(sequence) <= current):
            raise RefreshError("track_name_dump_out_of_range")
        # A track still unnamed has not changed since `since`, so the dump
        # must hold it unchanged. Anything else leaves it unnamed and refuses.
        source = iter(baseline_values(dump, "track", fields))
        while batch := list(itertools.islice(source, 4096)):
            db.executemany("UPDATE track SET name=? WHERE id=? AND recording IS ? AND medium IS ? AND position IS ? "
                           "AND name IS NULL", ((row[4], *row[:4]) for row in batch))
        if db.execute("SELECT 1 FROM track WHERE name IS NULL LIMIT 1").fetchone():
            raise RefreshError("track_names_incomplete")


def mark_dirty(db, table, owners, changed=None):
    kinds = [table]
    fields = DEPENDANT_FIELDS.get(table)
    if fields and (changed is None or fields.intersection(changed)):
        kinds.append(f"{table}_dependants")
    db.executemany("INSERT OR IGNORE INTO dirty VALUES (?,?)",
                   ((kind, owner) for kind in kinds for owner in owners))


def mutate(db, change):
    if change.table not in SOURCE:
        return
    table = change.table
    keys, fields = shape(table)
    owner = next(iter(fields))
    values = {column: convert(column, field) for column, field in change.values.items() if column in fields}
    if change.operation == "i":
        if values.keys() != fields.keys():
            raise RefreshError("incomplete_source_row")
        db.execute(f"INSERT INTO {table} VALUES ({','.join('?' for _ in fields)})",
                   tuple(values[c] for c in fields))
        mark_dirty(db, table, (values[owner],))
        return

    if not set(keys) <= change.key.keys():
        raise RefreshError("source_key_mismatch")
    # Legacy packets carry the primary key and may include foreign keys.
    # Compare every old value we retained, including nullable columns.
    # An unknown (NULL) track name matches any old name.
    known = tuple(column for column in fields if column in change.key)
    condition = " AND ".join(f"({column} IS ? OR {column} IS NULL)" if (table, column) == ("track", "name")
                             else f"{column} IS ?" for column in known)
    args = tuple(convert(column, change.key[column]) for column in known)
    columns = (owner, *(column for column in values if column != owner))
    row = db.execute(f"SELECT {','.join(columns)} FROM {table} WHERE {condition}", args).fetchone()
    if row is None:
        raise RefreshError("source_row_missing")
    if change.operation == "d":
        db.execute(f"DELETE FROM {table} WHERE {condition}", args)
        mark_dirty(db, table, (row[0],))
        return

    # Legacy updates carry full new rows. Unchanged retained fields cannot
    # change output or invalidate dependant projections.
    changed = {column: values[column] for column, old in zip(columns, row)
               if column in values and values[column] != old}
    if not changed:
        return
    assignment = ",".join(f"{column}=?" for column in changed)
    db.execute(f"UPDATE {table} SET {assignment} WHERE {condition}", (*changed.values(), *args))
    mark_dirty(db, table, (row[0], changed.get(owner, row[0])), changed)
