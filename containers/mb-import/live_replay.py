"""Build and recover a per-packet mirror transaction."""

import re
import tempfile
from datetime import datetime
from pathlib import Path

from live_projection import project, scopes
from live_source import mutate
from refresh import SCHEMA_SEQUENCE, STATE, TABLES, RefreshError, emit, psql, write_changes, write_delta

MAX_OUTBOX = 128 << 20


def local_state(db):
    rows = db.execute("SELECT seq,digest,timestamp,sql FROM state LIMIT 2").fetchall()
    if len(rows) != 1:
        raise RefreshError("source_checkpoint_missing")
    sequence, digest, timestamp, sql = rows[0]
    return (sequence, digest), datetime.fromisoformat(timestamp), sql


def mirror_state():
    fields = psql(statement=f"SELECT sequence,schema_sequence,snapshot_sha256 FROM {STATE} WHERE singleton").split("|")
    if len(fields) != 3:
        raise RefreshError("mirror_checkpoint_missing")
    sequence, schema, digest = fields
    if schema != str(SCHEMA_SEQUENCE):
        raise RefreshError("schema_sequence_change")
    return int(sequence), digest


def prepare_mirror_sql(previous, packet, before, after, work):
    old_seq, old_digest = previous
    if not re.fullmatch(r"[a-f0-9]{64}", old_digest) or not re.fullmatch(r"[a-f0-9]{64}", packet.digest):
        raise RefreshError("invalid_checkpoint_digest")
    with tempfile.TemporaryFile(dir=work) as sql, tempfile.TemporaryDirectory(dir=work) as directory:
        emit(sql, "BEGIN;", "SET LOCAL search_path = pg_catalog, pg_temp;", "DO $$ BEGIN",
             f"IF NOT EXISTS (SELECT FROM {STATE} WHERE singleton AND sequence={old_seq} "
             f"AND schema_sequence={SCHEMA_SEQUENCE} AND snapshot_sha256='{old_digest}' FOR UPDATE) THEN",
             "RAISE EXCEPTION 'mirror checkpoint changed'; END IF; END $$;")
        if before != after:
            emit(sql, "LOCK TABLE " + ",".join(f"public.mb_{table}" for table in TABLES) + " IN SHARE ROW EXCLUSIVE MODE;")
            for table in TABLES:
                old, new = Path(directory) / "old", Path(directory) / "new"
                for path, rows in ((old, before[table]), (new, after[table])):
                    with path.open("wb") as stream:
                        stream.writelines(rows[key] for key in sorted(rows))
                write_delta(table, old, new, sql)
            write_changes(sql, packet.timestamp)
        emit(sql, f"UPDATE {STATE} SET sequence={packet.sequence},snapshot_sha256='{packet.digest}',"
             f"published_at='{packet.timestamp.isoformat()}' WHERE singleton;", "COMMIT;")
        if sql.tell() > MAX_OUTBOX:
            raise RefreshError("mirror_delta_too_large")
        sql.seek(0)
        return sql.read()


def stage_packet(db, packet, work):
    with db:
        db.execute("BEGIN IMMEDIATE")
        previous, timestamp, _ = local_state(db)
        if packet.sequence <= previous[0]:
            return False
        if packet.sequence != previous[0] + 1 or packet.timestamp <= timestamp:
            raise RefreshError("sequence_gap")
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
        sql = prepare_mirror_sql(previous, packet, before, after, work)
        db.execute("UPDATE state SET seq=?,digest=?,timestamp=?,sql=?",
                   (packet.sequence, packet.digest, packet.timestamp.isoformat(), sql))
    return True


def publish(db, work):
    local, timestamp, sql = local_state(db)
    remote = mirror_state()
    if local == remote:
        return local[0], timestamp
    if local[0] != remote[0] + 1 or not sql:
        raise RefreshError("checkpoint_diverged")
    # The durable SQL outbox compares its previous digest under lock. If the
    # client lost the commit response, the next cycle sees matching states.
    with tempfile.TemporaryFile(dir=work) as script:
        script.write(sql)
        script.seek(0)
        psql(script=script)
    if mirror_state() != local:
        raise RefreshError("checkpoint_diverged")
    return local[0], timestamp
