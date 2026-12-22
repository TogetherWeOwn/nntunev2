"""Plan the API Worker's SQL as the login production runs it with.

Production grants nntune_launch_runtime table by table, so a statement that passes every
test as the table owner can still answer 5xx there. EXPLAIN checks table, column and
function privileges without running the statement.
"""

import os
import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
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
    "table nntune_publication_receipts_v1",
    "table private_library_admissions",
    "table storage_s3_locator_intents",
}
PLAN = """CREATE FUNCTION pg_temp.plan(statement text) RETURNS text LANGUAGE plpgsql AS $plan$
BEGIN
    EXECUTE 'EXPLAIN (GENERIC_PLAN) ' || statement;
    RETURN '00000 ';
EXCEPTION WHEN OTHERS THEN
    RETURN SQLSTATE || ' ' || split_part(SQLERRM, E'\n', 1);
END $plan$;"""
# Fewer than this means the reader below stopped finding the Worker's SQL.
MIN_PLANNED = 300

TOKEN = re.compile(
    r"""(?P<skip>\s+|//[^\n]*|/\*.*?\*/)
      | b?r(?P<hash>\#*)"(?P<raw>.*?)"(?P=hash)
      | b?"(?P<text>(?:\\.|[^"\\])*)"
      | b?'(?:\\.[^']*|[^\\'])'
      | (?P<code>'?\w+|.)""",
    re.S | re.X,
)
STATEMENT = re.compile(r"(?:\s|--[^\n]*\n)*(?:SELECT|INSERT|UPDATE|DELETE|WITH)\b", re.I)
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


def strings(path, items, index=0):
    """Each string expression from `index`, with concat! joined and include_str! read."""
    while index < len(items):
        line, code, string = items[index]
        index += 1
        if code not in ("concat", "include_str") or items[index][1] != "!":
            if string is not None:
                yield line, string
            continue
        depth, parts, include = 0, [], code == "include_str"
        while depth or not parts or items[index - 1][1] != ")":
            _, inner, string = items[index]
            index += 1
            depth += (inner == "(") - (inner == ")")
            include |= inner == "include_str"
            if string is not None:
                parts.append((path.parent / string).read_text() if include else string)
                include = False
        yield line, "".join(parts)


def statements():
    files = sources()
    constants = {}
    for path, items in files.items():
        constants[path] = {}
        for index, (_, code, _) in enumerate(items[:-4]):
            if code in ("const", "static") and items[index + 2][1] == ":":
                value = next(i for i in range(index, len(items)) if items[i][1] in ("=", ";")) + 1
                if items[value][2] is not None or items[value][1] in ("concat", "include_str"):
                    constants[path][items[index + 1][1]] = next(strings(path, items, value))[1]
    shared = {name: text for own in constants.values() for name, text in own.items()}
    for path, items in sorted(files.items()):
        known = shared | constants[path]
        for line, sql in strings(path, items):
            if STATEMENT.match(sql):
                for _ in range(3):
                    sql = PLACEHOLDER.sub(lambda match: known.get(match[1], match[0]), sql)
                yield path.relative_to(SRC).as_posix(), line, sql


def psql(url, *args, script=None):
    return subprocess.run(
        ["psql", url, "-X", "-q", "-At", "-v", "ON_ERROR_STOP=1", *args], input=script, text=True,
        check=True, stdout=subprocess.PIPE, env=os.environ | {"PGOPTIONS": "-c client_min_messages=warning"},
    ).stdout


def migrate(url):
    launch = f"GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {ROLE}"
    steps = []
    for entry in tomllib.loads((ROOT / "migrations/manifest.toml").read_text())["migration"]:
        if entry["target"] == "app":
            if launch and entry["file"] >= FIRST_RECORDED_GRANT:
                steps += ["-c", launch]
                launch = None
            steps += ["-f", str(ROOT / "migrations" / entry["file"])]
    psql(url, *steps)


def plan(url, found):
    """The SQLSTATE and message each statement gets, "00000" when it plans."""
    script = [f"SET ROLE {ROLE};", PLAN]
    script += [f"SELECT pg_temp.plan($sql_{n}${sql}$sql_{n}$);" for n, (_, _, sql) in enumerate(found)]
    return [line.split(" ", 1) for line in psql(url, script="\n".join(script)).splitlines()]


def main():
    found = list(statements())
    url = re.sub(r"/[^/?]+(\?|$)", rf"/{DATABASE}\1", ADMIN)
    psql(ADMIN, "-c", f"CREATE ROLE {ROLE} NOLOGIN", "-c", f"CREATE DATABASE {DATABASE}")
    try:
        migrate(url)
        results = list(zip(found, plan(url, found), strict=True))
    finally:
        psql(ADMIN, "-c", f"DROP DATABASE {DATABASE}", "-c", f"DROP ROLE {ROLE}")

    failures, refused = [], set()
    for (file, line, _), (code, message) in results:
        if code == "42501":
            target = message.removeprefix("permission denied for ")
            refused.add(target)
            if target not in WRITER_ONLY:
                failures.append(
                    f"workers/api/src/{file}:{line}: production answers 5xx here, {ROLE} has no privilege "
                    f"for {target}. Grant it in a new migration (copy the DO $grant$ block in "
                    "migrations/0092_member_hidden.sql) or change the SQL. If a migration withholds it "
                    "on purpose and another login runs this, add it to WRITER_ONLY."
                )
    for target in sorted(WRITER_ONLY - refused):
        failures.append(f"{ROLE} is no longer refused {target}; remove it from WRITER_ONLY.")
    planned = sum(code == "00000" for _, (code, _) in results)
    if planned < MIN_PLANNED:
        failures.append(f"Planned {planned} statements, expected at least {MIN_PLANNED}.")
    for failure in failures:
        print(failure, file=sys.stderr)
    print(f"Planned {planned} of {len(results)} statements in workers/api/src as {ROLE}, "
          f"{len(failures)} problems. The rest read the mirror or are built at run time.")
    return bool(failures)


if __name__ == "__main__":
    sys.exit(main())
