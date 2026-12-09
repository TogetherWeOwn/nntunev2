#!/usr/bin/env python3
"""Load the ETL's extra-table sidecars (migration 0087) into the mirror.

    python3 -I load_extras.py [--only mb_<table> ...] [--dry-run] <curated-dir>

One transaction per table: refuse a non-empty table, COPY the sidecar in, record
the ledger row. The connection comes from the libpq PG* environment, as for
refresh.py; credentials never reach argv or output.
"""

import argparse
import gzip
import hashlib
import os
import re
import subprocess
import sys
from pathlib import Path

# table -> (sidecar name, sidecar columns). A column is a table column name or
# "-" for a field the table does not keep. Every sidecar ends with the ETL's
# dump timestamp, the last "-" (artist_genre, written by wikidata_genres.py, has none). Rows load in this order; it does not matter, as
# the tables have no foreign keys.
SIDECARS = {
    "mb_area": ("area", "mbid name iso_3166_1 -"),
    "mb_artist_info": ("artist_info", "artist_mbid area_mbid begin_area_mbid begin_date begin_prec "
                                      "end_date end_prec ended -"),
    "mb_artist_alias": ("artist_alias", "artist_mbid name locale - is_primary -"),
    "mb_genre": ("genre", "mbid name -"),
    "mb_artist_genre": ("artist_genre", "artist_mbid genre_mbid"),
    "mb_release_group_info": ("release_group_info", "release_group_mbid first_release_date "
                                                    "first_release_prec secondary_types -"),
    "mb_release_info": ("release_info", "release_mbid release_date release_prec country -"),
    "mb_label": ("label", "mbid name - - -"),
    "mb_release_label": ("release_label", "release_mbid label_mbid catalogue_number -"),
    "mb_link_type": ("link_type", "id entity_pair name -"),
    "mb_artist_recording": ("artist_recording", "artist_mbid recording_mbid link_type detail -"),
    "mb_work": ("work", "mbid name work_type -"),
    "mb_recording_work": ("recording_work", "recording_mbid work_mbid - -"),
    "mb_artist_work": ("artist_work", "artist_mbid work_mbid link_type -"),
    "mb_artist_relation": ("artist_relation", "source_mbid target_mbid link_type -"),
    "mb_artist_link": ("artist_link", "artist_mbid kind url -"),
}


class LoadError(Exception):
    pass


def locate(directories, sidecar):
    found = [p for d in directories for p in (d / f"mbdump-{sidecar}.tsv", d / f"mbdump-{sidecar}.tsv.gz")
             if p.is_file()]
    if len(found) != 1:
        raise LoadError(f"expected exactly one mbdump-{sidecar}.tsv or .tsv.gz, found {len(found)}")
    return found[0]


def rows(path, width):
    """Yield each line of a sidecar, refusing a short, long or unterminated row."""
    with (gzip.open(path, "rb") if path.suffix == ".gz" else open(path, "rb")) as source:
        for number, line in enumerate(source, 1):
            if not line.endswith(b"\n") or line.count(b"\t") + 1 != width:
                raise LoadError(f"line {number} is not {width} tab-separated fields ending in a newline")
            yield line


def scan(path, width):
    digest, count = hashlib.sha256(), 0
    for line in rows(path, width):
        digest.update(line)
        count += 1
    return digest.hexdigest(), count


def psql_env():
    env = {key: value for key, value in os.environ.items() if key != "DATABASE_URL"}
    env.update(LC_ALL="C", PGGSSENCMODE="disable", PGOPTIONS="-c lock_timeout=15000 -c statement_timeout=3600000")
    env.setdefault("PGCONNECT_TIMEOUT", "15")
    return env


def psql():
    return subprocess.Popen(["psql", "-XqAt", "-F", "|", "-v", "ON_ERROR_STOP=1", "-v", "VERBOSITY=sqlstate"],
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=psql_env())


def finish(process):
    out, err = process.communicate()
    if process.returncode:
        # Only the SQLSTATE: even terse connection errors can name hosts or users.
        state = re.search(rb"^ERROR: +([0-9A-Z]{5})$", err, re.MULTILINE)
        raise LoadError(f"database refused (SQLSTATE {state[1].decode()})" if state else "database connection failed")
    return out.decode()


def ledger():
    process = psql()
    process.stdin.write(b"SELECT table_name, source_sha256 FROM public.mb_extras_load;\n")
    return dict(line.split("|") for line in finish(process).splitlines())


def load(table, columns, path, digest, count):
    keep = [i for i, name in enumerate(columns) if name != "-"]
    names = ", ".join(columns[i] for i in keep)
    process = psql()
    problem = None
    try:
        write = process.stdin.write
        write(f"BEGIN;\nSET LOCAL search_path = pg_catalog, pg_temp;\n"
              f"DO $$ BEGIN IF EXISTS (SELECT FROM public.{table}) THEN "
              f"RAISE EXCEPTION 'table is not empty'; END IF; END $$;\n"
              f"COPY public.{table} ({names}) FROM STDIN;\n".encode())
        seen, total = hashlib.sha256(), 0
        for line in rows(path, len(columns)):
            seen.update(line)
            total += 1
            fields = line[:-1].split(b"\t")
            write(b"\t".join(fields[i] for i in keep) + b"\n")
        write(b"\\.\n")
        if (seen.hexdigest(), total) == (digest, count):
            write(f"INSERT INTO public.mb_extras_load (table_name, source_sha256, rows) "
                  f"VALUES ('{table}', '{digest}', {count});\nCOMMIT;\n".encode())
        else:
            problem = LoadError("sidecar changed while loading")
            write(b"ROLLBACK;\n")
    except BrokenPipeError:
        pass  # psql stopped early; finish() reports why
    except LoadError as error:
        problem = error
        process.kill()
    try:
        finish(process)
    except LoadError as error:
        problem = problem or error
    if problem:
        raise problem


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("directories", type=Path, nargs="+",
                        help="the curated snapshot, then any directory holding mbdump-artist_genre.tsv")
    parser.add_argument("--only", action="append", choices=sorted(SIDECARS), metavar="TABLE")
    parser.add_argument("--dry-run", action="store_true", help="check files and column counts, no database")
    args = parser.parse_args(argv)
    tables = [t for t in SIDECARS if not args.only or t in args.only]
    scanned = {}
    for table in tables:
        sidecar, spec = SIDECARS[table]
        columns = spec.split()
        try:
            path = locate(args.directories, sidecar)
            scanned[table] = (columns, path, *scan(path, len(columns)))
        except (LoadError, OSError, EOFError) as error:
            print(f"load_extras: {table}: {error}", file=sys.stderr)
            return 1
        print(f"{table}: {scanned[table][3]} rows, sha256 {scanned[table][2][:16]}")
    if args.dry_run:
        return 0
    try:
        recorded = ledger()
    except LoadError as error:
        print(f"load_extras: ledger: {error}", file=sys.stderr)
        return 1
    for table, (_, _, digest, _) in scanned.items():
        if table in recorded and recorded[table] != digest:
            print(f"load_extras: {table}: loaded from a different sidecar; truncate it and its "
                  "mb_extras_load row to reload", file=sys.stderr)
            return 1
    for table, (columns, path, digest, count) in scanned.items():
        if table in recorded:
            print(f"{table}: already loaded, skipped")
            continue
        try:
            load(table, columns, path, digest, count)
        except (LoadError, OSError, EOFError) as error:
            print(f"load_extras: {table}: {error}", file=sys.stderr)
            return 1
        print(f"{table}: loaded")
    return 0


if __name__ == "__main__":
    sys.exit(main())
