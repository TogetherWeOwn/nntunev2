#!/usr/bin/env python3
"""Fill public.mb_recording_display_title (0088) from the CC0 core dump.

  recording_display_title_load.py extract <dump> <out.tsv> --scratch <dir>
  recording_display_title_load.py load <in.tsv> [--prune] [--chunk-rows 5000] [--pause 0.25]

<dump> is an extracted core dump directory (`recording`, `recording_alias`, as
plain files, `.gz`, or under `mbdump/`), the path of `mbdump.tar.bz2` (streamed,
never unpacked), or `-` for an uncompressed tar on stdin.

A title is symbol-only when it is not empty and holds no letter or number (see
is_symbol_only). For each symbol-only recording `extract` picks one alias that
does hold a letter or number and has not ended: a primary alias (primary_for_locale
= 't') first, then one that is not a search hint (alias type 2, meant for search,
not display), then the lowest alias id. Recordings with no such alias get no row. It writes
COPY text format `recording_mbid, title` ordered by recording, with the title
as upstream wrote it, escapes included. Candidate aliases wait in a SQLite file
under --scratch because the tar can list the alias table before the recording
table.

`load` upserts the TSV through psql in chunks, skipping recordings absent from
mb_recording. With --prune it then deletes rows whose recording is not in the
TSV. It is idempotent. Credentials come from the PG* environment (see
pg-env.sh); nothing credential-bearing is ever in argv.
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

# 0-based indexes of the columns this loader reads (etl.py has them 1-based),
# with each table's field count.
FIELD_COUNTS = {"recording": 9, "recording_alias": 16}
RECORDING_ID, RECORDING_GID, RECORDING_NAME = range(3)
ALIAS_ID, ALIAS_RECORDING, ALIAS_NAME, ALIAS_TYPE, ALIAS_PRIMARY, ALIAS_ENDED = 0, 1, 2, 6, 14, 15
SEARCH_HINT = b"2"
UUID = re.compile(rb"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")
ASCII_ALNUM = re.compile(rb"[A-Za-z0-9]")
COPY_ESCAPE = re.compile(rb"\\(x[0-9a-fA-F]{1,2}|[0-7]{1,3}|[bfnrtv\\])?")
COPY_NAMED = {b"b": b"\b", b"f": b"\f", b"n": b"\n", b"r": b"\r", b"t": b"\t", b"v": b"\v", b"\\": b"\\"}

SCHEMA = """
CREATE TABLE rec (id INTEGER PRIMARY KEY, gid TEXT NOT NULL);
CREATE TABLE alias (id INTEGER PRIMARY KEY, rec INTEGER NOT NULL, prim INTEGER NOT NULL, hint INTEGER NOT NULL, name TEXT NOT NULL);
CREATE INDEX alias_rec ON alias (rec, prim DESC, hint, id);
"""
JOINED = """
SELECT r.gid, (SELECT a.name FROM alias a WHERE a.rec = r.id ORDER BY a.prim DESC, a.hint, a.id LIMIT 1) AS title
FROM rec r WHERE title IS NOT NULL ORDER BY r.gid
"""

STAGE_SQL = """BEGIN;
CREATE TEMP TABLE title_stage (recording_mbid uuid, title text) ON COMMIT DROP;
COPY pg_temp.title_stage FROM STDIN;
"""
UPSERT_SQL = """\\.
INSERT INTO public.mb_recording_display_title AS d (recording_mbid, title)
SELECT s.recording_mbid, s.title
FROM pg_temp.title_stage s JOIN public.mb_recording r ON r.mbid = s.recording_mbid
ON CONFLICT (recording_mbid) DO UPDATE SET title = EXCLUDED.title
WHERE d.title IS DISTINCT FROM EXCLUDED.title;
COMMIT;
"""
PRUNE_SQL = """\\.
DELETE FROM public.mb_recording_display_title d
WHERE NOT EXISTS (SELECT 1 FROM pg_temp.title_stage s WHERE s.recording_mbid = d.recording_mbid);
COMMIT;
"""


def fail(message):
    sys.exit(f"recording_display_title_load: {message}")


def is_symbol_only(title):
    """The one rule: a non-empty title with no Unicode letter or number in it."""
    return bool(title) and not any(char.isalnum() for char in title)


def decode_copy_text(raw):
    """Decode COPY text escapes from raw bytes; the numeric ones are bytes, not code points."""
    def unescape(match):
        token = match[1]
        if token is None:
            raise ValueError("invalid COPY escape")
        if token in COPY_NAMED:
            return COPY_NAMED[token]
        return bytes([int(token[1:], 16) if token.startswith(b"x") else int(token, 8)])

    decoded = COPY_ESCAPE.sub(unescape, raw)
    if b"\0" in decoded:
        raise ValueError("NUL in COPY text")
    return decoded.decode("utf-8")


def decode_field(table, number, raw):
    try:
        return decode_copy_text(raw)
    except ValueError as error:  # UnicodeDecodeError is one
        fail(f"{table}: line {number} has an invalid name: {error}")


def split_exact(table, number, line):
    fields = line.rstrip(b"\n").split(b"\t")
    if len(fields) != FIELD_COUNTS[table]:
        fail(f"{table}: line {number} has {len(fields)} fields, expected {FIELD_COUNTS[table]}")
    return fields


def recording_rows(lines):
    """Yield (id, gid) of each recording whose title is symbol-only."""
    for number, line in enumerate(lines, 1):
        f = split_exact("recording", number, line)
        name = f[RECORDING_NAME]
        if name == b"\\N" or (b"\\" not in name and ASCII_ALNUM.search(name)):
            continue  # the dump has tens of millions of recordings; most have an ASCII letter
        if is_symbol_only(decode_field("recording", number, name)):
            gid = f[RECORDING_GID].lower()
            if not UUID.fullmatch(gid):
                fail(f"recording: line {number} has no MBID")
            yield int(f[RECORDING_ID]), gid.decode()


def alias_rows(lines):
    """Yield (id, recording id, primary, search hint, raw name) of each live alias that holds a letter or number."""
    for number, line in enumerate(lines, 1):
        f = split_exact("recording_alias", number, line)
        name = f[ALIAS_NAME]
        if name == b"\\N" or f[ALIAS_ENDED] == b"t":
            continue
        if f[ALIAS_PRIMARY] not in (b"t", b"f"):
            fail(f"recording_alias: line {number} has an invalid primary_for_locale")
        title = decode_field("recording_alias", number, name)
        if title and not is_symbol_only(title):
            yield int(f[ALIAS_ID]), int(f[ALIAS_RECORDING]), f[ALIAS_PRIMARY] == b"t", f[ALIAS_TYPE] == SEARCH_HINT, name.decode()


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


def extract(dump, out_path, scratch):
    scratch = Path(scratch)
    scratch.mkdir(parents=True, exist_ok=True)
    os.environ["SQLITE_TMPDIR"] = str(scratch)
    db_path = scratch / "recording_display_title.sqlite"
    db_path.unlink(missing_ok=True)
    db = sqlite3.connect(db_path)
    db.executescript("PRAGMA journal_mode = OFF; PRAGMA synchronous = OFF; PRAGMA temp_store = FILE;" + SCHEMA)
    inserts = {
        "recording": ("INSERT INTO rec VALUES (?, ?)", recording_rows),
        "recording_alias": ("INSERT INTO alias VALUES (?, ?, ?, ?, ?)", alias_rows),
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

    symbol_only = db.execute("SELECT count(*) FROM rec").fetchone()[0]
    out_path = Path(out_path)
    part = out_path.with_name(out_path.name + ".part")
    rows = 0
    with open(part, "w", encoding="utf-8", newline="\n") as out:
        for gid, title in db.execute(JOINED):
            out.write(f"{gid}\t{title}\n")
            rows += 1
    part.replace(out_path)
    db.close()
    db_path.unlink()
    print(f"{symbol_only} symbol-only recordings, {rows} with an alias", file=sys.stderr)


def rows_of(path):
    with open(path, "rb") as source:
        for number, line in enumerate(source, 1):
            fields = line.rstrip(b"\n").split(b"\t")
            if len(fields) != 2 or not UUID.fullmatch(fields[0]) or not fields[1]:
                fail(f"{path}: line {number} is not a display title row")
            decode_field(str(path), number, fields[1])
            yield fields[0] + b"\t" + fields[1] + b"\n"


def run_psql(script, what):
    done = subprocess.run(["psql", "-X", "-q", "-v", "ON_ERROR_STOP=1", "-f", "-"],
                          input=script, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    if done.returncode:
        fail(f"psql failed in {what} (nothing of it was applied): "
             + done.stderr.decode(errors="replace").strip()[-400:])


def load(path, prune, chunk_rows, pause):
    started = time.monotonic()
    rows = list(rows_of(path))
    if prune and not rows:
        fail(f"{path}: refusing to prune with no rows")
    chunks = [rows[start:start + chunk_rows] for start in range(0, len(rows), chunk_rows)]
    for number, chunk in enumerate(chunks, 1):
        run_psql(STAGE_SQL.encode() + b"".join(chunk) + UPSERT_SQL.encode(), f"chunk {number}")
        time.sleep(pause)
    if prune:
        run_psql(STAGE_SQL.encode() + b"".join(rows) + PRUNE_SQL.encode(), "prune")
    print(f"loaded {len(rows)} rows in {len(chunks)} chunks{' and pruned' if prune else ''}, "
          f"{time.monotonic() - started:.0f}s", file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    modes = parser.add_subparsers(dest="mode", required=True)
    one = modes.add_parser("extract")
    one.add_argument("dump")
    one.add_argument("out_tsv")
    one.add_argument("--scratch", required=True)
    two = modes.add_parser("load")
    two.add_argument("tsv")
    two.add_argument("--prune", action="store_true", help="delete rows whose recording is not in the TSV")
    two.add_argument("--chunk-rows", type=int, default=5000)
    two.add_argument("--pause", type=float, default=0.25)
    args = parser.parse_args()
    if args.mode == "extract":
        extract(args.dump, args.out_tsv, args.scratch)
    else:
        load(args.tsv, args.prune, args.chunk_rows, args.pause)


if __name__ == "__main__":
    main()
