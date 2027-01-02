#!/usr/bin/env python3
"""Run the search ranking SQL for a fixed query set and print position 1.

Usage: search_ranking_eval.py [--dsn CONNINFO] [--runs N]

Connects with psql (so PG* variables work) to a database that holds the
`mb_search_*` views from migration 0077, or plain tables of the same name and
columns, and runs workers/api/src/catalogue_search/*.sql exactly as the API
does. It only reads. Exits 1 when any query misses its expected rank (position 1 unless the case says otherwise).
"""

import argparse
import ast
import json
import re
import statistics
import subprocess
import sys
import unicodedata
from collections.abc import Sequence
from pathlib import Path
from typing import cast

SQL = Path(__file__).resolve().parents[1] / "workers/api/src/catalogue_search"
CASES = [
    ("lover", "albums", "Lover", "Taylor Swift"),
    ("lover taylor swift", "albums", "Lover", "Taylor Swift"),
    ("lover taylor swift", "tracks", "Lover", "Taylor Swift"),
    ("taylor", "artists", "Taylor Swift", None),
    ("taylor swift", "artists", "Taylor Swift", None),
    ("folklore", "albums", "folklore", "Taylor Swift"),
    ("sour olivia rodrigo", "albums", "SOUR", "Olivia Rodrigo"),
    ("thriller", "albums", "Thriller", "Michael Jackson"),
    ("rumours", "albums", "Rumours", "Fleetwood Mac"),
    ("nevermind", "albums", "Nevermind", "Nirvana"),
    ("anti-hero", "tracks", "Anti-Hero", "Taylor Swift"),
    ("short n' sweet", "albums", "Short n' Sweet", "Sabrina Carpenter"),
    ("bad guy", "tracks", "bad guy", "Billie Eilish"),
    ("blinding lights", "tracks", "Blinding Lights", "The Weeknd"),
    ("drivers license", "tracks", "drivers license", "Olivia Rodrigo"),
    ("graduation kanye", "albums", "Graduation", "Ye"),
    ("ctrl sza", "albums", "Ctrl", "SZA"),
    ("hit me hard and soft", "albums", "Hit Me Hard and Soft", "Billie Eilish"),
    ("killers", "artists", "The Killers", None, 3),
    ("mana", "artists", "Maná", None, 10),
    ("who", "artists", "The Who", None),
    ("xx", "artists", "Jamie xx", None, 4),
    ("u2 war", "albums", "War", "U2"),
    ("the w", "artists", "The Who", None),
]
TYPES = {
    "artists": "text[], text, text, text, text, text, text, text, text, text, text[]",
    "albums": "text[], text, text, int, int, bool, text, text, text, text, text, text, text, text, text, text, text, text, text[]",
    "tracks": "text[], text, text, text, int, int, bool, text, text, text, text, text, text, text, text, text, text, text, text, text, text, text[], bool",
}
FILTERS = {
    "artists": "NULL, NULL, NULL, NULL, NULLIF(:'x', ''), NULL, NULL, :'searched', NULL, NULL, :'o'",
    "albums": "NULL, NULL, NULL, NULL, NULL, false, NULL, NULL, NULL, NULLIF(:'x', ''), NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, :'o'",
    "tracks": "NULL, NULL, NULL, NULL, NULL, NULL, false, NULL, NULL, NULL, NULLIF(:'x', ''), NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, :'o', false",
}
COLUMNS = {"artists": (1, None), "albums": (1, 5), "tracks": (1, 3)}


def fold(text):
    """MusicBrainz spells hyphens and apostrophes with typographic marks."""
    return text.lower().replace("\u2010", "-").replace("\u2019", "'")


MARKS = ("-‐‑‒–—―−－", "'’‘′`´＇", "\"“”″＂")


def spellings(c):
    """`spellings` in workers/api/src/catalogue_search.rs."""
    for group in MARKS:
        if c in group:
            return group
    ascii_c = chr(ord(c) - 0xFEE0) if "！" <= c <= "～" else c
    if ascii_c.isascii() and ascii_c.isprintable() and not (ascii_c.isalnum() or ascii_c == " "):
        return ascii_c + chr(ord(ascii_c) + 0xFEE0)
    return None


def searched(query):
    while query and not query[0].isalnum():
        query = query[1:]
    return "İ".join(part.lower() for part in query.split("İ"))


def lower_variant(c: str) -> str | None:
    """The spelling PostgreSQL gets by lowercasing an NFC capital."""
    if len(c.upper()) > 1:
        parts = unicodedata.normalize("NFD", c)
        upper = parts[0].upper() + parts[1:]
        lower = unicodedata.normalize("NFC", upper).lower()
        if len(lower) > 1 and unicodedata.normalize("NFC", lower) == c:
            return lower
    return None


def raw_pattern(query):
    """The first indexed prefix in workers/api/src/catalogue_search.rs."""
    return "".join("_" if spellings(c) else c for c in searched(query))


def pattern(query: str) -> str:
    prefix = raw_pattern(query)
    return "".join("_%" if i and lower_variant(c) else c for i, c in enumerate(prefix)).replace("İ", "i%")


def openings():
    """`openings` there, as an array literal, for a query that opens with no mark, as every case here does."""
    source = SQL.with_suffix(".rs").read_text()
    constant = re.search(r'const OPENINGS: &str = (".*");', source)
    if constant is None:
        raise ValueError("OPENINGS is missing from catalogue_search.rs")
    marks = cast(str, ast.literal_eval(constant[1]))
    return "{" + ",".join(json.dumps(mark, ensure_ascii=False) for mark in [*marks, "..."]) + "}"


def exact_pattern(query):
    """`exact_pattern` there, with "" for None."""
    query = searched(query)
    if "İ" not in query and not any(spellings(c) or lower_variant(c) for c in query):
        return ""

    def bracket(chars):
        return "[" + "".join("\\" + s if s.isascii() else s for s in chars) + "]"

    letters = {"İ": "(?:İ|i\u0307)", "i": "[iİ]"}
    for c in query:
        if other := lower_variant(c):
            letters[c] = f"(?:{c}|{other})"
    return "".join(bracket(group) if (group := spellings(c)) else letters.get(c, c) for c in query)


def run(dsn: str, kind: str, query: str, limit: int, runs: int, floor: str = "0.6") -> tuple[list[list[str]], float]:
    query = unicodedata.normalize("NFC", " ".join(query.split()))
    reads = 0
    rows: list[list[str]] = []
    ms = 0.0
    for spelling in dict.fromkeys((query, unicodedata.normalize("NFD", query))):
        prefix = pattern(spelling)
        prefixes: list[str | None] = [None]
        if prefix and (other := lower_variant(prefix[0])):
            prefixes.append(other + prefix[1:])
        for candidate in prefixes:
            reads += 1
            extra, elapsed = run_prefix(dsn, kind, spelling, limit, runs, floor, candidate, searched(spelling))
            rows.extend(extra)
            ms += elapsed
    rows.sort(key=lambda row: -float(row[-1]))
    order: dict[str, int] = {}
    if reads > 1:
        if any(a[-1] == b[-1] and a[-2] != b[-2] for a, b in zip(rows, rows[1:])):
            order = collation_ranks(dsn, [row[-2] for row in rows])
        rows.sort(key=lambda row: (-float(row[-1]), order.get(row[-2], 0), row[0]))
    best: dict[str, list[str]] = {}
    for row in rows:
        best.setdefault(row[0], row[:-2])
    return list(best.values())[:limit], ms


def collation_ranks(dsn: str, names: list[str]) -> dict[str, int]:
    """Use the mirror's collation when merging equal scores from separate reads."""
    sql = """SELECT dense_rank() OVER (ORDER BY name)
             FROM json_array_elements_text(:'names'::json) WITH ORDINALITY AS t(name, n)
             ORDER BY n;"""
    result = subprocess.run(
        ["psql", dsn, "-X", "-At", "-v", "ON_ERROR_STOP=1", "-v", f"names={json.dumps(names)}"],
        input=sql, capture_output=True, text=True, check=True,
    )
    return dict(zip(names, map(int, result.stdout.splitlines()), strict=True))


def execute(args: Sequence[str], *, input: str, alternate: str | None, text: str) -> list[str]:
    args = [*args, "-v", f"o={openings()}", "-v", f"searched={text}"]
    if alternate is not None:
        args.extend(["-v", f"p={alternate}"])
    return subprocess.run(args, input=input, capture_output=True, text=True, check=True).stdout.splitlines()


def run_prefix(dsn: str, kind, query, limit, runs, floor, prefix: str | None, text: str):
    sql = (SQL / ("albums_unicode.sql" if kind == "albums" else f"{kind}.sql")).read_text()
    script = [f"SELECT set_config('pg_trgm.word_similarity_threshold', '{floor}', false);",
              f"PREPARE q(text, bigint, text, {TYPES[kind]}) AS {sql};", "\\timing on"]
    script += [f"EXECUTE q(:'q', {limit}, :'p', {FILTERS[kind]});"] * runs
    out = execute(
        ["psql", dsn, "-X", "-At", "-F", "\t", "-v", "ON_ERROR_STOP=1", "-v", f"q={query}", "-v", f"p={pattern(query)}", "-v", f"x={exact_pattern(query)}"],
        input="\n".join(script), alternate=prefix, text=text,
    )
    times = [float(m[1]) for line in out if (m := re.match(r"Time: ([0-9.]+) ms", line))]
    rows = [line.split("\t") for line in out if "\t" in line]
    first = rows[: len(rows) // runs]
    return first, statistics.median(times)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--dsn", default="")
    cli.add_argument("--runs", type=int, default=3)
    args = cli.parse_args()
    misses = 0
    print(f"{'query':<20} {'kind':<8} {'ms':>7}  {'rank':<5} position 1")
    for query, kind, title, artist, *worst in CASES:
        rows, ms = run(args.dsn, kind, query, 10, args.runs, "0.8" if " " in query else "0.6")
        if " " in query and kind != "artists" and len(rows) < 10:
            rows, retry = run(args.dsn, kind, query, 10, args.runs)
            ms += retry
        name, by = COLUMNS[kind]

        def matches(row):
            return fold(row[name]) == fold(title) and (artist is None or row[by] == artist)

        rank = next((i + 1 for i, row in enumerate(rows) if matches(row)), None)
        misses += rank is None or rank > (worst or [1])[0]
        top = rows[0] if rows else None
        shown = "-" if top is None else top[name] + (f" ({top[by]})" if by else "")
        print(f"{query:<20} {kind:<8} {ms:>7.1f}  {rank or '>10':<5} {shown}")
    print(f"expected rank: {len(CASES) - misses}/{len(CASES)}")
    return 1 if misses else 0


if __name__ == "__main__":
    sys.exit(main())
