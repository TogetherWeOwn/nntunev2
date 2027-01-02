#!/usr/bin/env python3
"""Fill public.mb_release.disambiguation (0114) from the CC0 core dump."""

import argparse
import gzip
import re
import subprocess
import sys
import tarfile
from pathlib import Path

# release: id, gid, name, artist_credit, release_group, status, packaging,
# language, script, barcode, comment, edits_pending, quality, last_updated.
RELEASE_FIELDS, RELEASE_GID, RELEASE_COMMENT = 14, 1, 10
UUID = re.compile(rb"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")

# The TSV holds every release that has a disambiguation, so one transaction sets
# those and clears any that MusicBrainz has since removed.
STAGE_SQL = b"""BEGIN;
CREATE TEMP TABLE disambiguation_stage (release_mbid uuid PRIMARY KEY, disambiguation text NOT NULL)
    ON COMMIT DROP;
COPY pg_temp.disambiguation_stage FROM STDIN;
"""
APPLY_SQL = b"""\\.
UPDATE public.mb_release r SET disambiguation = s.disambiguation FROM pg_temp.disambiguation_stage s
WHERE r.mbid = s.release_mbid AND r.disambiguation IS DISTINCT FROM s.disambiguation;
UPDATE public.mb_release r SET disambiguation = NULL
WHERE r.disambiguation IS NOT NULL
  AND NOT EXISTS (SELECT FROM pg_temp.disambiguation_stage s WHERE s.release_mbid = r.mbid);
COMMIT;
"""


def fail(message):
    print(f"error: {message}", file=sys.stderr)
    sys.exit(1)


def comment_rows(lines):
    for number, line in enumerate(lines, 1):
        fields = line.rstrip(b"\n").split(b"\t")
        if len(fields) != RELEASE_FIELDS:
            fail(f"release: line {number} has {len(fields)} fields, expected {RELEASE_FIELDS}")
        gid = fields[RELEASE_GID].lower()
        if not UUID.fullmatch(gid):
            fail(f"release: line {number} has no MBID")
        comment = fields[RELEASE_COMMENT]
        if comment.strip() and comment != b"\\N":
            yield gid, comment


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
    seen = set()
    with open(part, "wb") as out:
        for gid, comment in comment_rows(release_lines(dump)):
            if gid in seen:
                fail(f"release {gid.decode()} appears twice in the dump")
            seen.add(gid)
            out.write(gid + b"\t" + comment + b"\n")
    part.replace(out_path)
    print(f"{len(seen)} releases with a disambiguation", file=sys.stderr)


def load(path):
    rows = Path(path).read_bytes()
    if rows and not rows.endswith(b"\n"):
        rows += b"\n"
    if not rows:
        fail(f"{path} is empty; loading it would clear every disambiguation")
    lines = rows.splitlines()
    for number, line in enumerate(lines, 1):
        fields = line.split(b"\t")
        if len(fields) != 2 or not UUID.fullmatch(fields[0]) or not fields[1].strip() or fields[1] == b"\\N":
            fail(f"{path}: line {number} is not a disambiguation row")
    done = subprocess.run(["psql", "-X", "-q", "-v", "ON_ERROR_STOP=1", "-f", "-"],
                          input=STAGE_SQL + rows + APPLY_SQL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, check=False)
    if done.returncode:
        fail("psql failed (nothing was applied): " + done.stderr.decode(errors="replace").strip()[-400:])
    print(f"loaded {len(lines)} disambiguations", file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    modes = parser.add_subparsers(dest="mode", required=True)
    one = modes.add_parser("extract")
    one.add_argument("dump")
    one.add_argument("out_tsv")
    two = modes.add_parser("load")
    two.add_argument("tsv")
    args = parser.parse_args()
    if args.mode == "extract":
        extract(args.dump, args.out_tsv)
    else:
        load(args.tsv)


if __name__ == "__main__":
    main()
