"""Plan and run what the API reads from the MusicBrainz mirror, on a compilation album and with large tables.

Two mistakes pass every other test, because no fixture is large and few hold a compilation: a statement that reads a
table of millions of rows from end to end, and one that credits a song to the artist of the album it is on.
"""

import contextlib
import json
import re
import sys
from typing import NotRequired, TypedDict, cast

import check_runtime_privileges as login

DATABASE = "nntune_mirror_statements"
VARIOUS_ARTISTS = "89ad4ac3-39f7-470e-963a-56509c546377"
SONG, PERFORMER, ISRC = "Fixture Song", "Fixture Performer", "USAAA2600001"
# The planner takes every mirror table for this long, except the ones below. Reading it whole then costs a million
# units, and the dearest index read on main costs 50,000.
ROWS = 100_000_000
WHOLE = ROWS * 0.01  # cpu_tuple_cost
# Tables that stay small, so a statement may read them whole.
SMALL = {
    "mb_cc0_refresh_state": 1,  # a singleton
    "mb_genre": 2_000,
    "mb_label": 300_000,  # 960 pages (#3138)
    "mb_link_type": 1_000,
    "mb_recording_display_title": 10_000,  # only the songs whose title is a symbol (migration 0088)
}
# One id names the song, its performer, the compilation and its release group, so any uuid parameter finds something.
# The compilation is the song's home and its oldest release. Two albums by the performer are what credits the song.
# The mirror vouches for its titles, and more artists and albums share a name than a search reads by name (0117).
CATALOGUE = r"""
\set id '\'%s\''
\set various '\'%s\''
INSERT INTO mb_artist (mbid, name, sort_name) VALUES (:various, 'Various Artists', ''), (:id, 'Fixture Performer', '');
INSERT INTO mb_release_group (mbid, name, artist_mbid, type) VALUES (:id, 'Fixture Compilation', :various, 'Album');
INSERT INTO mb_release_group (mbid, name, artist_mbid, type)
    SELECT md5('group' || n)::uuid, 'Fixture Album', :id, 'Album' FROM generate_series(1, 2) n;
INSERT INTO mb_release (mbid, title, artist_mbid, release_group_mbid, release_type, year)
    VALUES (:id, 'Fixture Compilation', :various, :id, 'Album', 1990);
INSERT INTO mb_release (mbid, title, artist_mbid, release_group_mbid, release_type, year)
    SELECT md5(n || 'edition' || e)::uuid, 'Fixture Album', :id, md5('group' || n)::uuid, 'Album', 2000
    FROM generate_series(1, 2) n, generate_series(1, 5) e;
INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms) VALUES (:id, :id, 'Fixture Song', 200000);
INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) SELECT mbid, :id, 1, 1 FROM mb_release;
INSERT INTO mb_recording_credit (recording_mbid, position, artist_mbid, credited_name) VALUES (:id, 0, :id, '');
INSERT INTO mb_recording_redirect (old_mbid, recording_mbid) VALUES (md5('old')::uuid, :id);
INSERT INTO mb_cc0_refresh_state (singleton, sequence, schema_sequence, published_at, snapshot_sha256, titles_sequence)
    VALUES (true, 1, 1, now(), repeat('0', 64), 1);
INSERT INTO mb_artist (mbid, name, sort_name)
    SELECT md5('crowd' || n)::uuid, 'Fixture Crowd', '' FROM generate_series(1, 21) n;
INSERT INTO mb_release_group (mbid, name, artist_mbid, type)
    SELECT md5('crowd' || n)::uuid, 'Fixture Crowd', md5('crowd' || n)::uuid, 'Album' FROM generate_series(1, 21) n;
INSERT INTO mb_recording_isrc (recording_mbid, isrc) VALUES (:id, 'USAAA2600001');
INSERT INTO mb_release_barcode VALUES (:id, '00000000000000');
INSERT INTO mb_release_info (release_mbid) VALUES (:id);
INSERT INTO mb_release_group_info (release_group_mbid) VALUES (:id);
INSERT INTO mb_release_label (release_mbid, label_mbid) VALUES (:id, :id);
INSERT INTO mb_artist_genre VALUES (:id, :id);
INSERT INTO mb_artist_relation VALUES (:id, :various, 1);
INSERT INTO mb_artist_link VALUES (:id, 'official_site', '');
INSERT INTO mb_url (mbid, url) VALUES (:id, '');
INSERT INTO mb_artist_url (artist_mbid, url_mbid, link_name) VALUES (:id, :id, '');
INSERT INTO mb_area (mbid, name) VALUES (:id, '');
INSERT INTO mb_artist_info (artist_mbid, ended) VALUES (:id, false);
INSERT INTO mb_artist_alias VALUES (:id, '', '', true);
INSERT INTO mb_artist_recording VALUES (:id, 1, :id);
INSERT INTO mb_recording_work VALUES (:id, :id);
INSERT INTO mb_artist_work VALUES (:id, 1, :id);
INSERT INTO mb_work VALUES (:id, '');
REFRESH MATERIALIZED VIEW mb_search_artist;
REFRESH MATERIALIZED VIEW mb_search_album;
REFRESH MATERIALIZED VIEW mb_search_track;
REFRESH MATERIALIZED VIEW mb_search_album_pair;
SELECT pg_restore_relation_stats('schemaname', 'public', 'relname', relname::text, 'relpages', 1,
    'reltuples', coalesce('%s'::json ->> relname, '%s')::real)
FROM pg_class WHERE relname LIKE 'mb\_%%' AND relkind IN ('r', 'm') AND pg_relation_size(oid) > 0;
-- About four rows to a key.
SELECT pg_restore_attribute_stats('schemaname', 'public', 'relname', relname::text, 'attname', attname::text,
    'inherited', false, 'null_frac', 0::real, 'avg_width', 16, 'n_distinct', -0.25::real)
FROM pg_class JOIN pg_attribute ON attrelid = pg_class.oid AND attnum > 0
WHERE relname LIKE 'mb\_%%' AND relkind IN ('r', 'm') AND atttypid IN ('uuid'::regtype, 'text'::regtype);
""" % (login.ID, VARIOUS_ARTISTS, json.dumps(SMALL), ROWS)
# PostgreSQL ignores the statistics of a table without a row.
EMPTY = r"SELECT relname FROM pg_class WHERE relname LIKE 'mb\_%' AND relkind IN ('r', 'm') AND pg_relation_size(oid) = 0"
# What the Worker puts in a statement at run time, by the name in its braces.
PARTS = {
    "isrcs": "NULL AS isrcs", "rec": "$1::text::uuid", "src": "$2::text",
    "rec_key": "lower(rec.title)", "release_key": "lower(r.title)",
    "src_key": "lower($2)", "source_key": "lower($6)", "bare_key": "lower($9)",
}
# The type the caller sends where the text leaves it open, by file and digest.
CASTS = {
    "mixes_store.rs:c0197e15": ("THEN $3", "THEN $3::bigint"),
}
# Search filters that read a whole view when nothing else narrows the search, by file, view and parameter. They are
# slow today and nobody has fixed them. Each number covers one statement.
SLOW_FILTERS = {
    ("catalogue_search.rs", "mb_search_artist"): {7},
    ("catalogue_search.rs", "mb_search_album"): {5, 6, 7, 9, 11},
    # The Unicode album statement has the same single-filter plans. Pin its exact SQL.
    ("catalogue_search.rs:a01a26a2", "mb_search_album"): {5, 6, 7, 9, 11},
    ("catalogue_search.rs", "mb_search_track"): {7, 8, 10, 12, 13},
}
# Statements that name the album's artist next to a song, by file and digest. Editing one ends its exception.
ALBUM_CREDITS = {
    "catalogue_charts.rs:cf04cb0c": "member charts, where Credits::apply adds the song's own credit",
    "mixes_store.rs:5d0d0a78": "songs a mix starts from, which leaves Various Artists out",
    "request_fulfilment/mirror.rs:abd36f24": "what a requested song is looked up by",
    "request_fulfilment/mirror.rs:3e2ac80f": "songs a source file's ISRC may be",
}
FAST = ("Give it an index to use: under an OR write `= ANY(ARRAY(SELECT ..))`, not `IN (SELECT ..)`, or add the index in "
        "a mirror migration (migrations/0100_mb_credit_and_year_indexes.sql). If the table stays small, add its size to "
        "SMALL.")
CREDIT = ("Join the performer with recording_artist_join!() from workers/api/src/catalogue.rs and select ra.mbid and "
          "a.name. If the album's artist is what you want, name the column album_artist.")
# Fewer than this means the check no longer reaches the API's statements.
MIN_PLANNED, MIN_CREDITED = 60, 10
ANSWER = """CREATE FUNCTION pg_temp.answer(statement text) RETURNS text LANGUAGE plpgsql AS $answer$
DECLARE
    answer text;
BEGIN
    EXECUTE statement INTO answer;
    RETURN json_build_array(answer, NULL);
EXCEPTION WHEN OTHERS THEN
    RETURN json_build_array(NULL, SQLERRM);
END $answer$;"""


def answers(url, queries, last=""):
    """The first column each query returns and its error, one of them None."""
    script = [ANSWER, "SET jit = off;", "SET default_transaction_read_only = on;"]
    script += [f"SELECT pg_temp.answer($sql_{n}${sql}$sql_{n}$);" for n, sql in enumerate(queries)]
    return [json.loads(line) for line in login.psql(url, script="\n".join([*script, last])).splitlines()]


def parameter_types(url, statements):
    """The type of each parameter of each statement, or None when the mirror cannot plan it."""
    *_, known = answers(url, (f"PREPARE q{n} AS {sql}" for n, sql in enumerate(statements)),
                        "SELECT coalesce(json_object_agg(name, parameter_types::text[]), '{}') FROM pg_prepared_statements;")
    return [known.get(f"q{n}") for n in range(len(statements))]


def tested(sql, number):
    return re.search(rf"\${number}(?:::\w+(?:\[\])?)? IS NULL", sql)


def optional(sql, types):
    """The parameters a caller may leave out. One that is only a regular expression goes with another one."""
    return [number for number, kind in enumerate(types, 1) if (kind == "boolean" or tested(sql, number))
            and not re.search(rf"~\* (?:\('\^' \|\| )?\${number}\b", sql)]


def cast_to_uuid(sql: str, number: int) -> bool:
    """Whether a cast to uuid follows the parameter, or the column that `unnest($1, $2) AS p(a, b)` makes of it."""
    forms = [rf"\${number}(?:::text(?:\[\])?)?"]
    for arrays, table, columns in re.findall(r"\bunnest\(([^()]*)\)(?: WITH ORDINALITY)? AS (\w+)\s*\(([^()]*)\)", sql):
        forms += [rf"(?<![\w.])(?:{table}\.)?{column.strip()}" for array, column in zip(arrays.split(","), columns.split(","))
                  if re.match(rf"\s*\${number}\b", array)]
    return any(re.search(rf"{form}::uuid", sql) for form in forms)


def fill(sql: str, types: list[str], given: int | None, text: str) -> str:
    """The statement with a value for each parameter. The optional ones are left out, or all but `given`."""
    def value(match):
        number = int(match[1])
        kind = types[number - 1]
        # The ASCII fixture has no second spelling. A paired LIKE pattern is
        # absent even when its primary filter is supplied.
        if re.search(rf"\b([\w.()]+ I?LIKE )\$\d+ OR \1\${number}\b", sql):
            return f"NULL::{kind}"
        if number != given and (kind == "boolean" or tested(sql, number)):
            return "false" if kind == "boolean" else f"NULL::{kind}"
        if kind in ("smallint", "integer", "bigint", "real", "double precision"):
            return f"0::{kind}" if re.search(rf"OFFSET \${number}\b", sql) else f"50::{kind}"
        if kind == "smallint[]":
            return "ARRAY[1]::smallint[]"  # discs and tracks, and every song here is the first on its disc
        if re.search(rf"\${number}(::text)?::json", sql):
            return "'[]'"
        known = {"boolean": "true", "timestamp with time zone": "now()", "date": "now()::date"}
        if kind in known:
            return known[kind]
        # A filter is slowest alone, as in the search `label:warp`, so the other text is then empty.
        sample = text if given in (None, number) else ""
        if "uuid" in kind or cast_to_uuid(sql, number):
            sample = login.ID
        elif re.search(rf"\bisrc = \${number}\b", sql):
            sample = ISRC
        elif re.search(rf"lower\([\w.]+\) (?:=|LIKE) \${number}\b", sql):
            sample = sample.lower()
        return f"ARRAY['{sample}']::{kind}" if kind.endswith("[]") else f"'{sample}'::{kind}"

    return re.sub(r"\$(\d+)\b", value, re.sub(r"--[^\n]*", "", sql))


Plan = TypedDict("Plan", {
    "Total Cost": float,
    "Node Type": str,
    "Filter": NotRequired[str],
    "Parent Relationship": NotRequired[str],
    "Relation Name": NotRequired[str],
    "Plans": NotRequired[list["Plan"]],
})


def whole_reads(plan: Plan) -> set[str]:
    """The tables a plan may read from end to end.

    EXISTS can discount a subplan's contribution to the top-level cost. A filtered sequential scan or one feeding
    a join can still exhaust the table if there are no matches. A subplan that is just an unfiltered sequential
    scan can answer EXISTS after the first row. A cheap Limit directly above an unfiltered scan can stop it early.
    """
    expensive = plan["Total Cost"] >= WHOLE
    found: set[str] = set()
    pending: list[tuple[Plan, bool, bool]] = [(plan, False, False)]
    while pending:
        node, inside_subplan, under_cheap_limit = pending.pop()
        subplan_root = node.get("Parent Relationship") in ("InitPlan", "SubPlan")
        cheap_limit = node["Node Type"] == "Limit" and node["Total Cost"] < WHOLE
        pending.extend((child, inside_subplan or subplan_root, cheap_limit)
                       for child in node.get("Plans", ()))
        if under_cheap_limit and not subplan_root and node["Node Type"] == "Seq Scan" and "Filter" not in node:
            continue
        slow_subplan_scan = node["Node Type"] == "Seq Scan" and (
            inside_subplan or (subplan_root and "Filter" in node)
        )
        if (expensive or slow_subplan_scan) and "Relation Name" in node and node["Total Cost"] >= WHOLE:
            found.add(node["Relation Name"])
    return found


def album_credit(row):
    """Whether a row of (column, value) names the song and Various Artists, but not the song's performer."""
    values = [value for column, value in row if not column.startswith("album_artist")]
    return SONG in values and PERFORMER not in values and ("Various Artists" in values or VARIOUS_ARTISTS in values)


def problems(
    url: str, statements: dict[str, str],
) -> tuple[list[tuple[str, int | None, str, str]], list[str], int]:
    """(name, parameter, what, message) for each problem in {name: sql}, the statements that did not plan, and how many
    rows credited the song to its performer."""
    typed = [*zip(statements.items(), parameter_types(url, [*statements.values()]), strict=True)]
    # A part of a longer statement is checked there.
    unplanned = [name for (name, sql), types in typed
                 if types is None and not any(sql in longer and sql != longer for longer in statements.values())]
    cases = [(name, given, [fill(sql, types, given, text) for text in (SONG, login.ID, f"{login.ID} {login.ID}")])
             for (name, sql), types in typed if types is not None for given in (None, *optional(sql, types))]
    plans = answers(url, ("EXPLAIN (FORMAT JSON) " + texts[0] for _, _, texts in cases))
    runs = [answers(url, (f"SELECT json_agg(q) FROM ({texts[n]}) q" for *_, texts in cases)) for n in range(3)]
    found, credited = [], 0
    for (name, given, _), (plan, error), *results in zip(cases, plans, *runs, strict=True):
        if error or all(error for _, error in results):
            found.append((name, given, "run", f"cannot run with sample values: {error or results[0][1]}. Teach fill() the type."))
            continue
        for table in whole_reads(cast(Plan, json.loads(cast(str, plan))[0]["Plan"])):
            when = f" when only ${given} is given" if given else ""
            found.append((name, given, table, f"reads all of {table}{when}. {FAST}"))
        rows = [row for answer, _ in results for row in json.loads(answer or "null", object_pairs_hook=list) or ()]
        credited += sum({SONG, PERFORMER} <= {value for _, value in row if isinstance(value, str)} for row in rows)
        if any(map(album_credit, rows)):
            found.append((name, given, "credit", f"credits a song to its album's artist. {CREDIT}"))
    return found, unplanned, credited


@contextlib.contextmanager
def mirror():
    url = re.sub(r"/[^/?]+(\?|$)", rf"/{DATABASE}\1", login.ADMIN)
    login.psql(login.ADMIN, "-c", f"CREATE DATABASE {DATABASE}")
    try:
        login.migrate(url, "mirror", "", None)
        login.psql(url, script=CATALOGUE)
        yield url
    finally:
        login.psql(login.ADMIN, "-c", f"DROP DATABASE {DATABASE}")


def mirror_statements():
    """{place: (file, identity, text)} for each statement that names a mirror table."""
    found = {}
    # The search box's statement opens with a parenthesis.
    for file, line, sql in login.statements(lambda text: login.STATEMENT.match(text.lstrip("( \n"))):
        if re.search(r"\bmb_\w", sql):
            place, identity = f"workers/api/src/{file}:{line}", login.identity(file, sql)
            while place in found:
                place += ", next on the line"
            text = re.sub(r"\{(\w+)\}", lambda part: PARTS.get(part[1], part[0]), sql)
            found[place] = file, identity, text.replace(*CASTS.get(identity, ("", "")))
    return found


def check(url: str) -> tuple[list[str], str]:
    """Every problem found, and a summary."""
    statements = mirror_statements()
    found, unplanned, credited = problems(url, {place: sql for place, (_, _, sql) in statements.items()})
    excepted = {(*view, given) for view, filters in SLOW_FILTERS.items() for given in filters} | ALBUM_CREDITS.keys()
    failures: list[str] = []
    used = {}
    for place, given, what, message in found:
        file, identity, _ = statements[place]
        if isinstance(identity, str) and (identity, what) in SLOW_FILTERS:
            file = identity
        known = identity if what == "credit" else (file, what, given)
        if known not in excepted or used.setdefault(known, place) != place:
            failures.append(f"{place}: {message}")
    failures += [f"{known} is fine now. Remove it from SLOW_FILTERS or ALBUM_CREDITS." for known in excepted - used.keys()]
    planned = len(statements) - len(unplanned)
    for name, count, least in (("Planned statements", planned, MIN_PLANNED), ("Songs credited", credited, MIN_CREDITED)):
        if count < least:
            failures.append(f"{name}: {count}, expected at least {least}.")
    for table in login.psql(url, "-c", EMPTY).split():
        if table not in SMALL and any(re.search(rf"\b{table}\b", sql) for _, _, sql in statements.values()):
            failures.append(f"{table} is empty here, so reading all of it looks cheap. Give it a row in CATALOGUE.")
    # The login check refuses one that no database here can plan, but reads none that opens with a parenthesis.
    failures += [f"{place}: the mirror cannot plan this, and no other check reads a statement in parentheses."
                 for place in unplanned if not login.STATEMENT.match(statements[place][2])]
    skipped = f" Not checked, because the mirror cannot plan them: {', '.join(unplanned)}." if unplanned else ""
    return sorted(set(failures)), (
        f"Planned and ran {planned} mirror statements: {len(set(failures))} problems. "
        f"{len(excepted)} known ones are listed.{skipped}")


def main():
    with mirror() as url:
        failures, summary = check(url)
    for failure in failures:
        print(failure, file=sys.stderr)
    print(summary)
    return bool(failures)


if __name__ == "__main__":
    sys.exit(main())
