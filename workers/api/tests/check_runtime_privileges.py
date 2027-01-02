"""Plan the API Worker's SQL as the logins production runs it with.

Production grants both of them table by table: nntune_launch_runtime on the app database, and
the API's own login on the MusicBrainz mirror. So a statement that passes every test as the
table owner can still answer 5xx there. EXPLAIN checks table, column and function privileges
without running the statement. It does not open the functions a statement calls, so the packed
mirror's lookups run too.
"""

import contextlib
import functools
import hashlib
import os
import re
import subprocess
import sys
import tomllib
from collections.abc import Callable, Iterator
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.append(str(ROOT / "containers/mb-import"))
from staging_replay_deploy import READERS  # noqa: E402

SRC = ROOT / "workers/api/src"
PRUNE = ROOT / "containers/mb-import/prune-mirror.sql"
DELTA = ROOT / "containers/mb-import/compact-delta.sql"
CATALOGUE = ROOT / "workers/api/tests/fixtures/packed_mirror_catalogue.sql"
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
# Only the placement writer inserts this receipt. The API must still be able to read it.
# Match the statement and denial once, so an edit, duplicate or new grant ends the exception.
WRITER_STATEMENTS = {
    ("request_fulfilment/placement_gate.rs",
     "INSERT INTO public.nntune_publication_receipts_v1 (claim, publisher)\n  VALUES ($1::text::uuid, $2)",
     "permission denied for table nntune_publication_receipts_v1"),
}
# prune-mirror.sql packs only a database with a name like this one.
MIRROR = "nntune_mb_prune_rehearsal"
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
# prune-mirror.sql makes this schema on the mirror, not a migration, and grants nobody anything in it. So the grants
# below are synthetic: no file here makes them for the live login, and nobody has read which ones it has.
PACKED = "mb_pruned"
PACKED_GRANTS = (f"GRANT USAGE ON SCHEMA {PACKED} TO {MIRROR_ROLE}",
                 f"GRANT SELECT ON ALL TABLES IN SCHEMA {PACKED} TO {MIRROR_ROLE}")
ID = "00000000-0000-0000-0000-000000000001"
# Together these read every table a lookup needs. Planning a statement that calls mb_artist_like passes without SELECT
# on mb_title_trigrams, for one.
LOOKUPS = (
    "mb_artist_like('%Performer%')", "mb_release_like('%Album%')", "mb_artist_search('Performer', 1, 0)",
    "mb_release_first('%', 20)",  # No trigram narrows this pattern, so it reads the ranked pages.
    "mb_release_search('Album', 1, 0)", "mb_recording_search('Track', 1, 0)", f"mb_artist_lookup('{{{ID}}}')",
    f"mb_release_lookup('{{{ID}}}')", f"mb_recording_lookup('{{{ID}}}')", f"mb_release_group_lookup('{ID}')",
    f"mb_linked_releases('{ID}', 'artist')", f"mb_tracks_for_release('{ID}')", f"mb_tracks_for_recording('{ID}')",
    f"mb_credits_for_recording('{ID}')",
    f"mb_recording_isrcs('{ID}')", "mb_isrc_recordings('{USAAA2600001}')", f"mb_url_lookup('{ID}')",
    f"mb_artist_urls('{ID}')", f"mb_recording_urls('{ID}')", f"mb_music_video_relatives('{ID}')",
)
# No such table and no such schema: the app database's answers that send a statement on to the mirror. PostgreSQL names
# only the first thing it misses, so what else the statement may read there is up to the schemas the login can use.
MISSING = ("42P01", "3F000")
MIRROR_SCHEMAS = ("public", PACKED)
# The API asks has_table_privilege before each of these reads and skips it on a no, so production does not fail here.
# Each entry is one statement and its exact error, written as in UNPLANNED, and excuses it once. A copy, an edit or
# another read of the same table fails. Once a migration grants the table, the entry fails too: remove it.
ASKED_FIRST = {
    ("catalogue.rs:d375d28e", "permission denied for table mb_recording_redirect"),
    ("catalogue.rs:375b759b", "permission denied for table mb_recording_redirect"),
}
# What this check cannot plan: the exact error, why, and each statement as its file and a digest of its text.
# Editing the statement or getting another error ends the exception. Nothing listed here is checked.
UNPLANNED = (
    ('syntax error at or near "{"', "The Worker fills in part of the text at run time.",
     """
     catalogue_charts.rs:60f7770d handlers.rs:c8b98ad2 handlers.rs:086d9c6e magic_redemption.rs:3b01c039
     private_browser_receipt.rs:12cd8ad7 request_fulfilment/mirror.rs:abd36f24
     request_fulfilment/mirror.rs:3e2ac80f request_fulfilment/mirror.rs:84ef4e85
     request_fulfilment/mirror.rs:d74ff6a4 request_fulfilment/postgres.rs:a50943f0
     request_fulfilment/postgres.rs:12ba4ce8 request_fulfilment/postgres.rs:23669f63
     request_fulfilment/postgres.rs:5b59c8b0 session_retry_store.rs:8ec9de05 worker_entry.rs:1c037eec
     worker_entry.rs:b362e119 worker_entry.rs:0598b604 worker_entry.rs:f81d6b84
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
    ('relation "public.libraries" does not exist', "The Library cutover must create and grant the normalized tables before the Worker uses this query.",
     "catalogue.rs:e53889b6"),
    ('relation "mb_release_redirect" does not exist', "No migration creates it yet. The API asks before it reads it.",
     "catalogue.rs:03055885 catalogue.rs:676ede0e"),
    ('relation "mb_release_group_redirect" does not exist',
     "No migration creates it yet. The API asks before it reads it.",
     "catalogue.rs:e3edcdc5 catalogue.rs:14c36f4d"),
    ('relation "public.nntune_placement_gate_v1" does not exist', "The mirror's operators create it, not a migration.",
     """
     request_fulfilment/placement_gate.rs:df856325 request_fulfilment/placement_gate.rs:d355c7a0
     request_fulfilment/placement_gate.rs:2908715d request_fulfilment/placement_gate.rs:be9dde5f
     request_fulfilment/placement_gate.rs:f579167f
     """),
    ('relation "public.nntune_placement_claims_v1" does not exist', "The mirror's operators create it, not a migration.",
     """
     request_fulfilment/placement_gate.rs:e0b90942 request_fulfilment/placement_gate.rs:434a022a
     request_fulfilment/placement_gate.rs:7b540fad
     """),
    ('relation "source_requests" does not exist', "The record of starts has a database of its own, behind SOURCE_RECORD.",
     """
     request_fulfilment/source_record.rs:483ca2f5 request_fulfilment/source_record.rs:e5deae6b
     request_fulfilment/source_record.rs:1b62de3e request_fulfilment/source_record.rs:108554d0
     request_fulfilment/source_record.rs:7568a0bd
     """),
    ('relation "public.request_fulfilment_references" does not exist',
     "scripts/request_fulfilment_import_grants.sql creates it, not a migration.",
     """
     request_fulfilment/import_store.rs:cfad23b2 request_fulfilment/publication.rs:0e401582
     """),
    ('relation "public.request_fulfilment_decoded" does not exist',
     "scripts/request_fulfilment_import_grants.sql creates it, not a migration.",
     """
     request_fulfilment/import_store.rs:d8c20adb request_fulfilment/publication.rs:a5dbac63
     """),
    ('relation "public.ingest_session_completion_claims" does not exist', "No migration creates it yet.",
     """
     ingest_session_complete.rs:cdaab26e ingest_session_complete.rs:6696e630 ingest_session_complete.rs:add55f41
     ingest_session_complete.rs:2af48862 ingest_session_complete.rs:e5a3a36a ingest_session_complete.rs:0320ac89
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
    ("operator does not exist: bigint <= text", "The caller sends the type of a parameter that the text leaves open.",
     "mixes_store.rs:c0197e15"),
    ("operator does not exist: text = uuid", "The caller sends the type of a parameter that the text leaves open.",
     "listen_history.rs:9d8515a1"),
)
ANSWER = """CREATE FUNCTION pg_temp.answer(statement text) RETURNS text LANGUAGE plpgsql AS $plan$
BEGIN
    EXECUTE statement;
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
    return re.sub(r"\\(?:u\{(\w+)\}|(.))", lambda match: chr(int(match[1], 16)) if match[1] else
                  {"n": "\n", "t": "\t"}.get(match[2], match[2]), text)


Token = tuple[int, str, str | None]
TextMacro = tuple[Path, list[str], list[Token]]


def tokens(source: str) -> Iterator[Token]:
    """(line, code, string) for each token, where one of code and string is empty."""
    line = 1
    for match in TOKEN.finditer(source):
        if match["skip"] is None:
            string = match["raw"]
            if match["text"] is not None:
                string = unescape(match["text"])
            yield line, match["code"] or "", string
        line += match[0].count("\n")


def without_tests(items: list[Token]) -> list[Token]:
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


@functools.cache  # The regression tests check the same files many times.
def code_outside_tests(source: str) -> list[Token]:
    return without_tests(list(tokens(source)))


def sources() -> dict[Path, list[Token]]:
    """Every file the Worker compiles outside its tests, from lib.rs down."""
    found: dict[Path, list[Token]] = {}
    pending = [SRC / "lib.rs"]
    while pending:
        path = pending.pop()
        items = found[path] = code_outside_tests(path.read_text())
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


def macros(files: dict[Path, list[Token]]) -> dict[str, TextMacro]:
    """Each macro that only builds text, `() => { … }` or with literal parameters: its file, parameters and body."""
    found: dict[str, TextMacro] = {}
    for path, items in files.items():
        for index, (_, code, _) in enumerate(items[:-2]):
            if code == "macro_rules":
                name, start = items[index + 2][1], index + 4
                arrow = next(i for i in range(start, len(items)) if items[i][1] == "=")
                params = "".join(item[1] for item in items[start + 1 : arrow - 1])
                if re.fullmatch(r"(?:\$\w+:literal,?)*", params):
                    found[name] = path, re.findall(r"\$(\w+)", params), items[arrow + 3 :]
    return found


def expand(
    path: Path, items: list[Token], index: int, known: dict[str, TextMacro], given: dict[str, str],
) -> tuple[list[str], int] | None:
    """The strings produced by the expression at `index`, and where it ends."""
    _, code, string = items[index]
    if string is not None:
        return [string], index + 1
    if code == "$" and items[index + 1][1] in given:
        return [given[items[index + 1][1]]], index + 2
    if code not in ("concat", "include_str", *known) or items[index + 1][1] != "!":
        return None
    parts: list[str] = []
    depth, index = 1, index + 3
    while depth:
        part = expand(path, items, index, known, given)
        if part:
            texts, index = part
            text, = texts
            parts.append(text)
        else:
            depth += (items[index][1] == "(") - (items[index][1] == ")")
            index += 1
    if code == "include_str":
        return [(path.parent / parts[0]).read_text()], index
    if code == "concat":
        return ["".join(parts)], index
    home, params, body = known[code]
    bindings = dict(zip(params, parts))
    if body[0][1] != "(":
        part = expand(home, body, 0, known, bindings)
        if part is not None:
            return part[0], index
        raise ValueError(f"{home}: expected text in {code}!")
    texts: list[str] = []
    position = 1
    while body[position][1] != ")":
        part = expand(home, body, position, known, bindings)
        if part is None:
            raise ValueError(f"{home}: expected text in {code}! tuple")
        values, position = part
        texts.extend(values)
        if body[position][1] == ",":
            position += 1
        elif body[position][1] != ")":
            raise ValueError(f"{home}: expected a comma in {code}! tuple")
    return texts, index


def strings(path: Path, items: list[Token], known: dict[str, TextMacro]) -> Iterator[tuple[int, str]]:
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
            for text in part[0]:
                yield line, text
        index = part[1] if part else index + 1


def statements(kept: Callable[[str], object] = STATEMENT.match) -> Iterator[tuple[str, int, str]]:
    files = sources()
    text_macros = macros(files)
    constants: dict[Path, dict[str, str]] = {}
    for path, items in files.items():
        constants[path] = {}
        for index, (_, code, _) in enumerate(items[:-4]):
            if code in ("const", "static") and items[index + 2][1] == ":":
                value = next(i for i in range(index, len(items)) if items[i][1] in ("=", ";")) + 1
                part = value < len(items) and expand(path, items, value, text_macros, {})
                if part and len(part[0]) == 1:
                    constants[path][items[index + 1][1]] = part[0][0]
    shared = {name: text for own in constants.values() for name, text in own.items()}
    for path, items in sorted(files.items()):
        known = shared | constants[path]
        for line, sql in strings(path, items, text_macros):
            if kept(sql):
                for _ in range(3):
                    sql = PLACEHOLDER.sub(lambda match: known.get(match[1], match[0]), sql)
                yield path.relative_to(SRC).as_posix(), line, sql.replace("{{}}", "{}")


def psql(url: str, *args: str, script: str | None = None) -> str:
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


def answers(url, role, queries):
    """The SQLSTATE and message each query gets, "00000" when it runs."""
    script = [f"SET ROLE {role};", ANSWER]
    script += [f"SELECT pg_temp.answer($sql_{n}${sql}$sql_{n}$);" for n, sql in enumerate(queries)]
    return [line.split(" ", 1) for line in psql(url, script="\n".join(script)).splitlines()]


def plan(url, role, found) -> list[list[str]]:
    return answers(url, role, ("EXPLAIN (GENERIC_PLAN) " + sql for _, _, sql in found))


def lookup_queries():
    return [f"SELECT count(*) FROM {PACKED}.{call} hit WHERE NOT hit IS NULL" for call in LOOKUPS]


def lookups(mirror):
    """Each packed lookup and the answer it gives the mirror login. It runs, because that opens the functions."""
    return zip(LOOKUPS, answers(mirror, MIRROR_ROLE, lookup_queries()), strict=True)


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
        psql(mirror, "-f", str(CATALOGUE), "-f", str(PRUNE), "-f", str(DELTA), "-c", ";".join(PACKED_GRANTS))
        yield app, mirror
    finally:
        psql(ADMIN, "-c", f"DROP DATABASE {DATABASE}", "-c", f"DROP DATABASE {MIRROR}",
             "-c", f"DROP ROLE {ROLE}", "-c", f"DROP ROLE {MIRROR_ROLE}")


def identity(file, sql):
    return f"{file}:{hashlib.sha256(sql.encode()).hexdigest()[:8]}"


def check(app: str, mirror: str) -> tuple[list[str], str]:
    """Every problem found, and a summary."""
    found = list(statements())
    results = zip(found, plan(app, ROLE, found), plan(mirror, MIRROR_ROLE, found), strict=True)
    expected = {(name, error) for error, _, names in UNPLANNED for name in names.split()}
    failures: list[str] = []
    refused, asked, planned, on_mirror, writers, listed = set(), set(ASKED_FIRST), 0, 0, 0, 0
    writer_statements = set(WRITER_STATEMENTS)
    for (file, line, sql), (code, message), (mirror_code, mirror_message) in results:
        denied = f"workers/api/src/{file}:{line}: production answers 5xx here, "
        elsewhere = code in MISSING
        if elsewhere and (PACKED in message or mirror_code not in MISSING):
            message = mirror_message
        if code == "00000":
            planned += 1
        elif code == "42501" and (file, sql, message) in writer_statements:
            writer_statements.remove((file, sql, message))
            writers += 1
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
        elif elsewhere and mirror_code == "00000":
            on_mirror += 1
        elif elsewhere and (identity(file, sql), message) in asked:
            asked.remove((identity(file, sql), message))
        elif elsewhere and mirror_code == "42501":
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
    usable = ("SELECT nspname FROM pg_namespace WHERE nspname !~ '^(pg_|information_schema$)' "
              f"AND has_schema_privilege('{MIRROR_ROLE}', oid, 'USAGE') ORDER BY 1")
    for schema in psql(mirror, "-c", usable).splitlines():
        if schema not in MIRROR_SCHEMAS:
            failures.append(
                f"The API's mirror login can use schema {schema}, so a statement meant for the app database passes when "
                "it names something there. Withhold it, or add it to MIRROR_SCHEMAS if the API reads it."
            )
    for call, (code, message) in lookups(mirror):
        if code != "00000":
            failures.append(
                f"containers/mb-import/prune-mirror.sql: the API's mirror login cannot run {PACKED}.{call}: {message}. "
                "Grant it what the lookup reads, or fix the lookup."
            )
    for target in sorted(WRITER_ONLY - refused):
        failures.append(f"{ROLE} is no longer refused {target}; remove it from WRITER_ONLY.")
    for file, sql, error in sorted(writer_statements):
        name = identity(file, sql)
        failures.append(f'{name} no longer gets "{error}" as {ROLE}; remove it from WRITER_STATEMENTS.')
    for name, error in sorted(asked):
        failures.append(f"{name} no longer gets \"{error}\" as the API's mirror login; remove it from ASKED_FIRST.")
    for name, count, least in (("app", planned, MIN_PLANNED), ("mirror", on_mirror, MIN_PLANNED_MIRROR)):
        if count < least:
            failures.append(f"Planned {count} statements on the {name} database, expected at least {least}.")
    return failures, (
        f"Planned {planned} statements in workers/api/src as {ROLE} and {on_mirror} as the API's mirror login, of "
        f"{len(found)}: {len(failures)} problems. Not checked: {writers} that only another login may run "
        "(WRITER_ONLY or WRITER_STATEMENTS), "
        f"{len(ASKED_FIRST - asked)} that the API skips when refused (ASKED_FIRST) and {listed} listed in UNPLANNED. "
        f"{len(MIRROR_INFERRED)} of the mirror login's grants are inferred, and those on {PACKED} are made up here to "
        f"run its {len(LOOKUPS)} lookups. None was read from the live mirror."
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
