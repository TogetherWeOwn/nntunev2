#!/usr/bin/env python3
"""Apply the signed MusicBrainz packet sequence to the isolated mirror."""

import argparse
import fcntl
import json
import os
import re
import sqlite3
import subprocess
import tempfile
import time
from contextlib import closing
from datetime import datetime, timezone
from pathlib import Path

import live_feed
from check_feed_access import TOKEN_FILE, read_token
from live_projection import project, scopes
from live_source import BASELINE, SOURCE_FORMAT, mutate, seed
from refresh import (
    SCHEMA_SEQUENCE, STATE, TABLES, RefreshError, emit, psql,
    require_verified_transport, write_changes, write_delta,
)

LAG_LIMIT = 6 * 60 * 60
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
    previous, timestamp, _ = local_state(db)
    if packet.sequence <= previous[0]:
        return False
    if packet.sequence != previous[0] + 1 or packet.timestamp <= timestamp:
        raise RefreshError("sequence_gap")
    with db:
        db.execute("BEGIN IMMEDIATE")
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


def connect(path):
    if not path.is_file():
        raise RefreshError("source_checkpoint_missing")
    db = sqlite3.connect(path)
    try:
        if db.execute("PRAGMA user_version").fetchone()[0] != SOURCE_FORMAT:
            raise RefreshError("source_format_change")
        db.execute("PRAGMA synchronous=FULL")
        db.execute("PRAGMA temp_store=FILE")
        for name in ("dirty", "scope"):
            db.execute(f"CREATE TEMP TABLE {name} (kind TEXT NOT NULL, id INTEGER NOT NULL, PRIMARY KEY (kind,id))")
    except Exception:
        db.close()
        raise
    return db


def cycle(args, report):
    require_verified_transport()
    token = read_token(args.token_file)
    with closing(connect(args.work / "source.sqlite")) as db:
        sequence, timestamp = publish(db, args.work)
        report.update(sequence=sequence, published_at=timestamp.isoformat())
        last = sequence
        while (latest := live_feed.latest(token)) != last:
            if latest < last:
                raise RefreshError("feed_checkpoint_regressed")
            for number in range(last + 1, latest + 1):
                packet = live_feed.download(number, token, args.keyring, args.signer, args.work)
                stage_packet(db, packet, args.work)
                last, timestamp = publish(db, args.work)
                report.update(sequence=last, published_at=timestamp.isoformat(), applied=last - sequence)


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--work", type=Path, required=True)
    commands = cli.add_subparsers(dest="command", required=True)
    prepare = commands.add_parser("prepare")
    prepare.add_argument("dump", type=Path)
    run = commands.add_parser("run")
    run.add_argument("--keyring", type=Path, required=True)
    run.add_argument("--signer", required=True)
    run.add_argument("--token-file", type=Path, default=TOKEN_FILE)
    run.add_argument("--alert-command", type=Path, required=True)
    args = cli.parse_args(argv)
    start = time.monotonic()
    report = {"job": "mb-live-replay", "applied": 0}
    status = 0
    try:
        with (args.work / "replay.lock").open("a") as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                return 0
            if args.command == "prepare":
                seed(args.dump, args.work / "source.sqlite")
                report.update(sequence=BASELINE)
            else:
                cycle(args, report)
    except RefreshError as error:
        reason = str(error)
        report["event"] = reason if re.fullmatch(r"[a-z][a-z0-9_]{0,47}", reason) else "mirror_replay_failed"
        status = 1
    except (OSError, sqlite3.Error, ValueError, TypeError, KeyError, subprocess.SubprocessError):
        report["event"], status = "replay_failed", 1
    if "published_at" in report:
        stamp = datetime.fromisoformat(report["published_at"])
        report["lag_seconds"] = max(0, int((datetime.now(timezone.utc) - stamp).total_seconds()))
        if report["lag_seconds"] > LAG_LIMIT:
            report.setdefault("event", "lag")
    report["duration_seconds"] = round(time.monotonic() - start, 3)
    report["observed_at"] = datetime.now(timezone.utc).isoformat()
    payload = json.dumps(report)
    print(payload, flush=True)
    if args.command == "run" and "event" in report:
        try:
            subprocess.run([str(args.alert_command)], input=payload + "\n", text=True, env={}, check=True,
                           timeout=15, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        except (OSError, subprocess.SubprocessError):
            print("mb-live-replay: alert delivery failed", flush=True)
            status = 1
    return status


if __name__ == "__main__":
    raise SystemExit(main())
