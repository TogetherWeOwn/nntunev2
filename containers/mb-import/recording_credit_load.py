#!/usr/bin/env python3
"""Fill public.mb_recording_credit (0086) from the CC0 core dump.

  recording_credit_load.py extract <dump> <keep-file> <out.tsv> --scratch <dir>
  recording_credit_load.py load <in.tsv> [--chunk-rows 5000] [--pause 0.25]

<dump> is an extracted core dump directory (`artist`, `artist_credit_name`,
`recording`, as plain files, `.gz`, or under `mbdump/`), the path of
`mbdump.tar.bz2` (streamed, never unpacked), or `-` for an uncompressed tar on
stdin. <keep-file> holds one recording MBID per line (the `mbid` column of
`mb_search_track`); every other recording is dropped.

`extract` joins recording -> artist_credit_name -> artist in a SQLite file under
--scratch and writes COPY text format `recording_mbid, position, artist_mbid,
credited_name, join_phrase` ordered by (recording, position). Name and join
phrase pass through exactly as upstream wrote them, escapes included. Memory is
the keep-file (about 250 MB for 1.5M MBIDs); the rest is on disk.

`load` upserts the TSV through psql in chunks of whole recordings, skipping
recordings absent from mb_recording and deleting stale positions of the
recordings it writes. It is idempotent. Credentials come from the PG*
environment (see pg-env.sh); nothing credential-bearing is ever in argv.
"""

import argparse
import gzip
import os
import re
import sqlite3
import subprocess
import sys
import tarfile
import time
from pathlib import Path

# 1-based upstream column positions are in etl.py; these are the 0-based
# indexes of the columns this loader reads, with each table's field count.
FIELD_COUNTS = {"artist": 19, "artist_credit_name": 5, "recording": 9}
ARTIST_ID, ARTIST_GID = 0, 1
CREDIT, POSITION, CREDIT_ARTIST, NAME, JOIN_PHRASE = range(5)
RECORDING_GID, RECORDING_CREDIT = 1, 3
MAX_POSITION = 32767
UUID = re.compile(rb"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")

SCHEMA = """
CREATE TABLE artist (id INTEGER PRIMARY KEY, gid TEXT NOT NULL);
CREATE TABLE credit (
    credit INTEGER NOT NULL, position INTEGER NOT NULL, artist INTEGER NOT NULL,
    name TEXT NOT NULL, join_phrase TEXT NOT NULL, PRIMARY KEY (credit, position)
) WITHOUT ROWID;
CREATE TABLE rec (gid TEXT PRIMARY KEY, credit INTEGER NOT NULL) WITHOUT ROWID;
"""
JOINED = """
SELECT r.gid, c.position, a.gid, c.name, c.join_phrase
FROM rec r JOIN credit c ON c.credit = r.credit LEFT JOIN artist a ON a.id = c.artist
ORDER BY r.gid, c.position
"""

STAGE_SQL = """BEGIN;
CREATE TEMP TABLE credit_stage (
    recording_mbid uuid, position smallint, artist_mbid uuid, credited_name text, join_phrase text
) ON COMMIT DROP;
COPY pg_temp.credit_stage FROM STDIN;
"""
APPLY_SQL = """\\.
INSERT INTO public.mb_recording_credit AS c (recording_mbid, position, artist_mbid, credited_name, join_phrase)
SELECT s.recording_mbid, s.position, s.artist_mbid, s.credited_name, s.join_phrase
FROM pg_temp.credit_stage s JOIN public.mb_recording r ON r.mbid = s.recording_mbid
ON CONFLICT (recording_mbid, position) DO UPDATE
SET artist_mbid = EXCLUDED.artist_mbid, credited_name = EXCLUDED.credited_name, join_phrase = EXCLUDED.join_phrase
WHERE (c.artist_mbid, c.credited_name, c.join_phrase)
    IS DISTINCT FROM (EXCLUDED.artist_mbid, EXCLUDED.credited_name, EXCLUDED.join_phrase);
DELETE FROM public.mb_recording_credit c
USING (SELECT DISTINCT recording_mbid FROM pg_temp.credit_stage) w
WHERE c.recording_mbid = w.recording_mbid
  AND NOT EXISTS (SELECT 1 FROM pg_temp.credit_stage s
                  WHERE s.recording_mbid = c.recording_mbid AND s.position = c.position);
COMMIT;
"""


def fail(message):
    sys.exit(f"recording_credit_load: {message}")


def read_keep(path):
    keep = set()
    with open(path, "rb") as source:
        for number, line in enumerate(source, 1):
            gid = line.strip().lower()
            if not gid:
                continue
            if not UUID.fullmatch(gid):
                fail(f"{path}: line {number} is not an MBID")
            keep.add(gid)
    if not keep:
        fail(f"{path}: no recording MBIDs")
    return keep


def split_exact(table, number, line):
    fields = line.rstrip(b"\n").split(b"\t")
    if len(fields) != FIELD_COUNTS[table]:
        fail(f"{table}: line {number} has {len(fields)} fields, expected {FIELD_COUNTS[table]}")
    return fields


def artist_rows(lines):
    for number, line in enumerate(lines, 1):
        f = split_exact("artist", number, line)
        yield int(f[ARTIST_ID]), f[ARTIST_GID].decode()


def credit_rows(lines):
    for number, line in enumerate(lines, 1):
        f = split_exact("artist_credit_name", number, line)
        position = int(f[POSITION])
        if not 0 <= position <= MAX_POSITION:
            fail(f"artist_credit_name: line {number} has position {position}")
        join_phrase = b"" if f[JOIN_PHRASE] == b"\\N" else f[JOIN_PHRASE]
        yield int(f[CREDIT]), position, int(f[CREDIT_ARTIST]), f[NAME].decode(), join_phrase.decode()


def recording_rows(keep, lines):
    for number, line in enumerate(lines, 1):
        # Only kept rows are fully parsed: the dump has tens of millions of recordings.
        head = line.split(b"\t", RECORDING_GID + 1)
        if len(head) > RECORDING_GID and head[RECORDING_GID] in keep:
            f = split_exact("recording", number, line)
            yield f[RECORDING_GID].decode(), int(f[RECORDING_CREDIT])


def table_sources(dump):
    """Yield (table, line iterator) for each needed table, in the order they can be read."""
    if dump == "-" or Path(dump).is_file():
        with (sys.stdin.buffer if dump == "-" else open(dump, "rb")) as source:
            with tarfile.open(fileobj=source, mode="r|*") as archive:
                for member in archive:
                    name = member.name.removeprefix("./")
                    if member.isfile() and name.startswith("mbdump/") and name[len("mbdump/"):] in FIELD_COUNTS:
                        yield name[len("mbdump/"):], archive.extractfile(member)
        return
    root = Path(dump)
    for table in FIELD_COUNTS:
        for path, opener in ((root / table, open), (root / f"{table}.gz", gzip.open),
                             (root / "mbdump" / table, open)):
            if path.is_file():
                with opener(path, "rb") as lines:
                    yield table, lines
                break


def extract(dump, keep_path, out_path, scratch):
    keep = read_keep(keep_path)
    scratch = Path(scratch)
    scratch.mkdir(parents=True, exist_ok=True)
    os.environ["SQLITE_TMPDIR"] = str(scratch)
    db_path = scratch / "recording_credit.sqlite"
    db_path.unlink(missing_ok=True)
    db = sqlite3.connect(db_path)
    db.executescript("PRAGMA journal_mode = OFF; PRAGMA synchronous = OFF; PRAGMA temp_store = FILE;" + SCHEMA)
    inserts = {
        "artist": ("INSERT INTO artist VALUES (?, ?)", artist_rows),
        "artist_credit_name": ("INSERT INTO credit VALUES (?, ?, ?, ?, ?)", credit_rows),
        "recording": ("INSERT INTO rec VALUES (?, ?)", lambda lines: recording_rows(keep, lines)),
    }
    seen = set()
    for table, lines in table_sources(dump):
        if table in seen:
            fail(f"{table}: appears twice in the dump")
        seen.add(table)
        sql, rows = inserts[table]
        db.executemany(sql, rows(lines))
        db.commit()
        print(f"read {table}", file=sys.stderr)
    if seen != set(FIELD_COUNTS):
        fail(f"dump is missing {', '.join(sorted(set(FIELD_COUNTS) - seen))}")

    found = db.execute("SELECT count(*) FROM rec").fetchone()[0]
    if not found:
        fail("none of the keep-list recordings is in the dump")
    out_path = Path(out_path)
    part = out_path.with_name(out_path.name + ".part")
    rows = recordings = 0
    last = None
    with open(part, "w", encoding="utf-8", newline="\n") as out:
        for recording, position, artist, name, join_phrase in db.execute(JOINED):
            if artist is None:
                fail(f"recording {recording} credits an artist that is not in the dump")
            out.write(f"{recording}\t{position}\t{artist}\t{name}\t{join_phrase}\n")
            rows += 1
            recordings += recording != last
            last = recording
    part.replace(out_path)
    db.close()
    db_path.unlink()
    print(f"kept {len(keep)} MBIDs, {found} in the dump, {recordings} with credits, {rows} rows", file=sys.stderr)


def chunks(path, chunk_rows):
    """Yield lists of TSV lines, never splitting one recording across chunks."""
    chunk, recording = [], None
    with open(path, "rb") as source:
        for number, line in enumerate(source, 1):
            fields = line.rstrip(b"\n").split(b"\t")
            if len(fields) != 5 or not UUID.fullmatch(fields[0]):
                fail(f"{path}: line {number} is not a credit row")
            if len(chunk) >= chunk_rows and fields[0] != recording:
                yield chunk
                chunk = []
            chunk.append(line.rstrip(b"\n") + b"\n")
            recording = fields[0]
    if chunk:
        yield chunk


def load(path, chunk_rows, pause):
    started = time.monotonic()
    rows = count = 0
    for chunk in chunks(path, chunk_rows):
        script = STAGE_SQL.encode() + b"".join(chunk) + APPLY_SQL.encode()
        done = subprocess.run(["psql", "-X", "-q", "-v", "ON_ERROR_STOP=1", "-f", "-"],
                              input=script, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        if done.returncode:
            fail(f"psql failed in chunk {count + 1} (nothing of it was applied): "
                 + done.stderr.decode(errors="replace").strip()[-400:])
        rows += len(chunk)
        count += 1
        if count % 50 == 0:
            print(f"{rows} rows in {count} chunks", file=sys.stderr)
        time.sleep(pause)
    print(f"loaded {rows} rows in {count} chunks, {time.monotonic() - started:.0f}s", file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    modes = parser.add_subparsers(dest="mode", required=True)
    one = modes.add_parser("extract")
    one.add_argument("dump")
    one.add_argument("keep_file")
    one.add_argument("out_tsv")
    one.add_argument("--scratch", required=True)
    two = modes.add_parser("load")
    two.add_argument("tsv")
    two.add_argument("--chunk-rows", type=int, default=5000)
    two.add_argument("--pause", type=float, default=0.25)
    args = parser.parse_args()
    if args.mode == "extract":
        extract(args.dump, args.keep_file, args.out_tsv, args.scratch)
    else:
        load(args.tsv, args.chunk_rows, args.pause)


if __name__ == "__main__":
    main()
