#!/usr/bin/env python3
"""Fill mb_release_barcode (0091) from the CC0 core dump, in each layout the mirror has."""

import argparse
import gzip
import re
import subprocess
import sys
import tarfile
import time
from pathlib import Path

# release: id, gid, name, artist_credit, release_group, status, packaging,
# language, script, barcode, comment, edits_pending, quality, last_updated.
RELEASE_FIELDS, RELEASE_GID, RELEASE_BARCODE = 14, 1, 9
UUID = re.compile(rb"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")
BARCODE = re.compile(rb"[0-9]{8,14}")

STAGE_SQL = """BEGIN;
CREATE TEMP TABLE barcode_stage (release_mbid uuid, barcode text) ON COMMIT DROP;
COPY pg_temp.barcode_stage FROM STDIN;
"""
ROWS = """INSERT INTO public.mb_release_barcode AS b (release_mbid, barcode)
SELECT s.release_mbid, s.barcode FROM pg_temp.barcode_stage s
JOIN public.mb_release r ON r.mbid = s.release_mbid
ON CONFLICT (release_mbid) DO UPDATE SET barcode = EXCLUDED.barcode
WHERE b.barcode IS DISTINCT FROM EXCLUDED.barcode;"""
PACKED = """WITH missing AS (
    SELECT * FROM pg_temp.barcode_stage
    EXCEPT
    SELECT * FROM mb_pruned.mb_release_barcode
    WHERE release_mbid = ANY(ARRAY(SELECT release_mbid FROM pg_temp.barcode_stage))
)
INSERT INTO mb_pruned.delta_release_barcode
SELECT m.* FROM missing m
JOIN mb_pruned.mb_release_lookup(ARRAY(SELECT release_mbid FROM missing)) r ON r.mbid = m.release_mbid
ON CONFLICT (release_mbid) DO UPDATE SET barcode = EXCLUDED.barcode;"""
# The packed layout shows the rows under its own overlay, so write the rows first. The overlay then takes only what
# they cannot hold. Each checkpoint's lock comes before its barcodes' own, in the order replay takes them.
UPSERT_SQL = f"""\\.
-- Undo cannot revoke the schema owner's access. Once packed replay is ahead,
-- checkpoint locks alone serialize its writes with hand-back to the rows.
DO $lock$
BEGIN
    IF EXISTS (SELECT FROM pg_catalog.pg_namespace n JOIN pg_catalog.pg_class c ON c.relnamespace = n.oid
               WHERE n.nspname = 'mb_pruned' AND c.relname = 'mb_cutover_active'
                 AND n.nspowner = current_user::regrole)
       AND to_regclass('public.mb_cc0_refresh_state') IS NOT NULL THEN
        IF EXISTS (SELECT FROM public.mb_cc0_refresh_state r, mb_pruned.mb_cc0_refresh_state p
                   WHERE p.sequence > r.sequence) THEN
            RETURN;
        END IF;
    END IF;
    PERFORM pg_advisory_xact_lock_shared(392204, 164);
END
$lock$;
DO $load$
DECLARE
    writable boolean;
    active boolean;
BEGIN
    -- Qualified to_regclass raises 42501 when undo has revoked schema USAGE.
    SELECT has_schema_privilege(n.oid, 'USAGE')
       AND has_table_privilege(c.oid, 'INSERT')
       AND has_table_privilege(c.oid, 'UPDATE')
    INTO writable
    FROM pg_catalog.pg_namespace n JOIN pg_catalog.pg_class c ON c.relnamespace = n.oid
    WHERE n.nspname = 'mb_pruned' AND c.relname = 'delta_release_barcode';

    SELECT EXISTS (SELECT FROM pg_catalog.pg_class
                   WHERE relnamespace = to_regnamespace('mb_pruned') AND relname = 'mb_cutover_active')
    INTO active;
    IF NOT coalesce(writable, false) AND (active OR to_regclass('public.mb_release') IS NULL) THEN
        RAISE EXCEPTION 'packed barcode load requires write access to mb_pruned.delta_release_barcode';
    END IF;
    IF to_regclass('public.mb_release') IS NOT NULL THEN
        IF writable THEN
            PERFORM FROM public.mb_cc0_refresh_state FOR SHARE;
        END IF;
        {ROWS}
    END IF;
    IF writable THEN
        PERFORM FROM mb_pruned.mb_cc0_refresh_state FOR SHARE;
        {PACKED}
    END IF;
END
$load$;
COMMIT;
"""


def fail(message):
    print(f"error: {message}", file=sys.stderr)
    sys.exit(1)


def barcode_rows(lines):
    for number, line in enumerate(lines, 1):
        fields = line.rstrip(b"\n").split(b"\t")
        if len(fields) != RELEASE_FIELDS:
            fail(f"release: line {number} has {len(fields)} fields, expected {RELEASE_FIELDS}")
        gid = fields[RELEASE_GID].lower()
        if not UUID.fullmatch(gid):
            fail(f"release: line {number} has no MBID")
        code = fields[RELEASE_BARCODE].strip()
        if BARCODE.fullmatch(code):
            yield gid.decode(), code.decode().rjust(14, "0")


def release_lines(dump):
    if dump == "-" or Path(dump).is_file():
        with (sys.stdin.buffer if dump == "-" else open(dump, "rb")) as source:
            with tarfile.open(fileobj=source, mode="r|*") as archive:
                for member in archive:
                    if member.isfile() and member.name.removeprefix("./") == "mbdump/release":
                        yield from archive.extractfile(member)
                        return
        fail("dump has no mbdump/release")
    root = Path(dump)
    for path, opener in ((root / "release", open), (root / "release.gz", gzip.open),
                         (root / "mbdump" / "release", open)):
        if path.is_file():
            with opener(path, "rb") as lines:
                yield from lines
            return
    fail("dump has no release table")


def extract(dump, out_path):
    out_path = Path(out_path)
    part = out_path.with_name(out_path.name + ".part")
    seen, rows = set(), 0
    with open(part, "w", encoding="ascii", newline="\n") as out:
        for gid, barcode in barcode_rows(release_lines(dump)):
            if gid in seen:
                fail(f"release {gid} appears twice in the dump")
            seen.add(gid)
            out.write(f"{gid}\t{barcode}\n")
            rows += 1
    part.replace(out_path)
    print(f"{rows} releases with a barcode", file=sys.stderr)


def rows_of(path):
    with open(path, "rb") as source:
        for number, line in enumerate(source, 1):
            fields = line.rstrip(b"\n").split(b"\t")
            if len(fields) != 2 or not UUID.fullmatch(fields[0]) or not re.fullmatch(rb"[0-9]{14}", fields[1]):
                fail(f"{path}: line {number} is not a barcode row")
            yield fields[0] + b"\t" + fields[1] + b"\n"


def run_psql(script, what):
    done = subprocess.run(["psql", "-X", "-q", "-v", "ON_ERROR_STOP=1", "-f", "-"],
                          input=script, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    if done.returncode:
        fail(f"psql failed in {what} (nothing of it was applied): "
             + done.stderr.decode(errors="replace").strip()[-400:])


def chunks(path, size):
    chunk = []
    for row in rows_of(path):
        chunk.append(row)
        if len(chunk) == size:
            yield chunk
            chunk = []
    if chunk:
        yield chunk


def load(path, chunk_rows, pause):
    started, total = time.monotonic(), 0
    for number, chunk in enumerate(chunks(path, chunk_rows), 1):
        run_psql(STAGE_SQL.encode() + b"".join(chunk) + UPSERT_SQL.encode(), f"chunk {number}")
        total += len(chunk)
        time.sleep(pause)
    print(f"read {total} rows, {time.monotonic() - started:.0f}s", file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    modes = parser.add_subparsers(dest="mode", required=True)
    one = modes.add_parser("extract")
    one.add_argument("dump")
    one.add_argument("out_tsv")
    two = modes.add_parser("load")
    two.add_argument("tsv")
    # A chunk holds replay's checkpoint, and replay gives up after 15 s. A PS-5 can take 7 ms a row.
    two.add_argument("--chunk-rows", type=int, default=500)
    two.add_argument("--pause", type=float, default=0.25)
    args = parser.parse_args()
    if args.mode == "extract":
        extract(args.dump, args.out_tsv)
    else:
        load(args.tsv, args.chunk_rows, args.pause)


if __name__ == "__main__":
    main()
