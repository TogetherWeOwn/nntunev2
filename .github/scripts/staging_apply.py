#!/usr/bin/env python3
"""Agent-dispatchable staging migration apply driver."""
import argparse
import contextlib
import datetime
import hashlib
import json
import os
import queue
import re
import subprocess
import sys
import threading
import time
import urllib.parse
import uuid
from pathlib import Path

import migration_history

FILE_RE = migration_history.FILE_RE
SECRET_ENV = "PLANETSCALE_MIGRATOR_URL_STAGING"
PROGRAMMATIC_SECRET_ENV = "PLANETSCALE_PROGRAMMATIC_INGEST_MIGRATOR_URL_STAGING"
TRUSTED_DIRNAME = ".github/scripts"
CHILD_ENV_ALLOWLIST = ("PATH", "HOME", "LANG", "LC_ALL", "SSL_CERT_FILE", "SSL_CERT_DIR")


class StagingApplyError(Exception):
    pass


def _env(environ):
    return os.environ if environ is None else environ


def normalize_url(raw, expected_database):
    if not raw:
        raise StagingApplyError("staging migrator secret is missing")
    try:
        url = urllib.parse.urlsplit(raw)
        url.port
        query = urllib.parse.parse_qs(url.query, strict_parsing=True, keep_blank_values=True)
    except ValueError:
        raise StagingApplyError("staging migrator URL is malformed") from None
    database = urllib.parse.unquote(url.path.removeprefix("/"))
    if (url.scheme not in ("postgres", "postgresql") or not url.hostname
            or not url.username or not database or url.fragment):
        raise StagingApplyError("staging migrator URL is malformed")
    if database != expected_database:
        raise StagingApplyError("staging migrator URL does not target the expected database")
    if (set(query) - {"sslmode", "sslrootcert"}
            or len(query.get("sslmode", [])) > 1
            or query.get("sslmode", ["verify-full"])[0] not in (
                "disable", "allow", "prefer", "require", "verify-ca", "verify-full")
            or query.get("sslrootcert", ["system"]) != ["system"]):
        raise StagingApplyError("staging migrator URL carries unsupported connection options")
    query["sslmode"] = ["verify-full"]
    return urllib.parse.urlunsplit(
        (url.scheme, url.netloc, url.path,
         urllib.parse.urlencode(query, doseq=True), ""))


def allowlisted_child_env(database_url, environ=None):
    source = _env(environ)
    child = {key: source[key] for key in CHILD_ENV_ALLOWLIST if key in source}
    child["DATABASE_URL"] = database_url
    return child


def load_entries(data_root):
    manifest_path = Path(data_root) / "migrations/manifest.toml"
    if manifest_path.parent.is_symlink():
        raise StagingApplyError("migrations directory must not be a symlink")
    try:
        return migration_history.parse_manifest(migration_history.read_input(manifest_path))
    except migration_history.HistoryError as exc:
        raise StagingApplyError(f"invalid migration manifest: {exc}") from None


def entry_names(entry):
    names = [entry["file"]]
    names += [alias["file"] for alias in entry.get("renamed_from", [])]
    return names


def find_entry(entries, filename):
    for entry in entries:
        if filename in entry_names(entry) or entry["file"] == filename:
            return entry
    return None


def plan_files(entries, migration_file, mode):
    if not FILE_RE.fullmatch(migration_file):
        raise StagingApplyError("file must be a migration basename")
    app = [entry for entry in entries if entry.get("target") == "app"]
    app_names = [entry["file"] for entry in app]
    if mode == "all-pending":
        if migration_file not in app_names:
            raise StagingApplyError("file is not an app migration in the pinned manifest")
        return app_names[:app_names.index(migration_file) + 1]
    if mode != "single":
        raise StagingApplyError("mode must be single or all-pending")
    entry = find_entry(entries, migration_file)
    if entry is not None and entry.get("target") != "app":
        raise StagingApplyError("file is not an app migration in the pinned manifest")
    if entry is None:
        raise StagingApplyError("file is not listed in the pinned manifest")
    return [migration_file]


def trusted_script_path(trusted_root, name="apply_migration.py"):
    return Path(trusted_root) / TRUSTED_DIRNAME / name


def apply_overlay(args):
    from apply_migration import ApplyError, connection_env
    from staging_trial_schema import compose, install

    if args.mode != "single" or args.expect_database != "nntunev2_staging":
        raise StagingApplyError("overlay requires a single protected staging apply")
    try:
        roots = (args.trusted_root, args.data_root)
        if args.file == "private-trial":
            label = "Private trial"
            secret_name = SECRET_ENV
            sql, digest = compose(*roots, os.environ.get("TRIAL_WRITER_ROLE", ""),
                                  os.environ.get("TRIAL_READER_ROLE", ""), database=args.expect_database)
        else:
            from staging_programmatic_ingest_schema import compose as programmatic_schema
            label = "Programmatic ingest"
            secret_name = PROGRAMMATIC_SECRET_ENV
            sql, digest = programmatic_schema(*roots, database=args.expect_database)
        url = normalize_url(os.environ.get(secret_name, ""), args.expect_database)
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
            outcome = install(connection_env(url), sql)
            print(f"{label} schema {outcome} on `{args.expect_database}`. "
                  f"Bundle SHA-256 `{digest}`.", file=summary)
    except ApplyError as exc:
        raise StagingApplyError(str(exc)) from None
    except (KeyError, OSError, ValueError):
        raise StagingApplyError("overlay apply failed; details redacted") from None


PSQL = ["psql", "--no-psqlrc", "--no-password", "--quiet", "--tuples-only", "--no-align", "--set", "ON_ERROR_STOP=1"]
# The staging CLI logs in only through an install reservation: a pooler entry for the staging database capped at one
# server session, in session mode, that the pooler keeps connected as the staging migrator. Reading the pooler's own
# console takes no PostgreSQL connection slot, so the CLI decides before any login; using the held session opens
# none, and a second launch, a retry or an aborted run cannot add one. Without that held session it defers.
RESERVATION_ENV = "PLANETSCALE_MIGRATOR_RESERVATION_URL_STAGING"
CONSOLE_PSQL = ["psql", "--no-psqlrc", "--no-password", "--quiet", "--no-align", "--pset", "footer=off",
                "--set", "ON_ERROR_STOP=1"]
CONSOLE_SQL = "SHOW DATABASES;\n\\echo\nSHOW USERS;\n\\echo\nSHOW CONFIG;\n\\echo\nSHOW SERVERS;\n"
# The staging installer's own lock, distinct from the runner's apply_migration.ADVISORY_LOCK_KEY. The CLI's one
# connection takes it without waiting and holds it for the whole run, so two staging installs, from this line or
# another, never interleave a ledger read with each other's writes. Every read and write checks it is still held.
INSTALL_LOCK_KEY = 7271902
ADMIT_SQL = f"SELECT pg_backend_pid()::text || '|' || pg_try_advisory_lock({INSTALL_LOCK_KEY})::text;"
LOCK_HELD = ("EXISTS (SELECT 1 FROM pg_catalog.pg_locks WHERE locktype = 'advisory' AND granted "
             "AND pid = pg_catalog.pg_backend_pid() AND database = (SELECT oid FROM pg_catalog.pg_database "
             f"WHERE datname = pg_catalog.current_database()) AND classid = 0 AND objid = {INSTALL_LOCK_KEY} "
             "AND objsubid = 1)")
LOCK_LOST = "staging-apply: this session does not hold the install lock"
LOCK_GUARD = f"DO $lock$ BEGIN IF NOT {LOCK_HELD} THEN RAISE EXCEPTION '{LOCK_LOST}'; END IF; END $lock$;\n"

LEDGER_SQL = r"""BEGIN TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY;
SET LOCAL row_security = off;{local}
SELECT to_regclass('public.schema_migrations') IS NOT NULL AS has_ledger \gset
\if :has_ledger
SELECT json_build_object('database', current_database(), 'rows', COALESCE(
    (SELECT json_agg(json_build_array(file, sha256)) FROM public.schema_migrations), '[]'::json){install});
\else
SELECT json_build_object('database', current_database(), 'rows', '[]'::json{install});
\endif
COMMIT;
"""
# Read only by the staging CLI: whether its connection holds the install lock, and up to five schema objects no
# migration of an empty ledger could have made (extension members and the ledger table itself excluded).
INSTALL_FACTS = r""",
    'locked', """ + LOCK_HELD + r""",
    'untracked', (SELECT COALESCE(json_agg(name ORDER BY name), '[]'::json) FROM (
        SELECT format('%I.%I', n.nspname, o.name) AS name
        FROM (SELECT 'pg_class'::regclass, oid, relnamespace, relname FROM pg_class
                WHERE relkind IN ('r', 'p', 'v', 'm', 'f', 'S', 'c')
                  AND oid IS DISTINCT FROM to_regclass('public.schema_migrations')
              UNION ALL SELECT 'pg_proc'::regclass, oid, pronamespace, proname FROM pg_proc
              UNION ALL SELECT 'pg_type'::regclass, oid, typnamespace, typname FROM pg_type WHERE typrelid = 0
             ) AS o (catalog, oid, namespace, name)
        JOIN pg_namespace n ON n.oid = o.namespace
        WHERE n.nspname NOT LIKE 'pg\_%' AND n.nspname <> 'information_schema'
          AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.classid = o.catalog AND d.objid = o.oid
                          AND d.deptype IN ('e', 'i'))
        ORDER BY 1 LIMIT 5) AS found)"""
LATER_RECORDED = "staging-apply: a later app migration is recorded"
SCHEMA_CHANGED = "staging-apply: schema drift from the recorded prefix"


class SessionEnded(Exception):
    def __init__(self, lines, timed_out=False):
        super().__init__("psql session ended")
        self.text, self.timed_out = "\n".join(lines), timed_out


class Session:
    """The staging CLI's one connection: a psql fed through a pipe that takes the install lock, reads and writes. It
    stops at the first error, which ends the connection, so the server rolls back what was open and drops the lock."""

    def __init__(self, child):
        self.mark, self.steps = f"staging-apply-{uuid.uuid4().hex}", 0
        self.proc = subprocess.Popen(PSQL, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                     env=child)
        self.lines = queue.Queue()
        threading.Thread(target=self._drain, daemon=True).start()

    def _drain(self):
        for raw in self.proc.stdout:
            self.lines.put(raw.decode("utf-8", "replace").rstrip("\n"))
        self.lines.put(None)

    def run(self, sql, timeout=180):
        """Send one step and return the lines it printed; SessionEnded carries them if the session ends first."""
        self.steps += 1
        done, out = f"{self.mark}-{self.steps}", []
        try:
            self.proc.stdin.write(f"{sql}\nSELECT '{done}';\n".encode())
            self.proc.stdin.flush()
        except OSError:
            pass  # psql has exited; its output says why
        deadline = time.monotonic() + timeout
        while True:
            try:
                line = self.lines.get(timeout=max(deadline - time.monotonic(), 0))
            except queue.Empty:
                self.close()
                raise SessionEnded(out, timed_out=True) from None
            if line is None:
                raise SessionEnded(out)
            if line == done:
                return out
            out.append(line)

    def close(self):
        with contextlib.suppress(OSError):
            self.proc.stdin.close()
        try:
            self.proc.wait(timeout=60)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait()


def ended(exc, step):
    """Why the session ended at `step`, in a fixed vocabulary: never its output, which can carry hosts and values."""
    from apply_migration import (ALREADY_DIFFERENT, ALREADY_SAME, CONFLICTING_HISTORY, MISSING_PRIOR, WRONG_DATABASE,
                                 psql_failure_class)
    text = exc.text
    if exc.timed_out:
        return f"{step} did not finish in time; its outcome is unknown; re-run the install, which reads the ledger first"
    if changed := re.search(re.escape(SCHEMA_CHANGED) + r" \((.*)\)\s*$", text, re.M):
        return f"the schema changed while {step} waited ({changed.group(1)}); refused before writing it"
    for marker, reason in ((LOCK_LOST, "this run no longer holds the staging install lock"),
                           (LATER_RECORDED, "a later app migration was recorded while it waited"),
                           (ALREADY_SAME, "another writer recorded it while it waited"),
                           (ALREADY_DIFFERENT, "another writer recorded it with a different sha256"),
                           (CONFLICTING_HISTORY, "the recorded history conflicts with the manifest"),
                           (MISSING_PRIOR, "an earlier app migration is not recorded"),
                           (WRONG_DATABASE, "the connected database is not the expected one")):
        if marker in text:
            return f"{reason}; refused before writing {step}"
    failure = psql_failure_class(text)
    if failure.startswith("connect-"):
        return f"could not connect to the staging database [{failure}]; nothing was written; retry later"
    return (f"psql stopped at {step} [{failure}]; database output redacted; its outcome may be unknown; re-run the "
            "install, which reads the ledger first")


def write_precondition(expected, pins, recorded):
    """Checked inside the runner's write transaction, under its lock, so what another session commits while this write
    waits is seen before it: this session still holds the install lock, no later app migration recorded, and the schema
    exactly what a clean install of the first `recorded` app migrations holds."""
    from apply_migration import pairs_of
    from staging_app_schema import FACTS, expected as state

    later: list[tuple[str, str]]
    later = [pair for file, sha, aliases in expected[recorded + 1:] for pair in ((file, sha), *aliases)]
    pinned = quote_literal(json.dumps(sorted(pins["objects"])))
    want = quote_literal(json.dumps(state(pins, recorded), sort_keys=True))
    return f"""SET LOCAL search_path = pg_catalog;
{LOCK_GUARD}DO $staging$
DECLARE
    live jsonb := {FACTS}::jsonb;
    changed text;
BEGIN
    IF EXISTS (SELECT 1 FROM public.schema_migrations WHERE {pairs_of(later)}) THEN
        RAISE EXCEPTION '{LATER_RECORDED}';
    END IF;
    SELECT string_agg(name, ', ' ORDER BY name) INTO changed FROM (
        SELECT name FROM jsonb_array_elements_text({pinned}::jsonb) AS name
        WHERE live ->> name IS DISTINCT FROM {want}::jsonb ->> name ORDER BY name LIMIT 5) AS drifted;
    IF changed IS NOT NULL THEN
        RAISE EXCEPTION '{SCHEMA_CHANGED} (%)', changed;
    END IF;
END
$staging$;
SET LOCAL search_path = public, pg_catalog;"""


def check_prefix(payload, expected, expected_database, pins=None):
    """Count the app migrations the ledger records, refusing unless they are exactly the manifest's first ones.

    With pins (the staging CLI), also refuse unless the reading connection holds the install lock, refuse an empty
    ledger over a schema that already holds objects, and refuse a schema that is not the one a clean install of the
    recorded migrations has: idempotent migrations would keep objects of another shape, and a finished ledger would
    vouch for a schema that was rolled back."""
    from staging_api_schema_gate import compare

    try:
        database, rows = payload["database"], [tuple(row) for row in payload["rows"]]
        locked, untracked, schema = (True, [], {}) if pins is None else (
            payload["locked"], [str(n) for n in payload["untracked"]], payload["schema"])
        if not isinstance(schema, dict):
            raise TypeError
    except (KeyError, TypeError, ValueError):
        raise StagingApplyError("ledger read failed; details redacted") from None
    if database != expected_database:
        raise StagingApplyError("connected database does not match the expected database")
    if locked is not True:
        raise StagingApplyError("this run does not hold the staging install lock; retry the install")
    if len(rows) > len(expected) or not compare(expected[:len(rows)], rows):
        raise StagingApplyError("the recorded ledger is not a checksum-valid prefix of the app manifest; "
                                "reconcile it before applying")
    if not rows and untracked:
        raise StagingApplyError("the ledger is empty but the database already holds schema objects "
                                f"({', '.join(untracked)}); reconcile it before applying")
    if pins is not None:
        from staging_app_schema import drift
        if changed := drift(pins, len(rows), schema):
            raise StagingApplyError(f"the schema is not what a clean install of the {len(rows)} recorded app migrations "
                                    f"holds ({', '.join(changed[:5])}); reconcile it before applying")
    return len(rows)


def recorded_prefix(expected, child, expected_database):
    """Production's read: the ledger alone, in a psql session of its own."""
    result = subprocess.run(PSQL, input=LEDGER_SQL.format(install="", local=""), text=True, capture_output=True,
                            timeout=60, env=child)
    try:
        if result.returncode != 0:
            raise ValueError
        payload = migration_history.decode_json(result.stdout)
    except (migration_history.HistoryError, ValueError):
        raise StagingApplyError("ledger read failed; details redacted") from None
    return check_prefix(payload, expected, expected_database)


def session_prefix(session, expected, expected_database, pins):
    """The staging CLI's read on its own connection: ledger, lock and schema in one snapshot."""
    from staging_app_schema import FACTS

    install = INSTALL_FACTS + ",\n    'schema', " + FACTS
    try:
        lines = session.run(LEDGER_SQL.format(install=install, local="\nSET LOCAL search_path = pg_catalog;"),
                            timeout=120)
        payload = migration_history.decode_json("\n".join(lines))
    except (SessionEnded, migration_history.HistoryError, ValueError) as exc:
        if isinstance(exc, SessionEnded) and not exc.timed_out:
            from apply_migration import psql_failure_class
            if (failure := psql_failure_class(exc.text)).startswith("connect-"):
                raise StagingApplyError(f"could not connect to the staging database [{failure}]; nothing was "
                                        "written; retry later") from None
        raise StagingApplyError("ledger read failed; details redacted") from None
    return check_prefix(payload, expected, expected_database, pins)


def reserved_backend(database_url, console_url):
    """Before any PostgreSQL login: the pid of the one session the pooler holds for this install, read from the pooler's
    console. Defers unless the console reports the staging database capped at one server session, session pooling for
    the migrator, and that one session idle and logged in as the migrator."""
    from apply_migration import ApplyError, connection_env

    def deferred(why):
        return StagingApplyError(f"deferred before any database login: {why}; nothing was written; retry later")

    if not console_url:
        raise deferred(f"no install reservation is configured ({RESERVATION_ENV})")
    try:
        console = connection_env(normalize_url(console_url, "pgbouncer"))
    except (ApplyError, StagingApplyError):
        raise deferred("the install reservation URL is malformed") from None
    target = connection_env(database_url)
    if (console["PGHOST"], console["PGPORT"]) != (target["PGHOST"], target["PGPORT"]):
        raise deferred("the staging migrator URL does not reach the reservation's pooler")
    del console["PGOPTIONS"]
    try:
        result = subprocess.run(CONSOLE_PSQL, input=CONSOLE_SQL, env=console, text=True, capture_output=True, timeout=30)
        databases, users, config, servers = ([dict(zip(head.split("|"), row.split("|"))) for row in rows]
                                             for head, *rows in map(str.splitlines, result.stdout.split("\n\n")))
    except (OSError, subprocess.TimeoutExpired, ValueError):
        result = None
    if result is None or result.returncode != 0:
        raise deferred("the reservation's pooler did not answer")
    database, user = target["PGDATABASE"], target["PGUSER"]
    entry = next((row for row in databases if row.get("name") == database), {})
    mode = (next((row.get("pool_mode") for row in users if row.get("name") == user), "") or entry.get("pool_mode")
            or next((row.get("value") for row in config if row.get("key") == "pool_mode"), ""))
    held = [row for row in servers if row.get("database") == database]
    if entry.get("database") != database or entry.get("max_connections") != "1":
        raise deferred("the pooler does not cap the staging database at one server session")
    if mode != "session":
        raise deferred("the pooler does not keep each client on one server session")
    if (len(held) != 1 or held[0].get("user") != user or held[0].get("state") not in ("idle", "used")
            or held[0].get("close_needed") != "0" or not held[0].get("remote_pid", "").isdigit()):
        raise deferred("the pooler holds no idle session reserved for the staging migrator")
    return int(held[0]["remote_pid"])


def admit(session, reserved):
    """The run's first step on its one connection: it is on the reserved session and takes the install lock without
    waiting, so a deferral frees the reservation at once."""
    try:
        pid, locked = (session.run(ADMIT_SQL, timeout=60) or [""])[0].split("|")
    except SessionEnded as exc:
        raise StagingApplyError(ended(exc, "the install lock")) from None
    except ValueError:
        raise StagingApplyError("the install lock read failed; nothing was written; retry later") from None
    if pid != str(reserved):
        raise StagingApplyError("deferred: the pooler gave this run a session other than the reserved one; nothing "
                                "was written; retry later")
    if locked != "true":
        raise StagingApplyError("deferred: another install holds the staging install lock; nothing was written; "
                                "retry later")


def install(session, files, expected, position, pins, data_root, applied_by, expected_database, progress_path, done):
    """The staging CLI's install on its one connection, which holds the install lock: read, apply what is pending, read
    again."""
    import apply_migration

    manifest = Path(data_root) / "migrations/manifest.toml"
    recorded = session_prefix(session, expected, expected_database, pins)
    for filename in files:
        if position[filename] < recorded:
            print(f"apply-migration: {filename} already recorded; nothing applied")
            continue
        if position[filename] > recorded:
            raise StagingApplyError("an earlier app migration is not recorded; apply migrations in manifest order")
        with open(progress_path, "w") as handle:
            handle.write(filename)
        try:
            sql, _name, _sha, target = apply_migration.compose(
                Path(data_root) / "migrations" / filename, manifest, applied_by,
                expect_database=expected_database, precondition=write_precondition(expected, pins, recorded))
        except apply_migration.ApplyError as exc:
            print(f"apply-migration: {exc}", file=sys.stderr)
            raise StagingApplyError(f"apply refused on the first failure at migrations/{filename}") from None
        try:
            session.run(f"BEGIN;\n{LOCK_GUARD}{apply_migration.ddl_sql(expected_database)}COMMIT;")
            session.run(f"BEGIN;\n{sql}COMMIT;")
        except SessionEnded as exc:
            print(f"apply-migration: {ended(exc, f'migrations/{filename}')}", file=sys.stderr)
            raise StagingApplyError(f"apply refused on the first failure at migrations/{filename}") from None
        print(f"apply-migration: {filename} ({target}) recorded for {applied_by}")
        done.append(filename)
        recorded += 1
    session_prefix(session, expected, expected_database, pins)


def apply_files(trusted_root, data_root, migration_file, applied_by, mode,
                expected_database, environ=None, exclusive=False):
    from staging_api_schema_gate import GateError, load_expected

    trusted_root = str(Path(trusted_root).resolve())
    data_root = str(Path(data_root).resolve())
    source = _env(environ)
    entries = load_entries(data_root)
    files = plan_files(entries, migration_file, mode)
    database_url = normalize_url(source.get(SECRET_ENV, ""), expected_database)
    if (not applied_by or len(applied_by) > 200
            or migration_history.LEDGER_CONTROL_RE.search(applied_by)):
        raise StagingApplyError("applied_by must be non-empty printable text")
    child = allowlisted_child_env(database_url, source)
    script = trusted_script_path(trusted_root)
    if not Path(script).is_file():
        raise StagingApplyError("trusted apply_migration.py is missing")
    try:
        expected = load_expected(Path(data_root) / "migrations/manifest.toml")
    except GateError as exc:
        raise StagingApplyError(f"invalid migration manifest: {exc}") from None
    position = {name: index for index, entry in enumerate(e for e in entries if e.get("target") == "app")
                for name in entry_names(entry)}
    for filename in files:
        if not FILE_RE.fullmatch(filename):
            raise StagingApplyError("manifest carries a malformed migration filename")
    done = []
    progress_path = source.get("APPLY_PROGRESS", ".apply-progress")
    try:
        if exclusive:
            from staging_app_schema import PINS, covers
            try:
                pins = migration_history.decode_json(trusted_script_path(trusted_root, PINS).read_text())
            except (OSError, ValueError):
                pins = None
            if not covers(pins, [(file, sha) for file, sha, _aliases in expected]):
                raise StagingApplyError(f"{TRUSTED_DIRNAME}/{PINS} is not the generated pins of this exact manifest; "
                                        "regenerate it with staging_app_schema.py")
            from apply_migration import connection_env
            reserved = reserved_backend(database_url, source.get(RESERVATION_ENV, ""))
            session = Session(connection_env(database_url))
            try:
                admit(session, reserved)
                install(session, files, expected, position, pins, data_root, applied_by, expected_database,
                        progress_path, done)
            finally:
                session.close()
            return done
        # Production passes exclusive=False: its deploys are serialised by the workflow and it reads its own ledger.
        reader = evidence_child_env(database_url, expected_database)
        recorded = 0
        for filename in files:
            # Read the ledger again before every write that could add a row, so a history another
            # writer changed since the last read is refused before this run builds on it.
            if position[filename] >= recorded:
                recorded = recorded_prefix(expected, reader, expected_database)
                if position[filename] > recorded:
                    raise StagingApplyError("an earlier app migration is not recorded; "
                                            "apply migrations in manifest order")
            with open(progress_path, "w") as handle:
                handle.write(filename)
            # -E -s ignores PYTHONPATH and the user site-packages but
            # keeps the trusted script directory on sys.path, so the
            # sibling `import migration_history` resolves (isolated -I
            # would drop the script directory and break that import).
            argv = [sys.executable, "-E", "-s", str(script),
                    "--file", str(Path(data_root) / "migrations" / filename),
                    "--manifest", str(Path(data_root) / "migrations/manifest.toml"),
                    "--applied-by", applied_by,
                    "--expect-database", expected_database]
            result = subprocess.run(argv, capture_output=True, text=True,
                                    env=child, timeout=180, cwd=trusted_root)
            if result.stdout:
                print(result.stdout, end="")
            if result.returncode != 0:
                if result.stderr:
                    print(result.stderr, end="", file=sys.stderr)
                raise StagingApplyError(
                    f"apply refused on the first failure at migrations/{filename}")
            done.append(filename)
        recorded_prefix(expected, reader, expected_database)
    finally:
        output_path = source.get("GITHUB_OUTPUT")
        if output_path:
            with open(output_path, "a") as handle:
                handle.write(f"applied_files={','.join(done)}\n")
    return done


def evidence_child_env(raw, expected_database):
    url = urllib.parse.urlsplit(normalize_url(raw, expected_database))
    database = urllib.parse.unquote(url.path.removeprefix("/"))
    url.port
    return {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "HOME": os.environ.get("HOME", "/home/runner"),
        "PGHOST": url.hostname, "PGPORT": str(url.port or 5432),
        "PGDATABASE": database,
        "PGUSER": urllib.parse.unquote(url.username),
        "PGPASSWORD": urllib.parse.unquote(url.password or ""),
        "PGSSLMODE": "verify-full",
        "PGSSLROOTCERT": "/etc/ssl/certs/ca-certificates.crt",
        "PGCONNECT_TIMEOUT": "10",
        "PGOPTIONS": ("-c default_transaction_read_only=on "
                      "-c statement_timeout=30000 -c lock_timeout=10000 "
                      "-c search_path=pg_catalog"),
    }


def quote_literal(name):
    return "'" + name.replace("'", "''") + "'"


def read_row(child, entry):
    names = entry_names(entry)
    in_list = ", ".join(quote_literal(name) for name in names)
    sql = ("SELECT file, sha256, applied_at, applied_by "
           f"FROM public.schema_migrations WHERE file IN ({in_list});")
    result = subprocess.run(
        ["psql", "--no-psqlrc", "--no-password", "--quiet",
         "--tuples-only", "--no-align", "--field-separator", "\t",
         "--set", "ON_ERROR_STOP=1"],
        input=sql.encode("utf-8"),
        capture_output=True, timeout=60, env=child)
    if result.returncode != 0:
        raise StagingApplyError("evidence read failed; connection details redacted")
    return result.stdout.decode("utf-8").removesuffix("\n")


def verified_row_fields(row, entry):
    fields = row.split("\t")
    if (len(fields) != 4 or fields[0] not in entry_names(entry) or fields[1] != entry["sha256"]
            or not fields[2] or not fields[3]
            or any(migration_history.LEDGER_CONTROL_RE.search(field) for field in fields)):
        raise StagingApplyError("ledger row missing, ambiguous or mismatched")
    return fields


def run_evidence(data_root, migration_file, applied_files, apply_outcome,
                 expected_database, environ=None):
    data_root = str(Path(data_root).resolve())
    source = _env(environ)
    entries = load_entries(data_root)
    requested = migration_file
    files = [f for f in (applied_files or "").split(",") if f]
    if not files:
        files = [requested]
    summary_path = source["GITHUB_STEP_SUMMARY"]
    with open(summary_path, "a") as handle:
        handle.write("### Recorded schema_migrations rows\n")
    progress_path = source.get("APPLY_PROGRESS", ".apply-progress")
    if Path(progress_path).is_file():
        in_flight = Path(progress_path).read_text().strip()
        if (in_flight and in_flight not in files
                and (apply_outcome or "") != "success"):
            with open(summary_path, "a") as handle:
                handle.write(
                    f"- In-flight at failure: `{in_flight}` "
                    "(outcome unknown — reconcile the receipt and effects "
                    "before retrying)\n")
    missing = []
    for filename in files:
        if not FILE_RE.fullmatch(filename):
            raise StagingApplyError("malformed migration filename in evidence list")
    child = evidence_child_env(source.get(SECRET_ENV, ""), expected_database)
    with open(summary_path, "a") as handle:
        for filename in files:
            entry = find_entry(entries, filename)
            if entry is None:
                raise StagingApplyError("file is not listed in the pinned manifest")
            row = read_row(child, entry)
            if not row:
                missing.append(filename)
                continue
            verified_row_fields(row, entry)
            handle.write(f"- `{row}`\n")
    if apply_outcome == "success" and missing:
        raise StagingApplyError(
            "apply succeeded but no recorded row exists for: " + ", ".join(missing))


def validate_ledger_audit(entries, rows, cutoff):
    if not FILE_RE.fullmatch(cutoff):
        raise StagingApplyError("invalid ledger audit cutoff")
    app = [entry for entry in entries if entry.get("target") == "app"]
    names = [entry["file"] for entry in app]
    if names.count(cutoff) != 1:
        raise StagingApplyError("ledger audit cutoff is not an app migration")
    expected = app[:names.index(cutoff) + 1]
    accepted = {}
    for index, entry in enumerate(expected):
        for name in entry_names(entry):
            if name in accepted:
                raise StagingApplyError("ambiguous ledger manifest")
            accepted[name] = (index, entry["sha256"])
    if not isinstance(rows, list) or len(rows) > 4096:
        raise StagingApplyError("invalid ledger audit evidence")
    seen = set()
    records = []
    for row in rows:
        if not isinstance(row, list) or len(row) != 4:
            raise StagingApplyError("invalid ledger audit evidence")
        filename, digest, applied_at, applied_by = row
        if (not isinstance(filename, str) or len(filename) > 255
                or not FILE_RE.fullmatch(filename)
                or not isinstance(digest, str) or not re.fullmatch(r"[0-9a-f]{64}", digest)
                or not isinstance(applied_at, str) or not 1 <= len(applied_at) <= 64
                or not re.fullmatch(r"[0-9 :.+TZ-]+", applied_at)
                or not isinstance(applied_by, str) or not 1 <= len(applied_by) <= 200
                or any(ord(ch) < 0x20 for ch in applied_by)):
            raise StagingApplyError("invalid ledger audit evidence")
        identity = accepted.get(filename)
        if identity is None or identity[1] != digest or identity[0] in seen:
            raise StagingApplyError("ledger audit does not match manifest")
        seen.add(identity[0])
        records.append(dict(zip(("file", "sha256", "applied_at", "applied_by"),
                                (filename, digest, applied_at, "[redacted]"))))
    if len(seen) != len(expected):
        raise StagingApplyError("ledger audit does not match manifest")
    return records


AUDIT_SQL = """BEGIN TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY;
SET LOCAL row_security = off;
SET LOCAL DateStyle = 'ISO, YMD';
SELECT json_build_object('database', current_database(),
  'plain_table', EXISTS (SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE n.nspname = 'public' AND c.relname = 'schema_migrations' AND c.relkind = 'r'
      AND NOT EXISTS (SELECT 1 FROM pg_inherits i WHERE i.inhparent = c.oid)),
  'rows', COALESCE(
  (SELECT json_agg(json_build_array(
     CASE WHEN length(file) <= 255 THEN file ELSE NULL END,
     CASE WHEN length(sha256) <= 64 THEN sha256 ELSE NULL END,
     CASE WHEN length(applied_at::text) <= 64 THEN applied_at::text ELSE NULL END,
     CASE WHEN length(applied_by) <= 200 THEN applied_by ELSE NULL END))
   FROM (SELECT file, sha256, applied_at, applied_by
         FROM public.schema_migrations LIMIT 4097) AS ledger), '[]'::json));
COMMIT;
"""


def run_ledger_audit(trusted_root, data_root, filename, expected_sha, expected_database, environ=None):
    source = _env(environ)
    if (expected_database != "nntunev2_staging" or not FILE_RE.fullmatch(filename)
            or not re.fullmatch(r"[0-9a-f]{64}", expected_sha)):
        raise StagingApplyError("invalid ledger audit scope")
    entries = load_entries(data_root)
    app = [entry for entry in entries if entry["target"] == "app"]
    names = [entry["file"] for entry in app]
    if names.count(filename) != 1 or app[names.index(filename)]["sha256"] != expected_sha:
        raise StagingApplyError("ledger audit manifest identity mismatch")
    prefix = app[:names.index(filename) + 1]
    trusted_app = [entry for entry in load_entries(trusted_root) if entry["target"] == "app"]
    if trusted_app[:len(prefix)] != prefix:
        raise StagingApplyError("ledger audit trusted manifest mismatch")
    for entry in prefix:
        path = Path(data_root) / "migrations" / entry["file"]
        if path.is_symlink() or not path.is_file():
            raise StagingApplyError("ledger audit migration bytes mismatch")
        with path.open("rb") as handle:
            content = handle.read(migration_history.MAX_BLOB + 1)
        if len(content) > migration_history.MAX_BLOB or hashlib.sha256(content).hexdigest() != entry["sha256"]:
            raise StagingApplyError("ledger audit migration bytes mismatch")
    for key, pattern in (("TRUSTED_REVISION", r"[0-9a-f]{40}"),
                         ("DATA_REVISION", r"[0-9a-f]{40}"),
                         ("GITHUB_RUN_ID", r"[0-9]{1,20}"),
                         ("GITHUB_RUN_ATTEMPT", r"[0-9]{1,10}"),
                         ("GITHUB_JOB", r"[A-Za-z0-9_-]{1,100}")):
        if not re.fullmatch(pattern, source.get(key, "")):
            raise StagingApplyError("invalid ledger audit provenance")
    child = evidence_child_env(source.get(SECRET_ENV, ""), expected_database)
    result = subprocess.run(
        ["psql", "--no-psqlrc", "--no-password", "--quiet", "--tuples-only",
         "--no-align", "--set", "ON_ERROR_STOP=1"],
        input=AUDIT_SQL, text=True, capture_output=True, timeout=60, env=child)
    if result.returncode != 0 or len(result.stdout) > 2_000_000:
        raise StagingApplyError("ledger audit read failed; details redacted")
    try:
        payload = migration_history.decode_json(result.stdout)
    except migration_history.HistoryError as exc:
        raise StagingApplyError("invalid ledger audit evidence") from exc
    if (not isinstance(payload, dict) or set(payload) != {"database", "plain_table", "rows"}
            or payload["database"] != expected_database or payload["plain_table"] is not True):
        raise StagingApplyError("ledger audit target mismatch")
    records = validate_ledger_audit(entries, payload["rows"], filename)
    receipt = {"kind": "staging-ledger-audit", "database": expected_database,
               "trusted_revision": source["TRUSTED_REVISION"], "data_revision": source["DATA_REVISION"],
               "run_id": source["GITHUB_RUN_ID"], "run_attempt": source["GITHUB_RUN_ATTEMPT"],
               "job": source["GITHUB_JOB"], "cutoff": filename, "rows": records,
               "observed_at_utc": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")}
    text = json.dumps(receipt, ensure_ascii=True, indent=2) + "\n"
    Path(source["AUDIT_RECEIPT"]).write_text(text)
    with open(source["GITHUB_STEP_SUMMARY"], "a") as handle:
        handle.write("### Staging ledger audit (not allocation or writer-window evidence)\n\n```json\n")
        handle.write(text + "```\n")


def run_readback(data_root, filename, expected_sha, expected_database, environ=None):
    source = _env(environ)
    if (not FILE_RE.fullmatch(filename) or not re.fullmatch(r"[0-9a-f]{64}", expected_sha)
            or expected_database != "nntunev2_staging"):
        raise StagingApplyError("invalid readback scope")
    entries = load_entries(data_root)
    matches = [entry for entry in entries if entry["file"] == filename]
    if (len(matches) != 1 or matches[0].get("target") != "app"
            or matches[0].get("sha256") != expected_sha
            or matches[0].get("renamed_from")):
        raise StagingApplyError("readback manifest identity mismatch")
    path = Path(data_root) / "migrations" / filename
    if path.is_symlink() or not path.is_file() or hashlib.sha256(path.read_bytes()).hexdigest() != expected_sha:
        raise StagingApplyError("readback migration bytes mismatch")
    child = evidence_child_env(source.get(SECRET_ENV, ""), expected_database)
    fields = verified_row_fields(read_row(child, matches[0]), matches[0])
    receipt = dict(zip(("file", "sha256", "applied_at", "applied_by"), fields))
    receipt.update({"kind": "staging-ledger-readback", "trusted_revision": source["TRUSTED_REVISION"],
                    "data_revision": source["DATA_REVISION"], "run_id": source["GITHUB_RUN_ID"],
                    "run_attempt": source["GITHUB_RUN_ATTEMPT"], "job": source["GITHUB_JOB"],
                    "observed_at_utc": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")})
    text = json.dumps(receipt, ensure_ascii=True, indent=2) + "\n"
    Path(source["READBACK_RECEIPT"]).write_text(text)
    with open(source["GITHUB_STEP_SUMMARY"], "a") as handle:
        handle.write("### New staging ledger readback (not original apply evidence)\n\n```json\n")
        handle.write(text + "```\n")


CENSUS_GUARD = (
    "0051_purge_legacy_provider_credentials.sql",
    "10c9e67b73c59efed95c2c693fd2fd1971dbf2e6",
    "ccd14876ce8ed7379c0a03ad1fb4404f12b32f0d31cb470b6b9f1817c8b0e0ca",
)
CENSUS_BINDING = None
CENSUS_SQL = r"""BEGIN TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY;
SET LOCAL row_security = off;
\getenv census_role PGUSER
SELECT current_database() = 'nntunev2_staging'
   AND session_user = :'census_role' AND current_user = :'census_role' AS census_target_ok \gset
\if :census_target_ok
SELECT (SELECT count(*) FROM public.user_cache_grants),
       (SELECT count(DISTINCT u.id) FROM public.providers AS p
        JOIN public.users AS u ON u.id = p.user_id
        WHERE NOT u.legacy_vault_established
          AND NOT EXISTS (SELECT 1 FROM public.sessions AS s WHERE s.user_id = u.id)
          AND NOT EXISTS (SELECT 1 FROM public.webauthn_credentials AS c WHERE c.user_id = u.id)),
       to_char(transaction_timestamp() AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"');
\endif
COMMIT;
"""


def run_census(filename, guard_sha, database, environ=None):
    source = _env(environ)
    if (database != "nntunev2_staging"
            or (filename, source.get("DATA_REVISION"), guard_sha) != CENSUS_GUARD):
        raise StagingApplyError("purge census scope or guard mismatch")
    for key, pattern in (("TRUSTED_REVISION", r"[0-9a-f]{40}"),
                         ("GITHUB_RUN_ID", r"[0-9]{1,20}"),
                         ("GITHUB_RUN_ATTEMPT", r"[0-9]{1,10}"),
                         ("GITHUB_JOB", r"[A-Za-z0-9_-]{1,100}")):
        if not re.fullmatch(pattern, source.get(key, "")):
            raise StagingApplyError("invalid purge census provenance")
    if CENSUS_BINDING is None:
        raise StagingApplyError("no approved staging app census binding")
    secret_env, host, port, role = CENSUS_BINDING
    if secret_env == SECRET_ENV or not source.get(secret_env):
        raise StagingApplyError("no approved staging app census binding")
    try:
        child = evidence_child_env(source[secret_env], database)
    except (StagingApplyError, ValueError):
        raise StagingApplyError("invalid purge census binding; details redacted") from None
    if (child["PGHOST"], child["PGPORT"], child["PGUSER"]) != (host, str(port), role) or not child["PGPASSWORD"]:
        raise StagingApplyError("purge census binding mismatch; details redacted")
    child["PGGSSENCMODE"] = "disable"
    child["PGOPTIONS"] += " -c idle_in_transaction_session_timeout=10000"
    result = subprocess.run(
        ["psql", "--no-psqlrc", "--no-password", "--quiet", "--tuples-only", "--no-align",
         "--field-separator", "\t", "--set", "ON_ERROR_STOP=1"],
        input=CENSUS_SQL, text=True, capture_output=True, timeout=60, env=child)
    row = re.fullmatch(r"([0-9]{1,19})\t([0-9]{1,19})\t([0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z)\n", result.stdout)
    if result.returncode != 0 or not row:
        raise StagingApplyError("purge census read failed or target not verified; details redacted")
    grants, owners, utc = row.groups()
    receipt = {"target": "app", "database": database, "guard_head": source["DATA_REVISION"],
               "guard_sha256": guard_sha, "trusted_revision": source["TRUSTED_REVISION"],
               "run_id": source["GITHUB_RUN_ID"], "run_attempt": source["GITHUB_RUN_ATTEMPT"],
               "job": source["GITHUB_JOB"], "observed_at_utc": utc,
               "user_cache_grants": int(grants), "provider_owners_without_account_evidence": int(owners)}
    text = json.dumps(receipt, indent=2) + "\n"
    Path("purge-census-receipt.json").write_text(text)
    with open(source["GITHUB_STEP_SUMMARY"], "a") as handle:
        handle.write("### Staging purge census\n\n```json\n" + text + "```\n")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("phase", choices=("apply", "evidence", "readback", "audit", "purge-census"))
    parser.add_argument("--expected-sha", default="")
    parser.add_argument("--trusted-root", default="trusted")
    parser.add_argument("--data-root", default="data")
    parser.add_argument("--file", required=True)
    parser.add_argument("--applied-by", default="")
    parser.add_argument("--mode", default="single", choices=("single", "all-pending"))
    parser.add_argument("--applied-files", default="")
    parser.add_argument("--apply-outcome", default="")
    parser.add_argument("--expect-database", required=True)
    args = parser.parse_args(argv)
    try:
        if args.phase == "apply" and args.file in ("private-trial", "programmatic-ingest"):
            apply_overlay(args)
        elif args.phase == "apply":
            apply_files(args.trusted_root, args.data_root, args.file,
                        args.applied_by, args.mode, args.expect_database, exclusive=True)
        elif args.phase == "evidence":
            run_evidence(args.data_root, args.file, args.applied_files,
                         args.apply_outcome, args.expect_database)
        elif args.phase == "readback":
            run_readback(args.data_root, args.file, args.expected_sha, args.expect_database)
        elif args.phase == "audit":
            run_ledger_audit(args.trusted_root, args.data_root, args.file,
                             args.expected_sha, args.expect_database)
        else:
            run_census(args.file, args.expected_sha, args.expect_database)
    except StagingApplyError as exc:
        print(f"migrations-staging-apply: {exc}", file=sys.stderr)
        return 1
    except Exception:
        if args.phase not in ("readback", "audit", "purge-census"):
            raise
        print("migrations-staging-apply: readback failed; details redacted", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
