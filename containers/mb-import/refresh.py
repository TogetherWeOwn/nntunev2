#!/usr/bin/env python3
"""Apply a delta between verified Rank 157-style CC0 curated snapshots."""

import argparse
import fcntl
import hashlib
import json
import os
import re
import shutil
import subprocess
import tempfile
import time
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import IO

import placement
from etl import COPY_ENCODE, MAX_COPY_ROW, NULL, decode_copy_text, validate_timestamp
from placement import SCHEMA_SEQUENCE, STATE, RefreshError

TableLayout = tuple[str, tuple[int, ...], tuple[int, ...]]
TABLES: dict[str, TableLayout] = {
    "artist": ("mbid name sort_name \"type\" country", (0,), (3, 4)),
    "release_group": ("mbid name artist_mbid \"type\"", (0,), (2, 3)),
    "release": ("mbid artist_mbid title release_type year caa_url release_group_mbid", (0,), (1, 3, 4, 5, 6)),
    "recording": ("mbid release_mbid title track_no duration_ms", (0,), (1, 3, 4)),
    "track": ("release_mbid recording_mbid medium_no track_no title", (0, 2, 3), (4,)),
    "url": ("mbid url", (0,), ()),
    "artist_url": ("artist_mbid url_mbid link_name", (0, 1, 2), ()),
    "recording_url": ("recording_mbid url_mbid link_name is_video", (0, 1, 2), ()),
    "recording_music_video": ("recording_a_mbid recording_b_mbid", (0, 1), ()),
    "recording_isrc": ("recording_mbid isrc", (0, 1), ()),
}
LAG_LIMIT_SECONDS = 96 * 60 * 60
SEARCH_VIEWS_INTERVAL = 24 * 60 * 60
SEARCH_VIEWS = ["public.mb_search_artist", "public.mb_search_album", "public.mb_search_track"]
SEARCH_VIEWS_TIMEOUT = 3300000


class MirrorSqlError(RefreshError):
    def __init__(self, sqlstate):
        super().__init__("mirror transaction or connection failed")
        self.sqlstate = sqlstate


@dataclass(frozen=True)
class Snapshot:
    directory: Path
    sequence: int
    schema: int
    timestamp: datetime
    hashes: dict[str, str]
    digest: str

    @classmethod
    def read(cls, directory):
        metadata = json.loads((directory / "dump-meta.json").read_text())["meta"]
        sequence = int(metadata["REPLICATION_SEQUENCE"])
        schema = int(metadata["SCHEMA_SEQUENCE"])
        timestamp = datetime.fromisoformat(validate_timestamp(metadata["TIMESTAMP"]))
        if sequence <= 0 or sequence > 2**63 - 1 or str(sequence) != directory.name:
            raise RefreshError("invalid snapshot sequence")
        if schema != SCHEMA_SEQUENCE:
            raise RefreshError("schema_sequence_change")

        hashes = {}
        for line in (directory / "curated.sha256").read_text().splitlines():
            match = re.fullmatch(r"([a-f0-9]{64})  mbdump-([a-z_]+)\.tsv", line)
            if not match or match[2] not in TABLES or match[2] in hashes:
                raise RefreshError("invalid curated checksum list")
            hashes[match[2]] = match[1]
        if hashes.keys() != TABLES.keys():
            raise RefreshError("incomplete curated checksum list")
        document = json.dumps([sequence, schema, timestamp.isoformat(), hashes], sort_keys=True)
        return cls(directory, sequence, schema, timestamp, hashes, hashlib.sha256(document.encode()).hexdigest())


def normalized_row(raw, columns, nullable, timestamp):
    if not raw.endswith(b"\n") or len(raw) > MAX_COPY_ROW or b"\0" in raw or b"\r" in raw:
        raise RefreshError("invalid curated COPY row")
    fields = raw[:-1].decode().split("\t")
    if len(fields) != len(columns) + 1 or datetime.fromisoformat(fields.pop()) != timestamp:
        raise RefreshError("curated row does not match snapshot shape or timestamp")
    for position, column in enumerate(columns):
        field = fields[position]
        if field == NULL or (not field and position in nullable):
            if position not in nullable:
                raise RefreshError("null in required curated field")
            fields[position] = NULL
            continue
        decoded = decode_copy_text(field) if "\\" in field else field
        if column.endswith("mbid"):
            if not re.fullmatch(r"[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}", decoded):
                raise RefreshError("invalid curated MBID")
            decoded = decoded.lower()
        elif column in ("year", "track_no", "medium_no", "duration_ms"):
            decoded = str(int(decoded))
        elif column == "isrc":
            decoded = decoded.upper()
        fields[position] = decoded.translate(COPY_ENCODE)
    return [field.encode() for field in fields]


def sort_snapshot(snapshot, table, work, name):
    column_string, keys, nullable = TABLES[table]
    columns = column_string.split()
    destination = work / name
    command = ["sort", "--parallel=1", "-S", "128M", "-T", str(work), "-t", "\t"]
    command.extend(f"-k{i + 1},{i + 1}" for i in keys)
    checksum = hashlib.sha256()
    with (snapshot.directory / f"mbdump-{table}.tsv").open("rb") as source, destination.open("wb") as output:
        with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=output, env={"LC_ALL": "C"}) as sorter:
            for raw in iter(lambda: source.readline(MAX_COPY_ROW + 1), b""):
                checksum.update(raw)
                fields = normalized_row(raw, columns, nullable, snapshot.timestamp)
                sorter.stdin.write(b"\t".join(fields) + b"\n")
            sorter.stdin.close()
            if sorter.wait():
                raise RefreshError("curated sort failed")
    if checksum.hexdigest() != snapshot.hashes[table]:
        raise RefreshError("curated_checksum_mismatch")
    return destination


def keyed_rows(source, keys):
    previous = None
    for row in source:
        fields = row[:-1].split(b"\t")
        key = tuple(fields[i] for i in keys)
        if previous is not None and key <= previous:
            raise RefreshError("duplicate or unordered curated key")
        previous = key
        yield key, row


def write_delta(table, before, after, sql, target_prefix="public.mb_", tables=TABLES):
    column_string, keys, _ = tables[table]
    column_names = column_string.split()
    columns = ",".join(column_names)
    key = ",".join(column_names[i] for i in keys)
    with (before.open("rb") as old_source, after.open("rb") as new_source,
          tempfile.TemporaryFile(dir=before.parent) as removed, tempfile.TemporaryFile(dir=before.parent) as added):
        old_rows, new_rows = keyed_rows(old_source, keys), keyed_rows(new_source, keys)
        old, new = next(old_rows, None), next(new_rows, None)
        while old is not None or new is not None:
            if new is None or (old is not None and old[0] < new[0]):
                removed.write(old[1])
                old = next(old_rows, None)
            elif old is None or new[0] < old[0]:
                added.write(new[1])
                new = next(new_rows, None)
            else:
                if old[1] != new[1]:
                    removed.write(old[1])
                    added.write(new[1])
                old, new = next(old_rows, None), next(new_rows, None)

        for direction, rows in (("old", removed), ("new", added)):
            name = f"{direction}_{table}"
            emit(sql, f"CREATE TEMP TABLE {name} (LIKE {target_prefix}{table} INCLUDING DEFAULTS, PRIMARY KEY ({key}));",
                 f"COPY {name} ({columns}) FROM STDIN;")
            rows.seek(0)
            shutil.copyfileobj(rows, sql)
            emit(sql, r"\.")


def emit(sql: IO[bytes], *lines: str):
    sql.write(("\n".join(lines) + "\n").encode())


def write_changes(sql, timestamp):
    for table, (column_string, keys, _) in TABLES.items():
        columns = column_string.split()
        key_columns = [columns[i] for i in keys]
        key = ",".join(key_columns)
        target = f"public.mb_{table}"
        live = f"live.{key_columns[0]}"
        old = f"old.{key_columns[0]}"
        live_row = ",".join(f"live.{column}" for column in columns)
        old_row = ",".join(f"old.{column}" for column in columns)
        values = ",".join(columns)
        updates = ",".join(f"{column}=EXCLUDED.{column}" for column in (*columns, "updated_at")
                           if column not in key_columns)
        emit(sql, "DO $$ BEGIN",
             f"IF EXISTS (SELECT FROM old_{table} old LEFT JOIN {target} live USING ({key}) "
             f"WHERE {live} IS NULL OR ROW({live_row}) IS DISTINCT FROM ROW({old_row}))",
             f"OR EXISTS (SELECT FROM new_{table} new JOIN {target} live USING ({key}) "
             f"LEFT JOIN old_{table} old USING ({key}) WHERE {old} IS NULL) THEN",
             "RAISE EXCEPTION 'mirror changed outside the current snapshot'; END IF; END $$;",
             f"INSERT INTO {target} ({values},updated_at) SELECT {values},'{timestamp.isoformat()}' FROM new_{table}",
             f"ON CONFLICT ({key}) DO UPDATE SET {updates};")
    for table in reversed(TABLES):
        column_string, keys, _ = TABLES[table]
        key_columns = [column_string.split()[i] for i in keys]
        key = ",".join(key_columns)
        match = " AND ".join(f"live.{column}=old.{column}" for column in key_columns)
        emit(sql, f"DELETE FROM public.mb_{table} live USING old_{table} old",
             f"WHERE {match} AND NOT EXISTS (SELECT FROM new_{table} new WHERE ROW({key}) = "
             f"ROW({','.join(f'old.{column}' for column in key_columns)}));")


def psql(*, statement=None, script=None, statement_timeout=300000):
    if isinstance(statement, placement.DirectDrain):
        return statement.run()
    try:
        command = ["psql", "-XqAt", "-v", "ON_ERROR_STOP=1", "-v", "VERBOSITY=sqlstate"]
        if statement is not None:
            command.extend(["-c", statement])
        env = {**os.environ, "LC_ALL": "C", "PGCONNECT_TIMEOUT": "15", "PGGSSENCMODE": "disable",
               "PGOPTIONS": f"-c lock_timeout=15000 -c statement_timeout={statement_timeout}"}
        result = subprocess.run(command, stdin=script, capture_output=True, env=env,
                                check=True, text=True, timeout=3600)
    except subprocess.CalledProcessError as error:
        # Report only the server's SQLSTATE. Even terse connection errors can
        # include connection details, so never return raw stderr.
        match = re.search(r"^ERROR: +([0-9A-Z]{5})$", error.stderr or "", re.MULTILINE)
        if match:
            raise MirrorSqlError(match[1]) from None
        raise RefreshError("mirror transaction or connection failed") from None
    except subprocess.SubprocessError as error:
        raise RefreshError("mirror transaction or connection failed") from error
    return result.stdout.strip()


def refresh_search_views(work):
    stamp = work / "search-views.refreshed"
    if stamp.exists() and time.time() - stamp.stat().st_mtime < SEARCH_VIEWS_INTERVAL:
        return False
    psql(statement="SELECT public.mb_refresh_search()", statement_timeout=SEARCH_VIEWS_TIMEOUT)
    stamp.touch()
    # A rebuilt view has no visibility map until it is vacuumed, so the
    # index-only prefix scans read the heap. VACUUM cannot run inside the
    # function, and the job's role holds MAINTAIN on the views (0100). Without
    # it VACUUM only warns and exits 0, so check the grant first. The stamp is
    # already touched: a failure here must not rebuild the views hourly.
    if psql(statement=f"SELECT bool_and(has_table_privilege(v, 'MAINTAIN')) FROM unnest(ARRAY{SEARCH_VIEWS}) v") != "t":
        raise RefreshError("search_views_vacuum_not_granted")
    psql(statement=f"VACUUM {', '.join(SEARCH_VIEWS)}")
    return True


def apply(before: Snapshot, after: Snapshot, work):
    if after.sequence <= before.sequence or after.timestamp <= before.timestamp:
        raise RefreshError("snapshot must advance sequence and timestamp")
    close, guard, finish = placement.claim(
        "snapshot", (before.sequence, before.digest), (after.sequence, after.digest))
    with tempfile.TemporaryFile(dir=work) as sql:
        emit(sql, "BEGIN;", guard, "SET LOCAL search_path = pg_catalog, pg_temp;",
             "DO $$ BEGIN",
             f"IF NOT EXISTS (SELECT FROM {STATE} WHERE singleton AND sequence={before.sequence} "
             f"AND schema_sequence={before.schema} AND snapshot_sha256='{before.digest}' FOR UPDATE) THEN",
             "RAISE EXCEPTION 'snapshot state changed'; END IF; END $$;",
             "LOCK TABLE " + ",".join(f"public.mb_{table}" for table in TABLES) + " IN SHARE ROW EXCLUSIVE MODE;")
        for table in TABLES:
            old = sort_snapshot(before, table, work, "old.sorted")
            new = sort_snapshot(after, table, work, "new.sorted")
            write_delta(table, old, new, sql)
            old.unlink()
            new.unlink()
        write_changes(sql, after.timestamp)
        emit(sql, f"UPDATE {STATE} SET sequence={after.sequence},snapshot_sha256='{after.digest}',"
             f"published_at='{after.timestamp.isoformat()}' WHERE singleton;", "COMMIT;")
        sql.seek(0)
        psql(statement=close)
        psql(script=sql)
        psql(statement=finish)


def cycle(spool, work):
    fields = psql(statement=f"SELECT sequence,schema_sequence,snapshot_sha256 FROM {STATE} WHERE singleton").split("|")
    if len(fields) != 3:
        raise RefreshError("mirror refresh baseline is unseeded")
    sequence, schema, digest = fields
    if int(schema) != SCHEMA_SEQUENCE:
        raise RefreshError("schema_sequence_change")
    before = Snapshot.read(spool / sequence)
    if before.digest != digest:
        raise RefreshError("mirror baseline checksum mismatch")
    psql(statement=placement.recover("snapshot", before.sequence, before.digest))
    for path in sorted((path for path in spool.iterdir() if path.is_dir() and re.fullmatch(r"[1-9][0-9]{0,18}", path.name)
                        and int(path.name) > before.sequence), key=lambda path: int(path.name)):
        after = Snapshot.read(path)
        apply(before, after, work)
        before = after
    return before


def require_verified_transport():
    host = os.environ.get("PGHOST", "")
    database = os.environ.get("PGDATABASE", "")
    if (not re.fullmatch(r"[A-Za-z0-9.:-]+", host) or not re.fullmatch(r"[A-Za-z0-9_.-]+", database)
            or os.environ.get("PGSERVICE")
            or os.environ.get("PGSSLMODE") != "verify-full"):
        raise RefreshError("mirror connection requires direct TLS verify-full")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--spool", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--alert-command", type=Path, required=True)
    args = parser.parse_args(argv)
    started = time.monotonic()
    report = {"job": "mb-cc0-refresh"}
    status = 0
    try:
        require_verified_transport()
        with (args.work / "refresh.lock").open("a") as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                return 0
            with tempfile.TemporaryDirectory(dir=args.work) as work:
                current = cycle(args.spool, Path(work))
            refresh_search_views(args.work)
            lag = max(0, int((datetime.now(timezone.utc) - current.timestamp).total_seconds()))
            report.update(sequence=current.sequence, lag_seconds=lag)
            if lag > LAG_LIMIT_SECONDS:
                report["event"] = "lag"
    except (OSError, KeyError, TypeError, ValueError, OverflowError, RefreshError) as error:
        report["event"] = str(error) if isinstance(error, RefreshError) else "refresh_failed"
        status = 1
    report["duration_seconds"] = round(time.monotonic() - started, 3)
    payload = json.dumps(report)
    print(payload, flush=True)
    if "event" in report:
        try:
            subprocess.run([str(args.alert_command)], input=payload + "\n", text=True, env={},
                           timeout=15, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        except (OSError, subprocess.SubprocessError):
            print("mb-cc0-refresh: alert delivery failed", flush=True)
            status = 1
    return status


if __name__ == "__main__":
    raise SystemExit(main())
