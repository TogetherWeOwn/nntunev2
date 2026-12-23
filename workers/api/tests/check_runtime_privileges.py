"""Plan the API Worker's SQL as the logins production runs it with.

Production grants both of them table by table: nntune_launch_runtime on the app database, and
the API's own login on the MusicBrainz mirror. So a statement that passes every test as the
table owner can still answer 5xx there. EXPLAIN checks table, column and function privileges
without running the statement.
"""

import contextlib
import hashlib
import os
import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.append(str(ROOT / "containers/mb-import"))
from staging_replay_deploy import READERS  # noqa: E402

SRC = ROOT / "workers/api/src"
ADMIN = os.environ["DATABASE_URL"]
# The migrations grant to the role only in a database with this name.
DATABASE = "nntunev2_production"
ROLE = "nntune_launch_runtime"
# Tables from before this migration were granted at launch, outside the migrations.
FIRST_RECORDED_GRANT = "0073"
# The ingest, fulfilment and staging trial logins write these, and the migrations give the
# runtime no write access. A runtime write to one of them is not caught here. Accepting any
# statement a writer may run would hide #2902, where only the fulfilment writer had the grant.
WRITER_ONLY = {
    "function admit_storage_digest_delete",
    "function attach_storage_digest_reference",
    "function store_storage_digest_candidate",
    "table catalogue_s3_sources",
    "table private_library_admissions",
    "table storage_s3_locator_intents",
}
MIRROR = "nntune_mirror"
# Stands in for the API's login on the mirror, whose real name the repository does not have.
MIRROR_ROLE = "nntune_mirror_reader"
# From this migration on, a mirror migration that adds a table copies mb_search_track's readers,
# so a table missing here needs a migration.
FIRST_COPIED_GRANT = "0081"
# Inferred from the migrations only. Nobody has read which grants the live mirror has, so if it
# lacks one of these, this check still passes.
MIRROR_INFERRED = (
    "mb_artist", "mb_artist_url", "mb_recording", "mb_recording_isrc", "mb_release", "mb_release_group", "mb_track",
    "mb_search_album", "mb_search_artist", "mb_search_track", "mb_url",
)
UNDEFINED_TABLE = "42P01"
# What this check cannot plan: the exact error, why, and each statement as its file and a digest of its text.
# Editing the statement or getting another error ends the exception. Nothing listed here is checked.
UNPLANNED = (
    ('syntax error at or near "{"', "The Worker fills in part of the text at run time.",
     """
     catalogue_charts.rs:60f7770d handlers.rs:c8b98ad2 handlers.rs:086d9c6e magic_redemption.rs:3b01c039
     private_browser_receipt.rs:12cd8ad7 request_fulfilment/mirror.rs:abd36f24
     request_fulfilment/mirror.rs:3e2ac80f request_fulfilment/mirror.rs:0f77b136
     request_fulfilment/mirror.rs:d74ff6a4 request_fulfilment/postgres.rs:26f6afd7
     request_fulfilment/postgres.rs:12ba4ce8 request_fulfilment/postgres.rs:23669f63
     session_retry_store.rs:8ec9de05 worker_entry.rs:1c037eec worker_entry.rs:b362e119 worker_entry.rs:0598b604
     worker_entry.rs:f81d6b84
     """),
    ('syntax error at or near "%"', "Only the billing deadline test compiles this, as several statements or a pattern.",
     """
     billing_deadline_test.rs:34d6e8c0 billing_deadline_test.rs:2955b974
     """),
    ("EXECUTE of transaction commands is not implemented",
     "Only the billing deadline test compiles this, as several statements or a pattern.",
     """
     billing_deadline_test.rs:fe739b23 billing_deadline_test.rs:1a98ed88
     """),
    ('relation "public.worker_billing_late_insert" does not exist',
     "Only the billing deadline test compiles this, and makes the table itself.",
     "billing_deadline_test.rs:5f113e8b"),
    ('relation "eligible" does not exist', "catalogue_charts.rs adds the query that defines it at run time.",
     """
     catalogue_charts.rs:77eec843 catalogue_charts.rs:64a62e0f catalogue_charts.rs:2cf91737
     """),
    ('relation "public.schema_migrations" does not exist', "apply_migration.py creates it, not a migration.",
     "handlers/private_trial/worker.rs:2032800a"),
    ('column "deleting_at" does not exist', "No migration creates it yet.",
     "private_playlists.rs:42b01da3"),
    ('column "deleting_at" of relation "playlists" does not exist', "No migration creates it yet.",
     "private_playlists.rs:52838ee2"),
    ("column p.deleting_at does not exist", "No migration creates it yet.",
     "private_playlists.rs:4897f440"),
    ('relation "playlist_tracks" does not exist', "No migration creates it yet.",
     """
     private_playlists.rs:140940dc private_playlists.rs:51e5bcf8 private_playlists.rs:8c5d6851
     private_playlists.rs:7f538b1d
     """),
    ('relation "public.ingest_session_completion_claims" does not exist', "No migration creates it yet.",
     """
     ingest_session_complete.rs:cdaab26e ingest_session_complete.rs:6696e630 ingest_session_complete.rs:add55f41
     ingest_session_complete.rs:2af48862 ingest_session_complete.rs:83545291 ingest_session_complete.rs:0320ac89
     ingest_session_complete.rs:93ee8c1f
     """),
    ('relation "public.ingest_session_part_checksums" does not exist', "No migration creates it yet.",
     """
     ingest_session_complete.rs:2b6fcee7 ingest_session_part.rs:59768b4f ingest_session_part.rs:875b2688
     """),
    ("could not determine data type of parameter $2",
     "The caller sends the type of a parameter that the text leaves open.",
     """
     handlers/private_trial/registration.rs:18856f2e worker_entry.rs:59793ba4
     """),
    ("could not determine data type of parameter $4",
     "The caller sends the type of a parameter that the text leaves open.",
     "private_catalogue_read.rs:42c55119"),
    ("could not determine data type of parameter $5",
     "The caller sends the type of a parameter that the text leaves open.",
     "request_fulfilment/mirror.rs:13c7d636"),
    ("operator does not exist: bigint <= text", "The caller sends the type of a parameter that the text leaves open.",
     "mixes_store.rs:c0197e15"),
    ("operator does not exist: text = uuid", "The caller sends the type of a parameter that the text leaves open.",
     "listen_history.rs:9d8515a1"),
)
PLAN = """CREATE FUNCTION pg_temp.plan(statement text) RETURNS text LANGUAGE plpgsql AS $plan$
BEGIN
    EXECUTE 'EXPLAIN (GENERIC_PLAN) ' || statement;
    RETURN '00000 ';
EXCEPTION WHEN OTHERS THEN
    RETURN SQLSTATE || ' ' || split_part(SQLERRM, E'\n', 1);
END $plan$;"""
# Fewer than this means the reader below stopped finding the Worker's SQL.
MIN_PLANNED = 300
MIN_PLANNED_MIRROR = 60

TOKEN = re.compile(
    r"""(?P<skip>\s+|//[^\n]*|/\*.*?\*/)
      | b?r(?P<hash>\#*)"(?P<raw>.*?)"(?P=hash)
      | b?"(?P<text>(?:\\.|[^"\\])*)"
      | b?'(?:\\.[^']*|[^\\'])'
      | (?P<code>'?\w+|.)""",
    re.S | re.X,
)
# One verb by itself, such as the HTTP method DELETE, is not a statement.
STATEMENT = re.compile(
    r"(?:\s|--[^\n]*\n|/\*.*?\*/)*(?:SELECT|INSERT|UPDATE|DELETE|WITH)\b(?!\s*\Z)", re.I | re.S,
)
PLACEHOLDER = re.compile(r"(?<!\{)\{([A-Za-z_]\w*)?\}(?!\})")
TEST_ITEM = re.compile(r"cfg\((?:all\()?test\b|(?:tokio::)?test$|(?:tokio::)?test\(")


def unescape(text):
    text = re.sub(r"\\\n\s*", "", text)
    return re.sub(r"\\(.)", lambda match: {"n": "\n", "t": "\t"}.get(match[1], match[1]), text)


def tokens(source):
    """(line, code, string) for each token, where one of code and string is empty."""
    line = 1
    for match in TOKEN.finditer(source):
        if match["skip"] is None:
            string = match["raw"]
            if match["text"] is not None:
                string = unescape(match["text"])
            yield line, match["code"] or "", string
        line += match[0].count("\n")


def without_tests(items):
    kept, index = [], 0
    while index < len(items):
        if [item[1] for item in items[index : index + 2]] == ["#", "["]:
            end = next(i for i in range(index, len(items)) if items[i][1] == "]")
            if TEST_ITEM.match("".join(item[1] for item in items[index + 2 : end])):
                depth, index, code = 0, end + 1, ""
                while index < len(items) and not (depth <= 0 and code in (";", "}")):
                    code = items[index][1]
                    depth += (code in ("(", "[", "{")) - (code in (")", "]", "}"))
                    index += 1
                continue
        kept.append(items[index])
        index += 1
    return kept


def sources():
    """Every file the Worker compiles outside its tests, from lib.rs down."""
    found, pending = {}, [SRC / "lib.rs"]
    while pending:
        path = pending.pop()
        items = found[path] = without_tests(list(tokens(path.read_text())))
        home = path.parent if path.name in ("lib.rs", "mod.rs") else path.with_suffix("")
        given = None
        for index, (_, code, _) in enumerate(items[:-2]):
            if code == "path" and items[index + 1][1] == "=":
                given = items[index + 2][2]
            elif code == "mod":
                name = items[index + 1][1]
                if items[index + 2][1] == ";":
                    options = [path.parent / given] if given else [home / f"{name}.rs", home / name / "mod.rs"]
                    pending += [option for option in options if option.is_file() and SRC in option.resolve().parents]
                given = None
    return found


def macros(files):
    """Each macro that only builds text, `() => { … }` or with literal parameters: its file, parameters and body."""
    found = {}
    for path, items in files.items():
        for index, (_, code, _) in enumerate(items[:-2]):
            if code == "macro_rules":
                name, start = items[index + 2][1], index + 4
                arrow = next(i for i in range(start, len(items)) if items[i][1] == "=")
                params = "".join(item[1] for item in items[start + 1 : arrow - 1])
                if re.fullmatch(r"(?:\$\w+:literal,?)*", params):
                    found[name] = path, re.findall(r"\$(\w+)", params), items[arrow + 3 :]
    return found


def expand(path, items, index, known, given):
    """The text of the string expression at `index` and where it ends, or None if none starts there.
    concat! is joined, include_str! read and each macro in `known` filled in."""
    _, code, string = items[index]
    if string is not None:
        return string, index + 1
    if code == "$" and items[index + 1][1] in given:
        return given[items[index + 1][1]], index + 2
    if code not in ("concat", "include_str", *known) or items[index + 1][1] != "!":
        return None
    parts, depth, index = [], 1, index + 3
    while depth:
        part = expand(path, items, index, known, given)
        if part:
            text, index = part
            parts.append(text)
        else:
            depth += (items[index][1] == "(") - (items[index][1] == ")")
            index += 1
    if code == "include_str":
        return (path.parent / parts[0]).read_text(), index
    if code == "concat":
        return "".join(parts), index
    home, params, body = known[code]
    return expand(home, body, 0, known, dict(zip(params, parts)))[0], index


def strings(path, items, known):
    """(line, text) of each string expression outside macro definitions."""
    index = 0
    while index < len(items):
        line, code, _ = items[index]
        if code == "macro_rules":
            depth, index = 1, index + 4
            while depth:
                depth += (items[index][1] in ("{", "(")) - (items[index][1] in ("}", ")"))
                index += 1
            continue
        part = expand(path, items, index, known, {})
        if part:
            yield line, part[0]
        index = part[1] if part else index + 1


def statements():
    files = sources()
    text_macros = macros(files)
    constants = {}
    for path, items in files.items():
        constants[path] = {}
        for index, (_, code, _) in enumerate(items[:-4]):
            if code in ("const", "static") and items[index + 2][1] == ":":
                value = next(i for i in range(index, len(items)) if items[i][1] in ("=", ";")) + 1
                part = value < len(items) and expand(path, items, value, text_macros, {})
                if part:
                    constants[path][items[index + 1][1]] = part[0]
    shared = {name: text for own in constants.values() for name, text in own.items()}
    for path, items in sorted(files.items()):
        known = shared | constants[path]
        for line, sql in strings(path, items, text_macros):
            if STATEMENT.match(sql):
                for _ in range(3):
                    sql = PLACEHOLDER.sub(lambda match: known.get(match[1], match[0]), sql)
                yield path.relative_to(SRC).as_posix(), line, sql.replace("{{}}", "{}")


def psql(url, *args, script=None):
    return subprocess.run(
        ["psql", url, "-X", "-q", "-At", "-v", "ON_ERROR_STOP=1", *args], input=script, text=True,
        check=True, stdout=subprocess.PIPE, env=os.environ | {"PGOPTIONS": "-c client_min_messages=warning"},
    ).stdout


def migrate(url, target, first, grant):
    """Apply the migrations of `target`, with the grants made outside them just before `first`."""
    steps = []
    for entry in tomllib.loads((ROOT / "migrations/manifest.toml").read_text())["migration"]:
        if entry["target"] == target:
            if grant and entry["file"] >= first:
                steps += ["-c", grant]
                grant = None
            steps += ["-f", str(ROOT / "migrations" / entry["file"])]
    psql(url, *steps)


def plan(url, role, found):
    """The SQLSTATE and message each statement gets, "00000" when it plans."""
    script = [f"SET ROLE {role};", PLAN]
    script += [f"SELECT pg_temp.plan($sql_{n}${sql}$sql_{n}$);" for n, (_, _, sql) in enumerate(found)]
    return [line.split(" ", 1) for line in psql(url, script="\n".join(script)).splitlines()]


@contextlib.contextmanager
def databases():
    """The app and mirror databases with every migration applied and the grants production is expected to have."""
    app, mirror = (re.sub(r"/[^/?]+(\?|$)", rf"/{name}\1", ADMIN) for name in (DATABASE, MIRROR))
    psql(ADMIN, "-c", f"CREATE ROLE {ROLE} NOLOGIN", "-c", f"CREATE ROLE {MIRROR_ROLE} NOLOGIN",
         "-c", f"CREATE DATABASE {DATABASE}", "-c", f"CREATE DATABASE {MIRROR}")
    try:
        migrate(app, "app", FIRST_RECORDED_GRANT,
                f"GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {ROLE}")
        migrate(mirror, "mirror", FIRST_COPIED_GRANT, f"GRANT SELECT ON {', '.join(MIRROR_INFERRED)} TO {MIRROR_ROLE}")
        # Every release of the mirror runs this, which lets its readers see the checkpoint row.
        psql(mirror, "-v", f"replay_role={ROLE}", script=READERS)
        yield app, mirror
    finally:
        psql(ADMIN, "-c", f"DROP DATABASE {DATABASE}", "-c", f"DROP DATABASE {MIRROR}",
             "-c", f"DROP ROLE {ROLE}", "-c", f"DROP ROLE {MIRROR_ROLE}")


def identity(file, sql):
    return f"{file}:{hashlib.sha256(sql.encode()).hexdigest()[:8]}"


def check(app, mirror):
    """Every problem found, and a summary."""
    found = list(statements())
    results = zip(found, plan(app, ROLE, found), plan(mirror, MIRROR_ROLE, found), strict=True)
    expected = {(name, error) for error, _, names in UNPLANNED for name in names.split()}
    failures, refused, planned, on_mirror, writers, listed = [], set(), 0, 0, 0, 0
    for (file, line, sql), (code, message), (mirror_code, mirror_message) in results:
        denied = f"workers/api/src/{file}:{line}: production answers 5xx here, "
        if code == UNDEFINED_TABLE != mirror_code:
            message = mirror_message
        if code == "00000":
            planned += 1
        elif code == "42501":
            target = message.removeprefix("permission denied for ")
            refused.add(target)
            writers += target in WRITER_ONLY
            if target not in WRITER_ONLY:
                failures.append(
                    f"{denied}{ROLE} has no privilege for {target}. Grant it in a new migration (copy the "
                    "DO $grant$ block in migrations/0092_member_hidden.sql) or change the SQL. If a migration "
                    "withholds it on purpose and another login runs this, add it to WRITER_ONLY."
                )
        elif code == UNDEFINED_TABLE and mirror_code == "00000":
            on_mirror += 1
        elif code == UNDEFINED_TABLE and mirror_code == "42501":
            failures.append(
                f"{denied}the API's mirror login has no privilege for "
                f"{message.removeprefix('permission denied for ')}. Grant it in a new mirror migration "
                "(copy the DO $$ block in migrations/0088_mb_recording_display_title.sql) or change the SQL."
            )
        elif (identity(file, sql), message) in expected:
            listed += 1
        else:
            failures.append(
                f"workers/api/src/{file}:{line}: not checked, because PostgreSQL cannot plan it: {message}. Fix the "
                "SQL. If a parameter's type is unclear, cast it ($5::bigint). If it cannot be planned here at all, put "
                f"{identity(file, sql)} in UNPLANNED under that error and the reason, in place of any old entry."
            )
    for target in sorted(WRITER_ONLY - refused):
        failures.append(f"{ROLE} is no longer refused {target}; remove it from WRITER_ONLY.")
    for name, count, least in (("app", planned, MIN_PLANNED), ("mirror", on_mirror, MIN_PLANNED_MIRROR)):
        if count < least:
            failures.append(f"Planned {count} statements on the {name} database, expected at least {least}.")
    return failures, (
        f"Planned {planned} statements in workers/api/src as {ROLE} and {on_mirror} as the API's mirror login, of "
        f"{len(found)}: {len(failures)} problems. Not checked: {writers} that only another login may run (WRITER_ONLY) "
        f"and {listed} listed in UNPLANNED. {len(MIRROR_INFERRED)} of the mirror login's grants are inferred, not read "
        "from the live mirror."
    )


def main():
    with databases() as (app, mirror):
        failures, summary = check(app, mirror)
    for failure in failures:
        print(failure, file=sys.stderr)
    print(summary)
    return bool(failures)


if __name__ == "__main__":
    sys.exit(main())
