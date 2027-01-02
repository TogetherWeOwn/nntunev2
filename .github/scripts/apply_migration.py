#!/usr/bin/env python3
"""Apply one migration and record it in ``public.schema_migrations``."""
import argparse
import hashlib
import os
import pathlib
import posixpath
import re
import subprocess
import sys
import urllib.parse
from collections.abc import Iterable, Sequence
from typing import NotRequired, TypedDict

import migration_history

# The tracking table's rows are deploy proof for the production schema gate, so
# its write privileges are pinned here. The dated backfill generator
# freezes its historical DDL separately. No role other than
# the table owner (the migrator role that creates it) may hold a write
# privilege — on the table (``pg_class.relacl``) or on any column
# (``pg_attribute.attacl``; column-level INSERT alone can forge a
# tracking row, and it never appears in ``relacl``) — whatever the
# database's default privileges granted at CREATE time. The revoke
# pass runs on every DDL execution, so a later stray GRANT is removed
# by the next apply; the schema gate also fails closed while such a
# grant exists. Read privileges are untouched. Qualify runner-owned
# routines, catalogs, types and operators: migrations deliberately put public first.
DDL = """CREATE TABLE IF NOT EXISTS public.schema_migrations (
    file       pg_catalog.text PRIMARY KEY,
    sha256     pg_catalog.text NOT NULL
               CHECK (sha256 OPERATOR(pg_catalog.~) '^[0-9a-f]{64}$'),
    applied_at pg_catalog.timestamptz NOT NULL DEFAULT pg_catalog.now(),
    applied_by pg_catalog.text NOT NULL
);
REVOKE INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER
    ON TABLE public.schema_migrations FROM PUBLIC;
DO $privileges$
DECLARE
    grant_row pg_catalog.record;
BEGIN
    FOR grant_row IN
        SELECT DISTINCT a.grantee
        FROM pg_catalog.pg_class c
        JOIN pg_catalog.pg_namespace n ON n.oid OPERATOR(pg_catalog.=) c.relnamespace
        CROSS JOIN pg_catalog.aclexplode(c.relacl) a
        WHERE n.nspname OPERATOR(pg_catalog.=) 'public'
          AND c.relname OPERATOR(pg_catalog.=) 'schema_migrations'
          AND a.privilege_type OPERATOR(pg_catalog.=) ANY
              (ARRAY['INSERT', 'UPDATE', 'DELETE', 'TRUNCATE', 'REFERENCES', 'TRIGGER'])
          AND a.grantee OPERATOR(pg_catalog.<>) c.relowner
    LOOP
        IF grant_row.grantee OPERATOR(pg_catalog.=) 0 THEN
            EXECUTE 'REVOKE INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER '
                 OPERATOR(pg_catalog.||) 'ON TABLE public.schema_migrations FROM PUBLIC';
        ELSE
            EXECUTE pg_catalog.format(
                'REVOKE INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER '
                'ON TABLE public.schema_migrations FROM %I',
                pg_catalog.pg_get_userbyid(grant_row.grantee));
        END IF;
    END LOOP;
    -- Column privileges live in pg_attribute.attacl, not relacl, so the
    -- table-level pass above cannot see them; revoke per column. Only
    -- INSERT, UPDATE and REFERENCES exist as column-level writes.
    FOR grant_row IN
        SELECT DISTINCT a.grantee, t.attname
        FROM pg_catalog.pg_class c
        JOIN pg_catalog.pg_namespace n ON n.oid OPERATOR(pg_catalog.=) c.relnamespace
        JOIN pg_catalog.pg_attribute t ON t.attrelid OPERATOR(pg_catalog.=) c.oid
            AND t.attnum OPERATOR(pg_catalog.>) 0 AND NOT t.attisdropped
        CROSS JOIN pg_catalog.aclexplode(t.attacl) a
        WHERE n.nspname OPERATOR(pg_catalog.=) 'public'
          AND c.relname OPERATOR(pg_catalog.=) 'schema_migrations'
          AND a.privilege_type OPERATOR(pg_catalog.=) ANY
              (ARRAY['INSERT', 'UPDATE', 'REFERENCES'])
          AND a.grantee OPERATOR(pg_catalog.<>) c.relowner
    LOOP
        IF grant_row.grantee OPERATOR(pg_catalog.=) 0 THEN
            EXECUTE pg_catalog.format(
                'REVOKE INSERT (%I), UPDATE (%I), REFERENCES (%I) '
                'ON TABLE public.schema_migrations FROM PUBLIC',
                grant_row.attname, grant_row.attname, grant_row.attname);
        ELSE
            EXECUTE pg_catalog.format(
                'REVOKE INSERT (%I), UPDATE (%I), REFERENCES (%I) '
                'ON TABLE public.schema_migrations FROM %I',
                grant_row.attname, grant_row.attname, grant_row.attname,
                pg_catalog.pg_get_userbyid(grant_row.grantee));
        END IF;
    END LOOP;
END
$privileges$;"""

ADVISORY_LOCK_KEY = 7271901
ALREADY_SAME = "schema-migrations: already recorded"
ALREADY_DIFFERENT = "schema-migrations: recorded with a different sha256"
WRONG_DATABASE = "schema-migrations: unexpected database"
MISSING_PRIOR = "schema-migrations: earlier migration not recorded"
CONFLICTING_HISTORY = "schema-migrations: conflicting recorded history"

FILE_RE = re.compile(r"^\d{4}_[A-Za-z0-9_]+\.sql$")
DATABASE_RE = re.compile(r"^[A-Za-z0-9_]+$")
DOLLAR_QUOTE_RE = re.compile(r"\$([A-Za-z_][A-Za-z0-9_]*)?\$")
WORD_RE = re.compile(r"[A-Za-z_][A-Za-z_0-9$]*")
TRANSACTION_WORDS = {
    "BEGIN", "START", "COMMIT", "END", "ABORT", "ROLLBACK", "SAVEPOINT", "RELEASE",
}
SESSION_OPTIONS = (
    "-c search_path=public,pg_catalog -c standard_conforming_strings=on "
    "-c statement_timeout=90000 -c lock_timeout=10000 "
    "-c idle_in_transaction_session_timeout=90000"
)


class ApplyError(Exception):
    # A fixed label for the failure, set only by psql(); never output text, which can carry hosts and values.
    reason = None


def sql_statements(text):
    if any(ord(ch) < 32 and ch not in "\t\n\r\f" for ch in text):
        raise ApplyError("unsupported control character in migration")
    statements, tokens, i, n = [], [], 0, len(text)
    while i < n:
        start = i
        if ord(text[i]) > 127:
            raise ApplyError("non-ASCII SQL must be quoted")
        if text[i] in " \t\n\r\f":
            i += 1
            continue
        if text.startswith("--", i):
            end = re.search(r"[\r\n]", text[i:])
            i = n if end is None else i + end.start()
            continue
        if text.startswith("/*", i):
            depth, i = 1, i + 2
            while i < n and depth:
                if text.startswith("/*", i):
                    depth, i = depth + 1, i + 2
                elif text.startswith("*/", i):
                    depth, i = depth - 1, i + 2
                else:
                    i += 1
            if depth:
                raise ApplyError("unterminated block comment in migration")
            continue
        if text[i] == "\\":
            raise ApplyError("psql meta-commands are not supported")
        if text[i:i + 2].upper() == "U&":
            raise ApplyError("Unicode escape syntax is not supported")
        escaped = text[i:i + 2].upper() == "E'"
        if text[i] in "'\"" or escaped:
            if escaped:
                i += 1
            quote = text[i]
            i += 1
            while i < n:
                if escaped and text[i] == "\\":
                    i += 2
                elif text[i] == quote:
                    i += 1
                    if i < n and text[i] == quote:
                        i += 1
                    else:
                        break
                else:
                    i += 1
            else:
                raise ApplyError("unterminated quoted token in migration")
            token = "<identifier>" if quote == '"' else "<string>"
            # Newline-separated string constants inherit E-string escape
            # rules across the boundary in PostgreSQL. Refuse this rare
            # form rather than lex its continuation with different rules.
            if token == "<string>" and tokens and tokens[-1][0] == "<string>":
                raise ApplyError("implicit string continuation is not supported")
        elif match := DOLLAR_QUOTE_RE.match(text, i):
            end = text.find(match.group(0), match.end())
            if end == -1:
                raise ApplyError("unterminated dollar quote in migration")
            i = end + len(match.group(0))
            token = "<quoted>"
        elif match := WORD_RE.match(text, i):
            i = match.end()
            token = match.group(0).upper()
        else:
            token, i = text[i], i + 1
        if token == ";":
            if tokens:
                statements.append((tokens, i))
                tokens = []
        else:
            tokens.append((token, start, i))
    if tokens:
        raise ApplyError("migration statements must end with a semicolon")
    return statements


def transaction_body(body: str) -> str:
    statements = sql_statements(body)
    if not statements:
        raise ApplyError("migration has no SQL statements")
    words = [[token for token, _, _ in tokens] for tokens, _ in statements]
    wrapped = words[0] == ["BEGIN"] and words[-1] == ["COMMIT"]
    inner = words[1:-1] if wrapped else words
    if not inner:
        raise ApplyError("transaction envelope must contain SQL")
    for statement in inner:
        if (statement[0] in TRANSACTION_WORDS
                or statement[:2] == ["PREPARE", "TRANSACTION"]
                or "BEGIN" in statement
                or statement[0] in {"RESET", "DISCARD", "COPY"}):
            raise ApplyError("unsupported transaction control or SQL form")
        if statement[0] == "SET" and statement != [
                "SET", "SEARCH_PATH", "=", "PUBLIC", ",", "PG_CATALOG"]:
            raise ApplyError("only the pinned search_path SET is supported")
    if wrapped:
        opening, closing = statements[0], statements[-1]
        return (body[:opening[0][0][1]] + body[opening[1]:closing[0][0][1]]
                + body[closing[1]:])
    return body


class MigrationFile(TypedDict):
    file: str
    sha256: str


class MigrationEntry(MigrationFile):
    target: str
    renamed_from: NotRequired[list[MigrationFile]]
    source_rename_history: NotRequired[list[dict[str, str]]]


def load_manifest(manifest_path) -> list[MigrationEntry]:
    try:
        return migration_history.parse_manifest(migration_history.read_input(manifest_path))
    except migration_history.HistoryError as exc:
        raise ApplyError(f"cannot read manifest: {exc}") from exc


def validate_entries(entries):
    try:
        return migration_history.validate_entries(entries)
    except migration_history.HistoryError as exc:
        raise ApplyError(f"invalid manifest: {exc}") from exc


def entry_identity(entry: MigrationEntry) -> list[tuple[str, str]]:
    identity = [(entry["file"], entry["sha256"])]
    identity += [(alias["file"], alias["sha256"])
                 for alias in entry.get("renamed_from", [])]
    return identity


def resolve_entry(entries: list[MigrationEntry], filename, sha256):
    validate_entries(entries)
    for index, entry in enumerate(entries):
        identity = entry_identity(entry)
        if dict(identity).get(filename) is not None:
            if dict(identity)[filename] != sha256:
                raise ApplyError(
                    f"{filename} sha256 {sha256} does not match the manifest "
                    f"{dict(identity)[filename]}"
                )
            priors = [entry_identity(earlier) for earlier in entries[:index]
                      if earlier["target"] == entry["target"]]
            return entry["target"], identity, priors
    raise ApplyError(f"{filename} is not listed in the manifest")


def quote_literal(value, label="applied-by"):
    if migration_history.LEDGER_CONTROL_RE.search(value) or not value.strip():
        raise ApplyError(f"{label} must be non-empty printable text")
    return "'" + value.replace("'", "''") + "'"


def validate_expected_database(expected_database):
    if not isinstance(expected_database, str) \
            or not DATABASE_RE.fullmatch(expected_database):
        raise ApplyError(
            "--expect-database must be a plain database name ([A-Za-z0-9_]+)")
    return expected_database


def insert_sql(filename, sha256, applied_by, applied_at=None, on_conflict=True):
    when = f"'{applied_at}'::pg_catalog.timestamptz" if applied_at else "pg_catalog.now()"
    conflict = "\nON CONFLICT (file) DO NOTHING" if on_conflict else ""
    return (
        "INSERT INTO public.schema_migrations (file, sha256, applied_at, applied_by)\n"
        "VALUES (\n"
        f"    {quote_literal(filename)},\n"
        f"    '{sha256}',\n"
        f"    {when},\n"
        f"    {quote_literal(applied_by)}\n"
        f"){conflict};"
    )


def database_guard_sql(expected_database):
    return f"""DO $dbguard$
BEGIN
    IF pg_catalog.current_database() OPERATOR(pg_catalog.<>) {quote_literal(expected_database, "expect-database")} THEN
        RAISE EXCEPTION '{WRONG_DATABASE}';
    END IF;
END
$dbguard$;"""


def ddl_sql(expected_database):
    # Bootstrap/ACL writes need serialization too: concurrent CREATE or
    # REVOKE can race on catalog tuples even when B is correctly locked.
    # A still commits independently and releases its lock before B.
    return (database_guard_sql(expected_database)
            + f"\nSELECT pg_catalog.pg_advisory_xact_lock({ADVISORY_LOCK_KEY});\n"
            + DDL + "\n")


def history_names_for(entries, identity):
    index = next(i for i, entry in enumerate(entries)
                 if entry_identity(entry) == identity)
    target = entries[index]["target"]
    found = set()
    for entry in entries[:index + 1]:
        if entry["target"] != target:
            continue
        for edge in entry.get("source_rename_history", []):
            found.add(posixpath.basename(edge["old_path"]))
            found.add(posixpath.basename(edge["new_path"]))
    return tuple(sorted(found))


def pairs_of(pairs: Iterable[tuple[str, str]]) -> str:
    return " OR ".join(
        f"(file OPERATOR(pg_catalog.=) {quote_literal(name)} "
        f"AND sha256 OPERATOR(pg_catalog.=) '{sha}')" for name, sha in pairs) or "false"


def guard_sql(identity: Sequence[tuple[str, str]], expected_database,
              priors: Sequence[Sequence[tuple[str, str]]] = (), history_names=(),
              *, known: Iterable[tuple[str, str]]):
    """Transaction B's guard, run under the runner's lock. `known` is every (file, sha256) the manifest lists, of
    either target: a recorded row outside it was written by another history, so this file is not applied over it."""
    permitted = list(identity) + [pair for prior in priors for pair in prior]
    denied = sorted({name for pairs in (identity, *priors) for name, _sha in pairs}
                    | set(history_names))
    duplicate_checks = "".join(f"""
    IF (SELECT pg_catalog.count(*) FROM public.schema_migrations
        WHERE {pairs_of(pairs)}) OPERATOR(pg_catalog.>) 1 THEN
        RAISE EXCEPTION '{CONFLICTING_HISTORY}';
    END IF;""" for pairs in (identity, *priors))
    names = " OR ".join(
        f"file OPERATOR(pg_catalog.=) {quote_literal(name)}" for name, _sha in identity)
    denied_names = " OR ".join(
        f"file OPERATOR(pg_catalog.=) {quote_literal(name)}" for name in denied)
    prior_checks = "".join(f"""
    IF NOT EXISTS (SELECT 1 FROM public.schema_migrations
               WHERE {pairs_of(prior)}) THEN
        RAISE EXCEPTION '{MISSING_PRIOR}';
    END IF;""" for prior in priors)
    return f"""SELECT pg_catalog.pg_advisory_xact_lock({ADVISORY_LOCK_KEY});
DO $guard$
BEGIN
    IF pg_catalog.current_database() OPERATOR(pg_catalog.<>) {quote_literal(expected_database, "expect-database")} THEN
        RAISE EXCEPTION '{WRONG_DATABASE}';
    END IF;
    IF EXISTS (SELECT 1 FROM public.schema_migrations
               WHERE ({denied_names})
                 AND NOT ({pairs_of(permitted)})) THEN
        RAISE EXCEPTION '{CONFLICTING_HISTORY}';
    END IF;
    IF EXISTS (SELECT 1 FROM public.schema_migrations
               WHERE NOT ({pairs_of(known)})) THEN
        RAISE EXCEPTION '{CONFLICTING_HISTORY}';
    END IF;
    {duplicate_checks.strip()}
    IF EXISTS (SELECT 1 FROM public.schema_migrations
               WHERE {pairs_of(identity)}) THEN
        RAISE EXCEPTION '{ALREADY_SAME}';
    END IF;
    IF EXISTS (SELECT 1 FROM public.schema_migrations
               WHERE {names}) THEN
        RAISE EXCEPTION '{ALREADY_DIFFERENT}';
    END IF;{prior_checks}
END
$guard$;"""


def compose(file_path, manifest_path, applied_by, record_only=False,
            *, expect_database, precondition: str = ""):
    """Transaction B for one file. A caller's precondition runs after the guard, under the same lock, before the
    file's SQL: the staging installer checks there what only it knows (its manifest order and schema pins)."""
    validate_expected_database(expect_database)
    path = pathlib.Path(file_path)
    filename = path.name
    if not FILE_RE.fullmatch(filename):
        raise ApplyError(f"not a numbered migration filename: {filename}")
    try:
        if path.is_symlink() or not path.is_file():
            raise ApplyError("migration must be a regular file")
        with path.open("rb") as stream:
            contents = stream.read(migration_history.MAX_BLOB + 1)
    except OSError as exc:
        raise ApplyError(f"cannot read migration: {exc}") from exc
    if len(contents) > migration_history.MAX_BLOB:
        raise ApplyError("migration input bound exceeded")
    sha256 = hashlib.sha256(contents).hexdigest()
    entries = load_manifest(manifest_path)
    target, identity, priors = resolve_entry(entries, filename, sha256)
    history_names = history_names_for(entries, identity)
    try:
        body = transaction_body(contents.decode("utf-8"))
    except UnicodeError as exc:
        raise ApplyError("migration must be valid UTF-8") from exc
    known = [pair for entry in entries for pair in entry_identity(entry)]
    parts = [guard_sql(identity, expect_database, priors, history_names, known=known)]
    if precondition:
        parts.append(precondition)
    if not record_only:
        parts.append(body.rstrip() + "\n")
    parts.append(insert_sql(filename, sha256, applied_by, on_conflict=False))
    return "\n".join(parts) + "\n", filename, sha256, target


def connection_env(database_url):
    try:
        url = urllib.parse.urlsplit(database_url)
        port = url.port
        query = urllib.parse.parse_qs(url.query, strict_parsing=True, keep_blank_values=True)
    except ValueError:
        raise ApplyError("DATABASE_URL is missing or malformed") from None
    database = urllib.parse.unquote(url.path.removeprefix("/"))
    if (url.scheme not in ("postgres", "postgresql") or not url.hostname
            or not url.username or not database or url.fragment):
        raise ApplyError("DATABASE_URL is missing or malformed")
    if set(query) - {"sslmode", "sslrootcert"} or len(query.get("sslmode", [])) > 1:
        raise ApplyError("DATABASE_URL carries unsupported connection options")
    if query.get("sslrootcert", ["system"]) != ["system"]:
        raise ApplyError("DATABASE_URL sslrootcert must be system when present")
    sslmode = query.get("sslmode", [None])[0]
    local = url.hostname in ("localhost", "127.0.0.1", "::1")
    if sslmode is not None and sslmode not in ("disable", "allow", "prefer", "require", "verify-ca", "verify-full"):
        raise ApplyError("DATABASE_URL carries unsupported connection options")
    if sslmode != "verify-full" and not local:
        raise ApplyError("DATABASE_URL requires sslmode=verify-full off localhost")
    child = {k: v for k, v in os.environ.items()
             if k in ("PATH", "HOME", "LANG", "LC_ALL", "SSL_CERT_FILE", "SSL_CERT_DIR")}
    child.update({
        "PGHOST": url.hostname,
        "PGPORT": str(port or 5432),
        "PGDATABASE": database,
        "PGUSER": urllib.parse.unquote(url.username),
        "PGCONNECT_TIMEOUT": "10",
        "PGOPTIONS": SESSION_OPTIONS,
    })
    if url.password:
        child["PGPASSWORD"] = urllib.parse.unquote(url.password)
    if sslmode:
        child["PGSSLMODE"] = sslmode
        child["PGSSLROOTCERT"] = "/etc/ssl/certs/ca-certificates.crt"
    return child


_CONNECT_FAILURES = (
    ("too many connections", "connect-too-many-connections"), ("too many clients", "connect-too-many-connections"), ("remaining connection slots", "connect-too-many-connections"),
    ("authentication failed", "connect-auth"), ("timeout expired", "connect-timeout"), ("timed out", "connect-timeout"),
    ("connection refused", "connect-refused"), ("translate host name", "connect-dns"),
    ("name or service not known", "connect-dns"), ("ssl", "connect-tls"), ("certificate", "connect-tls"),
    ("starting up", "connect-unavailable"), ("shutting down", "connect-unavailable"), ("recovery mode", "connect-unavailable"),
)


def psql_failure_class(stderr):
    """Name a failed psql from a fixed vocabulary, never its text.

    A connect-* class means the first connection failed, so no statement ran and a retry is safe.
    """
    text = stderr.lower()
    if "could not translate host name" in text:
        return "connect-dns"
    head, failed, reason = text.lstrip().partition(" failed:")
    if failed and head.startswith("psql: error: connection to server"):
        # The head echoes the host, so match the reason alone.
        return next((label for needle, label in _CONNECT_FAILURES if needle in reason), "connect-other")
    if "connection to server was lost" in text or "server closed the connection unexpectedly" in text:
        return "connection-lost"
    return "sql-error"


def psql(child, sql, single_transaction=False):
    args = ["psql", "--no-psqlrc", "--no-password", "--quiet", "--tuples-only",
            "--no-align", "--set", "ON_ERROR_STOP=1"]
    if single_transaction:
        args.append("--single-transaction")
    try:
        result = subprocess.run(
            args, input=sql, text=True, capture_output=True, timeout=120,
            env={**child, "PGOPTIONS": SESSION_OPTIONS})
    except subprocess.TimeoutExpired:
        raise ApplyError(
            "psql timed out; commit outcome may be unknown; reconcile the "
            "original checksum receipt and effects before retrying") from None
    except OSError:
        raise ApplyError("cannot start psql; connection details redacted") from None
    if result.returncode != 0:
        if ALREADY_SAME in result.stderr:
            raise _AlreadyRecorded(same=True)
        if ALREADY_DIFFERENT in result.stderr:
            raise _AlreadyRecorded(same=False)
        if WRONG_DATABASE in result.stderr:
            raise ApplyError(
                "connected database does not match --expect-database; refusing")
        if CONFLICTING_HISTORY in result.stderr:
            raise ApplyError(
                "recorded history conflicts with the manifest or source "
                "rename history; refusing")
        if MISSING_PRIOR in result.stderr:
            raise ApplyError(
                "an earlier same-target migration is not recorded; "
                "apply migrations in manifest order")
        failure = ApplyError(
            f"psql failed (exit code {result.returncode}); database output redacted; "
            "possible causes include SQL or connection failure and server-side timeout; "
            "commit outcome may be unknown; reconcile the original checksum receipt "
            "and effects before retrying; consult access-controlled server logs "
            "through the approved operator process")
        failure.reason = psql_failure_class(result.stderr)
        raise failure
    return result.stdout


class _AlreadyRecorded(Exception):
    def __init__(self, same):
        super().__init__(same)
        self.same = same


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--file", required=True, help="migration SQL file")
    parser.add_argument("--applied-by", required=True)
    parser.add_argument("--expect-database", required=True,
                        help="database this apply must target; checked "
                             "against DATABASE_URL and current_database()")
    parser.add_argument("--manifest", default="migrations/manifest.toml")
    parser.add_argument("--record-only", action="store_true",
                        help="only write the tracking row (file already applied)")
    parser.add_argument("--dry-run", action="store_true",
                        help="print the composed SQL; do not connect")
    args = parser.parse_args(argv)
    try:
        sql, filename, _sha256, target = compose(
            args.file, args.manifest, args.applied_by, args.record_only,
            expect_database=args.expect_database)
        if args.dry_run:
            print(ddl_sql(args.expect_database) + sql, end="")
            return 0
        child = connection_env(os.environ.get("DATABASE_URL", ""))
        if child["PGDATABASE"] != args.expect_database:
            raise ApplyError(
                "DATABASE_URL database does not match --expect-database; refusing")
        psql(child, ddl_sql(args.expect_database), single_transaction=True)
        try:
            psql(child, sql, single_transaction=True)
        except _AlreadyRecorded as recorded:
            if recorded.same:
                print(f"apply-migration: {filename} already recorded; nothing applied")
                return 0
            raise ApplyError(
                f"{filename} (or its pre-rename original) is already recorded "
                "with a different sha256; refusing") from None
    except ApplyError as exc:
        label = f" [{exc.reason}]" if exc.reason else ""
        print(f"apply-migration: {exc}{label}", file=sys.stderr)
        return 1
    print(f"apply-migration: {filename} ({target}) recorded for {args.applied_by}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
