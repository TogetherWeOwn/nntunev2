#!/usr/bin/env python3
"""Run the search ranking SQL for a fixed query set and print position 1.

Usage: search_ranking_eval.py [--dsn CONNINFO] [--runs N]

Connects with psql (so PG* variables work) to a database that holds the
`mb_search_*` views from migration 0077, or plain tables of the same name and
columns, and runs workers/api/src/catalogue_search/*.sql exactly as the API
does. It only reads. Exits 1 when any query misses its expected rank (position 1 unless the case says otherwise).
"""

import argparse
import re
import statistics
import subprocess
import sys
import unicodedata
from pathlib import Path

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
    "artists": "text[], text, text, text, text, text, text, text",
    "albums": "text[], text, text, int, int, bool, text, text, text, text, text, text, text",
    "tracks": "text[], text, text, text, int, int, bool, text, text, text, text, text, text, text, text",
}
FILTERS = {
    "artists": "NULL, NULL, NULL, NULL, NULLIF(:'x', ''), NULL, NULL, :'searched'",
    "albums": "NULL, NULL, NULL, NULL, NULL, false, NULL, NULL, NULL, NULLIF(:'x', ''), NULL, NULL, NULL, NULL",
    "tracks": "NULL, NULL, NULL, NULL, NULL, NULL, false, NULL, NULL, NULL, NULLIF(:'x', ''), NULL, NULL, NULL, NULL, NULL",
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


def lower_variant(c):
    """The spelling PostgreSQL gets by lowercasing an NFC capital."""
    if len(c.upper()) > 1:
        parts = unicodedata.normalize("NFD", c)
        upper = parts[0].upper() + parts[1:]
        lower = unicodedata.normalize("NFC", upper).lower()
        if len(lower) > 1 and unicodedata.normalize("NFC", lower) == c:
            return lower
    return None


def pattern(query):
    """The first indexed prefix in workers/api/src/catalogue_search.rs."""
    return "".join("_" if spellings(c) else "_%" if i and lower_variant(c) else c
                   for i, c in enumerate(searched(query))).replace("İ", "i%")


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
    return "".join(bracket(spellings(c)) if spellings(c) else letters.get(c, c) for c in query)


def run(dsn, kind, query, limit, runs, floor="0.6"):
    query = unicodedata.normalize("NFC", " ".join(query.split()))
    rows, ms = [], 0.0
    for spelling in dict.fromkeys((query, unicodedata.normalize("NFD", query))):
        prefix = pattern(spelling)
        prefixes = [prefix]
        if prefix and (other := lower_variant(prefix[0])):
            prefixes.append(other + prefix[1:])
        for candidate in prefixes:
            extra, elapsed = run_prefix(dsn, kind, spelling, limit, runs, floor, candidate)
            rows.extend(extra)
            ms += elapsed
    best = {}
    for row in sorted(rows, key=lambda row: float(row[-1]), reverse=True):
        best.setdefault(row[0], row[:-1])
    return list(best.values())[:limit], ms


def run_prefix(dsn, kind, query, limit, runs, floor, prefix):
    sql = (SQL / f"{kind}.sql").read_text()
    script = [f"SELECT set_config('pg_trgm.word_similarity_threshold', '{floor}', false);",
              f"PREPARE q(text, bigint, text, {TYPES[kind]}) AS {sql};", "\\timing on"]
    script += [f"EXECUTE q(:'q', {limit}, :'p', {FILTERS[kind]});"] * runs
    out = subprocess.run(
        ["psql", dsn, "-X", "-At", "-F", "\t", "-v", "ON_ERROR_STOP=1", "-v", f"q={query}", "-v", f"p={prefix}", "-v", f"searched={searched(query)}", "-v", f"x={exact_pattern(query)}"],
        input="\n".join(script), capture_output=True, text=True, check=True,
    ).stdout.splitlines()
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
