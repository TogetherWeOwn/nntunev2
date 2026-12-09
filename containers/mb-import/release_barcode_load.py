#!/usr/bin/env python3
"""Fill public.mb_release_barcode (0091) from the CC0 core dump.

  release_barcode_load.py extract <dump> <out.tsv>
  release_barcode_load.py load <in.tsv> [--chunk-rows 20000] [--pause 0.25]

<dump> is an extracted core dump directory (`release`, as a plain file, `.gz`,
or under `mbdump/`), the path of `mbdump.tar.bz2` (streamed, never unpacked), or
`-` for an uncompressed tar on stdin.

`extract` writes COPY text format `release_mbid, barcode`, one row per release
that has a barcode, in dump order. The barcode is the digits of the upstream
value left-padded with zeros to 14, so UPC-A, EAN-13 and EAN-8 of one product
are equal. A barcode that is not 8 to 14 digits is skipped (MusicBrainz also
holds free text there, and a release with none).

`load` upserts the TSV through psql in chunks, skipping releases absent from
mb_release. It is idempotent; a barcode MusicBrainz later removes stays until
the table is rebuilt. Credentials come from the PG* environment (see
pg-env.sh); nothing credential-bearing is ever in argv.
"""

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
UPSERT_SQL = """\\.
INSERT INTO public.mb_release_barcode AS b (release_mbid, barcode)
SELECT s.release_mbid, s.barcode FROM pg_temp.barcode_stage s
JOIN public.mb_release r ON r.mbid = s.release_mbid
ON CONFLICT (release_mbid) DO UPDATE SET barcode = EXCLUDED.barcode
WHERE b.barcode IS DISTINCT FROM EXCLUDED.barcode;
COMMIT;
"""


def fail(message):
    print(f"error: {message}", file=sys.stderr)
    sys.exit(1)


def barcode_rows(lines):
    """Yield (release gid, 14-digit barcode) of each release line with a usable barcode."""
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
    """The `release` table's lines, from a tar (path or `-`) or an extracted directory."""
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
    two.add_argument("--chunk-rows", type=int, default=20000)
    two.add_argument("--pause", type=float, default=0.25)
    args = parser.parse_args()
    if args.mode == "extract":
        extract(args.dump, args.out_tsv)
    else:
        load(args.tsv, args.chunk_rows, args.pause)


if __name__ == "__main__":
    main()
