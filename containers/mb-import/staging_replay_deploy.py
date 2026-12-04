#!/usr/bin/python3 -I
"""Root-owned forced SSH command for the isolated staging mirror."""

import fcntl
import hashlib
import json
import os
import re
import sqlite3
import subprocess
import tempfile
import tomllib
import urllib.parse
from contextlib import ExitStack, closing
from pathlib import Path

APPLIER_LOCKS = (Path("/var/lib/nntunev2-mb-replay/replay.lock"), Path("/var/lib/nntunev2-mb-refresh/refresh.lock"))
REPOSITORY = "https://github.com/TogetherWeOwn/nntunev2.git"
DEPLOY = Path("/var/lib/nntunev2-mb-staging")
CONFIG = Path("/etc/nntunev2/mb-replay-deploy.json")
WORK = Path("/var/lib/nntunev2-mb-replay")
CODE = Path("/opt/nntunev2/mb-replay-staging")
SERVICE = "nntunev2-mb-replay.service"
TIMER = "nntunev2-mb-replay.timer"
MIGRATION = "migrations/0064_mb_cc0_refresh_state.sql"
MIGRATION_SHA = "016fd75a3d8209117e06d5299bc8d57f89862557ba2a4244dd452c0d1124fe28"
MIRROR_HOST_SHA = "aeda05082fbd91613870e53d44b28d54cca9a07edf29735035753d7acda728ec"
CURSOR_SHA = "ecca282b8b4acc7ec1bfdb94afca694b9d4509e4f51b7a89a12bdb5032edeea1"
CHECKPOINT = "public.mb_cc0_refresh_state"
BASELINE = "190836|31|5451e4cafee47272e75801f386a8ffd36c7b08e8ee96ab357cf3689862aedc29"
BASELINE_FILE_SHA = "9fe759d0baab8db4ca1d3a50770d043720f258ee765f624dbfa3fc9aa85ac546"
ENV = {"PATH": "/usr/bin:/bin", "LC_ALL": "C", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null"}
MODULES = ("check_feed_access.py", "compact_replay.py", "etl.py", "live_alert.py", "live_feed.py", "live_job.py",
           "live_projection.py", "live_replay.py", "live_source.py", "refresh.py", "stream_extract.py")
TABLES = ("artist", "release_group", "release", "recording", "track", "url", "artist_url",
          "recording_url", "recording_music_video", "recording_isrc")
CURSORS = """pg_catalog.encode(pg_catalog.sha256(pg_catalog.convert_to((
    SELECT string_agg(concat_ws('|',table_name,dump_id,lines_done), E'\n' ORDER BY table_name COLLATE "C")
    FROM public.mb_import_cursor), 'UTF8')), 'hex')"""
# Digest of the public.mb_* schema (columns, constraints, indexes, triggers) after each mirror migration,
# taken with search_path=pg_catalog after applying the exact manifest files in order to an empty PostgreSQL 18 database.
MIRROR_SCHEMA = {
    "0064_mb_cc0_refresh_state.sql": "01c4e5389b2a8f7a3c06e3d72e45a4e8e65818b8861f720574b123182b440df9",
    "0065_mb_mirror_slim.sql": "c0e8c4fe4c13a9fe1f0255d93fcd115cd7a879906d3503844def8132b285a93d",
    "0070_mb_recording_credits.sql": "1c02beb2effc873918a7e3c8f1990371f9535244febc32046f61d2df0a91139e",
    "0071_mb_url_link_indexes.sql": "5ff6121589ef433b879e4a7555820a4d5ac623b7c01452917ebd1a2e9b8e19a8",
}
DISK_CAP = 50 * 1024 ** 3
RUNNER = (".github/scripts/apply_migration.py", ".github/scripts/migration_history.py", "migrations/manifest.toml")
APPROVALS = "containers/mb-import/mirror-approvals.json"
SELF = "containers/mb-import/staging_replay_deploy.py"
MIRROR_MODES = ("mirror-plan", "mirror-record", "mirror-apply")
COMPACT_WRITES = ("compact-activate", "compact-resume", "compact-retire", "compact-undo")
COMPACT_MODES = ("compact-pause", "compact-build", "compact-status", *COMPACT_WRITES)
COMPACT_STATE = "mb_pruned.mb_cc0_refresh_state"
COMPACT_MARKER = "mb_pruned.mb_cutover_active"
COMPACT_ARTIFACT = "mb_pruned.mb_build_artifact"
COMPACT_SQL = ("prune-mirror.sql", "compact-delta.sql")
# Serialize catalogue layout changes with ci/production-mb-reader.mjs.
COMPACT_GRANT_LOCK = "SELECT pg_advisory_xact_lock(392204, 164);"
# 70% of the included 10 GiB tier, less a 1 GiB WAL reserve and observed non-database use.
COMPACT_RELATION_CAP = 5_589_530_303
RETIRED_RELATIONS = (
    "recording_artist", "recording_redirect", "artist_redirect", *TABLES, "cc0_refresh_state",
)
MB = "c.relnamespace='public'::regnamespace AND left(c.relname,3)='mb_'"
SCHEMA = f"""pg_catalog.encode(pg_catalog.sha256(pg_catalog.convert_to((
    SELECT string_agg(line, E'\n' ORDER BY line COLLATE "C") FROM (
    SELECT concat_ws('|','col',c.relname,a.attnum,a.attname,pg_catalog.format_type(a.atttypid,a.atttypmod),
        a.attnotnull,pg_catalog.pg_get_expr(d.adbin,d.adrelid)) line
    FROM pg_catalog.pg_class c JOIN pg_catalog.pg_attribute a ON a.attrelid=c.oid AND a.attnum>0 AND NOT a.attisdropped
    LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid=c.oid AND d.adnum=a.attnum WHERE {MB} AND c.relkind IN ('r','p')
    UNION ALL SELECT concat_ws('|','con',c.relname,o.conname,pg_catalog.pg_get_constraintdef(o.oid))
    FROM pg_catalog.pg_constraint o JOIN pg_catalog.pg_class c ON c.oid=o.conrelid WHERE {MB}
    UNION ALL SELECT concat_ws('|','idx',c.relname,pg_catalog.pg_get_indexdef(x.indexrelid))
    FROM pg_catalog.pg_index x JOIN pg_catalog.pg_class c ON c.oid=x.indrelid WHERE {MB}
    UNION ALL SELECT concat_ws('|','trg',c.relname,pg_catalog.pg_get_triggerdef(t.oid))
    FROM pg_catalog.pg_trigger t JOIN pg_catalog.pg_class c ON c.oid=t.tgrelid WHERE {MB} AND NOT t.tgisinternal
    ) lines), 'UTF8')), 'hex')"""


class Refused(Exception):
    pass


class FirstCycleRunning(Refused):
    """The first catch-up outlived the wait; it keeps running under the unit's own start timeout."""


def require(condition, reason):
    if not condition:
        raise Refused(reason)


def command(*args, env=ENV, data=None, timeout=30, cwd=None):
    result = subprocess.run(args, input=data, capture_output=True, env=env, timeout=timeout, cwd=cwd)
    if result.returncode:
        raise Refused(f"{Path(args[0]).name}_failed")
    return result.stdout


def parse(request):
    parts = request.split()
    require(len(parts) in (2, 3) and parts[0] in ("plan", "apply", "rollback", *MIRROR_MODES, *COMPACT_MODES),
            "invalid_request")
    mode, ref, *proof = parts
    require(re.fullmatch(r"[a-f0-9]{40}", ref), "invalid_ref")
    require((mode in ("apply", "mirror-record", "mirror-apply", *COMPACT_WRITES)) == bool(proof),
            "incorrect_plan_argument")
    if proof:
        require(re.fullmatch(r"[a-f0-9]{64}", proof[0]), "invalid_plan_digest")
    return mode, ref, proof[0] if proof else None


def revision(ref):
    git = ("git", "-C", str(DEPLOY), "-c", "core.hooksPath=/dev/null")
    command(*git, "fetch", "--depth=1", "--no-tags", REPOSITORY, "+refs/heads/main:refs/remotes/staging/main")
    require(command(*git, "rev-parse", "refs/remotes/staging/main").decode().strip() == ref, "ref_is_not_main")
    return lambda path: command(*git, "show", f"{ref}:{path}")


def connection(config, role):
    host = config["host"]
    require(re.fullmatch(r"[a-z0-9.-]+\.psdb\.cloud", host) and
            hashlib.sha256(host.encode()).hexdigest() == MIRROR_HOST_SHA, "unexpected_mirror_endpoint")
    user, password = (config[role][key] for key in ("user", "password"))
    require(bool(user and password) and all(c not in user + password for c in "\r\n\0"), "invalid_custody")
    return {**ENV, "PGHOST": host, "PGPORT": "5432", "PGDATABASE": "postgres",
            "PGUSER": user, "PGPASSWORD": password, "PGSSLMODE": "verify-full",
            "PGSSLROOTCERT": "/etc/ssl/certs/ca-certificates.crt", "PGCONNECT_TIMEOUT": "8",
            "PGGSSENCMODE": "disable"}


def sql(env, statement, *, variables=()):
    return command("psql", "-XAtqw", "-v", "ON_ERROR_STOP=1", *variables, env=env,
                   data=statement.encode()).decode().strip()


def mirror_state(env):
    result = sql(env, f"""BEGIN READ ONLY; SET LOCAL statement_timeout='5s';
        SELECT current_database(), {CURSORS}, to_regclass('{CHECKPOINT}') IS NOT NULL;
        ROLLBACK;""")
    require(result in (f"postgres|{CURSOR_SHA}|f", f"postgres|{CURSOR_SHA}|t"), "unexpected_mirror_database")
    if result.endswith("|f"):
        return "absent"
    return sql(env, f"""BEGIN READ ONLY; SET LOCAL statement_timeout='5s';
        SELECT sequence,schema_sequence,snapshot_sha256 FROM {CHECKPOINT} WHERE singleton;
        ROLLBACK;""")


def source_state(remote):
    file = WORK / "source.sqlite"
    if remote == "absent":
        with file.open("rb") as source:
            require(hashlib.file_digest(source, "sha256").hexdigest() == BASELINE_FILE_SHA, "baseline_digest_mismatch")
    with closing(sqlite3.connect(f"{file.as_uri()}?mode=ro", uri=True)) as db:
        db.execute("PRAGMA trusted_schema=OFF")
        seq, digest, outbox = db.execute("SELECT seq,digest,length(sql) FROM state").fetchone()
    local = f"{seq}|31|{digest}"
    if local != remote:
        next_packet = remote.split("|")
        require((remote == "absent" and local == BASELINE) or
                (len(next_packet) == 3 and next_packet[1] == "31" and seq == int(next_packet[0]) + 1 and outbox),
                "source_checkpoint_diverged")
    return local


def runtime_role(env, migrator, check_grants=False):
    privileges = "true"
    if check_grants:
        names = ",".join(f"'public.mb_{name}'" for name in TABLES)
        privileges = f"""(SELECT bool_and(has_table_privilege(name, privilege))
            FROM unnest(ARRAY[{names}]) name CROSS JOIN unnest(ARRAY['SELECT','INSERT','UPDATE','DELETE']) privilege)"""
    result = sql(env, f"""BEGIN READ ONLY; SET LOCAL statement_timeout='5s';
        SELECT current_user,
            has_database_privilege(current_database(),'TEMP') AND
            has_schema_privilege('public','USAGE') AND
            NOT has_database_privilege(current_database(),'CREATE') AND
            NOT has_schema_privilege('public','CREATE') AND
            NOT pg_has_role(current_user, :'migrator', 'MEMBER') AND
            NOT (SELECT rolsuper OR rolcreaterole OR rolcreatedb OR rolbypassrls OR rolreplication
                 FROM pg_catalog.pg_roles WHERE rolname=current_user) AND
            NOT EXISTS (SELECT FROM pg_catalog.pg_class WHERE relnamespace='public'::regnamespace
                        AND left(relname,3)='mb_'
                        AND relowner=(SELECT oid FROM pg_catalog.pg_roles WHERE rolname=current_user))
            AND {privileges};
        ROLLBACK;""", variables=("-v", f"migrator={migrator}"))
    role, _, ready = result.partition("|")
    require(role and ready == "t", "replay_role_not_scoped")
    return role


def migrate(env, remote, role, read):
    migration = read(MIGRATION)
    require(hashlib.sha256(migration).hexdigest() == MIGRATION_SHA, "unexpected_migration")
    create = migration.decode() if remote == "absent" else ""
    seed = f"""INSERT INTO {CHECKPOINT} VALUES
        (true,190836,31,'2026-11-28T00:22:06.607977Z','{BASELINE.split('|')[2]}');""" if create else ""
    tables = ",".join(f"public.mb_{name}" for name in TABLES)
    sql(env, f"""BEGIN; SET LOCAL lock_timeout='10s'; SET LOCAL statement_timeout='15s';
        LOCK TABLE public.mb_import_cursor IN SHARE MODE;
        DO $$ BEGIN IF current_database() <> 'postgres' OR ({CURSORS}) IS DISTINCT FROM '{CURSOR_SHA}'
            THEN RAISE EXCEPTION 'unexpected staging mirror'; END IF; END $$;
        {create}
        {seed}
        GRANT SELECT, INSERT, UPDATE, DELETE ON {tables} TO :"replay_role";
        GRANT SELECT, UPDATE ON {CHECKPOINT} TO :"replay_role";
        COMMIT;""", variables=("-v", f"replay_role={role}"))


def publish(path, content, mode=0o644):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as target:
        temporary = Path(target.name)
        try:
            target.write(content)
            target.flush()
            os.fchmod(target.fileno(), mode)
            os.fsync(target.fileno())
            temporary.replace(path)
        finally:
            temporary.unlink(missing_ok=True)


def stop():
    if (Path("/etc/systemd/system") / TIMER).exists():
        command("systemctl", "disable", "--now", TIMER)
    if (Path("/etc/systemd/system") / SERVICE).exists():
        command("systemctl", "stop", SERVICE)


def unit_off(unit):
    output = command("systemctl", "show", "--property=ActiveState,UnitFileState,Job", unit).decode().splitlines()
    inactive = {"ActiveState=inactive", "ActiveState=failed"}.intersection(output)
    enabled = {"UnitFileState=enabled", "UnitFileState=enabled-runtime"}.intersection(output)
    # A start job queued behind its ordering dependencies leaves the unit inactive.
    return bool(inactive) and not enabled and "Job=" in output


def check_credentials():
    for path in ("/home/ubuntu/secure-drop/metabrainz.env", "/etc/nntunev2/mb-replay-alert.url",
                 "/etc/nntunev2/musicbrainz-signing.gpg"):
        require(Path(path).is_file(), "missing_host_credential")


def install(read, runtime, *, compact=False, start=True):
    CODE.mkdir(mode=0o755, parents=True, exist_ok=True)
    for name in MODULES:
        publish(CODE / name, read(f"containers/mb-import/{name}"), 0o755 if name == "live_alert.py" else 0o644)
    for name in (SERVICE, TIMER):
        unit = read(f"containers/mb-import/{name}").replace(b"/opt/nntunev2/mb-import/", str(CODE).encode() + b"/")
        publish(Path("/etc/systemd/system") / name, unit)
    def quoted(value):
        return '"' + value.replace("\\", "\\\\").replace('"', '\\"') + '"'
    env_file = "".join(f"{key}={quoted(value)}\n" for key, value in runtime.items() if key.startswith("PG"))
    if compact:
        env_file += "MB_MIRROR_LAYOUT=compact\n"
    publish(Path("/etc/nntunev2/mb-replay.env"), env_file.encode(), 0o600)
    command("systemctl", "daemon-reload")
    if not start:
        return
    try:
        command("systemctl", "start", SERVICE, timeout=1900)
    except subprocess.TimeoutExpired:
        # Stopping now could interrupt a SQLite write and leave a hot journal that the
        # read-only plan cannot open. The timer is still disabled, so let the cycle finish.
        raise FirstCycleRunning("first_cycle_still_running") from None


def mirror_entries(read):
    entries = [(entry["file"], entry["sha256"]) for entry in
               tomllib.loads(read("migrations/manifest.toml").decode())["migration"] if entry["target"] == "mirror"]
    for file, digest in entries:
        require(hashlib.sha256(read(f"migrations/{file}")).hexdigest() == digest, "manifest_mismatch")
    return entries


def mirror_plan(env, entries):
    """Read-only: map the live schema and receipts onto the manifest's mirror entries."""
    # A fixed search_path keeps deparsed names (public.gin_trgm_ops) independent of the role's default.
    exists, seeded, schema, size, largest = sql(env, f"""BEGIN READ ONLY; SET LOCAL statement_timeout='15s';
        SET LOCAL search_path = pg_catalog;
        SELECT to_regclass('public.schema_migrations') IS NOT NULL,
            (SELECT count(*) FROM public.mb_import_state WHERE id = 1), {SCHEMA},
            pg_catalog.pg_database_size(current_database()),
            (SELECT max(pg_catalog.pg_total_relation_size(c.oid)) FROM pg_catalog.pg_class c
             WHERE {MB} AND c.relkind='r');
        ROLLBACK;""").split("|")
    rows = sql(env, """BEGIN READ ONLY; SET LOCAL statement_timeout='5s';
        SELECT file || ' ' || sha256 FROM public.schema_migrations ORDER BY file COLLATE "C";
        ROLLBACK;""") if exists == "t" else ""
    recorded = [tuple(row.split(" ")) for row in rows.splitlines()]
    files = [file for file, _ in entries]
    state = next((file for file in files[max(len(recorded) - 1, 0):] if MIRROR_SCHEMA.get(file) == schema), None)
    require(state in files, "unexpected_mirror_schema")
    # 0001 also seeds the import singleton; a schema-only match must not certify it.
    require(seeded == "1", "import_state_singleton_missing")
    done = files.index(state) + 1
    require(recorded == entries[:len(recorded)] and len(recorded) <= done, "ledger_does_not_match_schema")
    require(all(file in MIRROR_SCHEMA for file in files[done:]), "unpinned_mirror_migration")
    require(int(size) + int(largest) <= DISK_CAP, "insufficient_disk_headroom")
    return {"schema": state, "recorded": recorded, "record": entries[len(recorded):done],
            "apply": entries[done:], "database_bytes": int(size), "largest_table_bytes": int(largest)}


def apply_migration(read, ref, env, file, record_only):
    """Run the tracked runner from the exact revision; it refuses gaps, drift and conflicting receipts."""
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        for path in (*RUNNER, f"migrations/{file}"):
            (root / path).parent.mkdir(parents=True, exist_ok=True)
            (root / path).write_bytes(read(path))
        user, password = (urllib.parse.quote(env[key], safe="") for key in ("PGUSER", "PGPASSWORD"))
        url = f"postgresql://{user}:{password}@{env['PGHOST']}:5432/postgres?sslmode=verify-full"
        args = ["python3", "-E", "-s", "-B", ".github/scripts/apply_migration.py", "--file", f"migrations/{file}",
                "--applied-by", f"mb-mirror-migrate {ref}", "--expect-database", "postgres"]
        result = subprocess.run(args + (["--record-only"] if record_only else []), capture_output=True, text=True,
                                env={**ENV, "DATABASE_URL": url}, cwd=root, timeout=300)
        print((result.stdout + result.stderr).strip())
        require(result.returncode == 0, f"runner_refused_{file}")


def quiet(migrator, remote):
    for unit in (SERVICE, TIMER, "nntunev2-mb-refresh.service", "nntunev2-mb-refresh.timer"):
        require(unit_off(unit), "competing_service_active")
    require(remote is None or mirror_state(migrator) == remote, "replay_checkpoint_moved")


def approved(read, mode, digest, planned_ref):
    """The release approval for this exact plan and candidate SHA merges to main through a reviewed PR."""
    def unique(pairs):
        keys = [key for key, _ in pairs]
        require(len(keys) == len(set(keys)), "invalid_approvals")
        return dict(pairs)
    document = json.loads(read(APPROVALS), object_pairs_hook=unique)
    require(isinstance(document, dict) and set(document) == {"approvals"} and
            isinstance(document["approvals"], list), "invalid_approvals")
    fields = {"mode", "plan", "ref", "verdict", "model", "reference"}
    for item in document["approvals"]:
        require(isinstance(item, dict) and set(item) == fields and all(isinstance(v, str) for v in item.values())
                and item["mode"] in MIRROR_MODES[1:] and re.fullmatch(r"[a-f0-9]{64}", item["plan"])
                and re.fullmatch(r"[a-f0-9]{40}", item["ref"]) and item["verdict"] == "approve"
                and item["model"].strip() and item["reference"].strip(), "invalid_approvals")
    return any(item["mode"] == mode and item["plan"] == digest and item["ref"] == planned_ref
               for item in document["approvals"])


def applier_locks():
    """Hold the appliers' own host locks, so neither can start until the step ends."""
    stack = ExitStack()
    for path, unit in zip(APPLIER_LOCKS, (SERVICE, "nntunev2-mb-refresh.service")):
        if not path.parent.is_dir():
            # Without its state directory a job can only start if its unit is installed.
            state = command("systemctl", "show", "--property=LoadState", unit).decode().strip()
            require(state == "LoadState=not-found", "applier_lock_unavailable")
        else:
            handle = stack.enter_context(path.open("a"))
            # A lock created here must stay usable by the applier that owns the state directory.
            os.fchown(handle.fileno(), path.parent.stat().st_uid, path.parent.stat().st_gid)
            try:
                fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                stack.close()
                raise Refused("applier_running") from None
    return stack


def mirror(mode, ref, proof, read, migrator):
    # The installed command must be the reviewed one at this SHA; its bytes join the plan digest.
    require(Path(__file__).read_bytes() == read(SELF),
            "installed_command_differs_from_main")
    receipt = DEPLOY / "mirror-plan.json"
    issued = {"nonce": os.urandom(16).hex(), "ref": ref}
    if mode != "mirror-plan":
        # Each issuance is unique and consumed by the first write attempt, so any refusal needs a new approval.
        require(receipt.is_file(), "stale_plan")
        issued = json.loads(receipt.read_text())
        require(proof == issued["plan"], "stale_plan")
        receipt.unlink()
    with applier_locks():
        locked_mirror(mode, ref, read, migrator, issued, receipt)


def locked_mirror(mode, ref, read, migrator, issued, receipt):
    entries = mirror_entries(read)
    quiet(migrator, None)
    remote = mirror_state(migrator)
    owner = sql(migrator, "SELECT current_user;")
    plan = mirror_plan(migrator, entries)
    sizes = ("database_bytes", "largest_table_bytes")
    state = {key: value for key, value in plan.items() if key not in sizes}
    # Bound to the code that writes, not the SHA, so an approval can merge before the write.
    code = [hashlib.sha256(read(path)).hexdigest() for path in (*RUNNER, SELF)]
    branch = [migrator["PGHOST"], migrator["PGUSER"]]
    digest = hashlib.sha256(json.dumps(
        ["mirror", issued["nonce"], issued["ref"], branch, code, entries, state, remote, owner]).encode()).hexdigest()
    if mode == "mirror-plan":
        publish(receipt, json.dumps({**issued, "plan": digest}).encode(), 0o600)
        print(json.dumps({"plan": digest, "ref": ref, **plan}))
        return
    require(digest == issued["plan"], "stale_plan")
    require(approved(read, mode, digest, issued["ref"]), "plan_not_approved_on_main")
    step = plan["record"] if mode == "mirror-record" else plan["apply"]
    require(bool(step) and not (mode == "mirror-apply" and plan["record"]), "nothing_to_do_in_this_step")
    for file, sha in step:
        quiet(migrator, remote)
        apply_migration(read, ref, migrator, file, mode == "mirror-record")
        after = mirror_plan(migrator, entries)
        require(after["schema"] == (plan["schema"] if mode == "mirror-record" else file) and
                after["recorded"][-1:] == [(file, sha)], "readback_mismatch")
    # An applier started mid-step breaks the backup and replay-state pairing; never report success.
    quiet(migrator, remote)
    print(json.dumps({"applied": [file for file, _ in step], **after}))


def compact_status(migrator):
    identity = sql(migrator, f"BEGIN READ ONLY; SELECT current_database(), {CURSORS}; ROLLBACK;")
    require(identity == f"postgres|{CURSOR_SHA}", "unexpected_mirror_database")
    active, original, candidate = sql(migrator, f"""BEGIN READ ONLY;
        SELECT to_regclass('{COMPACT_MARKER}') IS NOT NULL,
               to_regclass('{CHECKPOINT}') IS NOT NULL, to_regclass('{COMPACT_STATE}') IS NOT NULL;
        ROLLBACK;""").split("|")

    def checkpoint(present, relation):
        if present == "f":
            return None
        seq = sql(migrator, f"""BEGIN READ ONLY; SET LOCAL statement_timeout='5s';
            SELECT sequence,schema_sequence,snapshot_sha256 FROM {relation} WHERE singleton;
            ROLLBACK;""")
        require(re.fullmatch(r"[1-9][0-9]*\|31\|[a-f0-9]{64}", seq), "invalid_compact_checkpoint")
        return seq

    return active == "t", checkpoint(original, CHECKPOINT), checkpoint(candidate, COMPACT_STATE)


def compact_receipt(ref, active, original, candidate, migrator):
    return hashlib.sha256(json.dumps(
        [ref, active, original, candidate, migrator["PGHOST"], migrator["PGUSER"]]).encode()).hexdigest()


def compact_sql(migrator, source, checkpoint, artifact):
    command("psql", "-XAtqw", "-v", "ON_ERROR_STOP=1",
            "-v", f"compact_expected_checkpoint={checkpoint}", "-v", f"compact_build_sha={artifact}",
            env=migrator, data=source, timeout=4500)


def activate_compact(migrator, role):
    catalogue = ",".join(f"'mb_{name}'" for name in TABLES)
    delta = ",".join(f"mb_pruned.delta_{name}" for name in TABLES)
    sql(migrator, f"""BEGIN; SET LOCAL lock_timeout='5s'; SET LOCAL search_path=pg_catalog;
        {COMPACT_GRANT_LOCK}
        SELECT set_config('nntune.compact_replay_role', :'runtime', true);
        REVOKE ALL ON ALL TABLES IN SCHEMA mb_pruned FROM PUBLIC;
        DO $grants$
        DECLARE reader name; granted boolean := false;
        BEGIN
            FOR reader IN
                SELECT r.rolname
                FROM pg_class c CROSS JOIN LATERAL aclexplode(c.relacl) acl
                JOIN pg_roles r ON r.oid=acl.grantee
                WHERE c.relnamespace='public'::regnamespace AND c.relname IN ({catalogue})
                  AND r.rolname NOT IN (current_user, current_setting('nntune.compact_replay_role'))
                GROUP BY r.rolname
                HAVING count(DISTINCT c.relname) FILTER (WHERE acl.privilege_type='SELECT')={len(TABLES)}
                   AND bool_and(acl.privilege_type='SELECT' AND NOT acl.is_grantable)
            LOOP
                EXECUTE format('GRANT USAGE ON SCHEMA mb_pruned TO %I', reader);
                EXECUTE format('GRANT SELECT ON ALL TABLES IN SCHEMA mb_pruned TO %I', reader);
                EXECUTE format('REVOKE ALL ON {COMPACT_ARTIFACT}, {COMPACT_STATE} FROM %I', reader);
                granted := true;
            END LOOP;
            IF NOT granted THEN RAISE EXCEPTION 'compact catalogue reader missing'; END IF;
        END
        $grants$;
        GRANT USAGE ON SCHEMA mb_pruned TO :"runtime";
        GRANT SELECT ON ALL TABLES IN SCHEMA mb_pruned TO :"runtime";
        REVOKE ALL ON {COMPACT_ARTIFACT} FROM :"runtime";
        GRANT INSERT, UPDATE, DELETE ON {delta} TO :"runtime";
        GRANT UPDATE ON {COMPACT_STATE} TO :"runtime";
        CREATE TABLE {COMPACT_MARKER} (singleton boolean PRIMARY KEY CHECK (singleton));
        COMMIT;""", variables=("-v", f"runtime={role}"))


def compact_artifact(migrator, digest):
    require(sql(migrator, f"SELECT sha FROM {COMPACT_ARTIFACT};") == digest, "compact_build_artifact_mismatch")
    return sql(migrator, "SELECT to_regclass('mb_pruned.delta_recording') IS NOT NULL;") == "t"


def retire_row_layout(migrator):
    names = ", ".join(f"public.mb_{name}" for name in RETIRED_RELATIONS)
    sql(migrator, f"""BEGIN; SET LOCAL lock_timeout='5s'; {COMPACT_GRANT_LOCK}
        DROP TABLE {names}; COMMIT;""")


def undo_compact(migrator):
    sql(migrator, f"""BEGIN; SET LOCAL lock_timeout='5s'; SET LOCAL search_path=pg_catalog;
        {COMPACT_GRANT_LOCK}
        DROP TABLE {COMPACT_MARKER};
        DO $grants$
        DECLARE reader name;
        BEGIN
            FOR reader IN SELECT r.rolname FROM pg_namespace n
                CROSS JOIN LATERAL aclexplode(n.nspacl) acl JOIN pg_roles r ON r.oid=acl.grantee
                WHERE n.nspname='mb_pruned' AND r.oid <> n.nspowner AND acl.privilege_type='USAGE'
            LOOP
                EXECUTE format('REVOKE USAGE ON SCHEMA mb_pruned FROM %I', reader);
            END LOOP;
        END
        $grants$;
        COMMIT;""")


def compact(mode, ref, proof, read, migrator, runtime):
    require(Path(__file__).read_bytes() == read(SELF), "installed_command_differs_from_main")
    if mode == "compact-pause":
        command("systemctl", "disable", "--now", TIMER)
        quiet(migrator, None)
        print("replay timer disabled and appliers idle")
        return

    scripts = [read(f"containers/mb-import/{name}") for name in COMPACT_SQL]
    digest = hashlib.sha256(b"\0".join(scripts)).hexdigest()

    def status():
        active, original, candidate = compact_status(migrator)
        receipt = compact_receipt(ref, active, original, candidate, migrator)
        size = sql(migrator, """SELECT coalesce(sum(pg_total_relation_size(c.oid)),0)
            FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
            WHERE n.nspname='mb_pruned' AND c.relkind='r';""")
        print(json.dumps({"active": active, "row_sequence": original.split("|")[0] if original else None,
                          "compact_sequence": candidate.split("|")[0] if candidate else None,
                          "compact_bytes": int(size), "plan": receipt, "ref": ref}))
        return active, original, candidate, receipt, int(size)

    if mode == "compact-status":
        status()
        return
    with applier_locks():
        quiet(migrator, None)
        active, original, candidate, receipt, size = status()
        if mode == "compact-build":
            require(not active and original and source_state(original) == original, "compact_source_moved")
            require(candidate in (None, original), "compact_snapshot_checkpoint_moved")
            sql(migrator, "CREATE EXTENSION IF NOT EXISTS roaringbitmap WITH SCHEMA public;")
            if candidate is None:
                compact_sql(migrator, scripts[0], original, digest)
            if not compact_artifact(migrator, digest):
                compact_sql(migrator, scripts[1], original, digest)
            require(compact_status(migrator) == (False, original, original), "compact_build_readback_mismatch")
            status()
            return
        require(proof == receipt, "stale_compact_plan")
        if mode == "compact-activate":
            require(original and candidate == original and source_state(original) == original,
                    "compact_cutover_checkpoint_moved")
            require(size < COMPACT_RELATION_CAP and compact_artifact(migrator, digest), "compact_candidate_not_ready")
            check_credentials()
            role = runtime_role(runtime, sql(migrator, "SELECT current_user;"))
            # A failed install must leave readers on the old layout and both appliers paused.
            install(read, runtime, compact=True, start=False)
            if not active:
                activate_compact(migrator, role)
            require(compact_status(migrator) == (True, original, candidate), "compact_activation_readback_mismatch")
        elif mode == "compact-retire":
            require(active and candidate and source_state(candidate) == candidate,
                    "compact_retire_checkpoint_moved")
            require(size < COMPACT_RELATION_CAP, "compact_candidate_exceeds_disk_budget")
            if original:
                require(int(candidate.split("|")[0]) > int(original.split("|")[0]), "compact_replay_has_not_advanced")
                retire_row_layout(migrator)
            require(compact_status(migrator) == (True, None, candidate), "compact_retire_readback_mismatch")
        elif mode == "compact-undo":
            require(original and source_state(original) == original,
                    "compact_undo_needs_restored_source")
            install(read, runtime, start=False)
            if active:
                undo_compact(migrator)
            require(compact_status(migrator) == (False, original, candidate), "compact_undo_readback_mismatch")
        else:
            checkpoint = candidate if active else original
            require(mode == "compact-resume" and checkpoint,
                    "compact_resume_checkpoint_moved")
            source_state(checkpoint)  # A pending outbox is validated and retried by replay itself.
            check_credentials()
            install(read, runtime, compact=active, start=False)
    # A persistent timer may start replay immediately, so release its lock first.
    if mode == "compact-resume":
        command("systemctl", "enable", "--now", TIMER)
        print("replay timer enabled")
        return
    status()


def run(request):
    mode, ref, proof = parse(request)
    with (DEPLOY / "deploy.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if mode == "rollback":
            stop()
            print("staging timer disabled; checkpoints preserved")
            return
        read = revision(ref)
        stat = CONFIG.lstat()
        require(stat.st_uid == 0 and stat.st_mode & 0o777 == 0o600 and not CONFIG.is_symlink(), "invalid_custody")
        config = json.loads(CONFIG.read_bytes())
        migrator, runtime = (connection(config, role) for role in ("migrator", "replay"))
        require(migrator["PGUSER"] != runtime["PGUSER"], "shared_database_identity")
        if mode in MIRROR_MODES:
            mirror(mode, ref, proof, read, migrator)
            return
        if mode in COMPACT_MODES:
            compact(mode, ref, proof, read, migrator, runtime)
            return
        for unit in (SERVICE, TIMER, "nntunev2-mb-refresh.service", "nntunev2-mb-refresh.timer"):
            require(unit_off(unit), "competing_service_active")
        check_credentials()
        remote = mirror_state(migrator)
        local = source_state(remote)
        owner = sql(migrator, "SELECT current_user;")
        role = runtime_role(runtime, owner)
        plan = hashlib.sha256(json.dumps([ref, remote, local, owner, role]).encode()).hexdigest()
        receipt = DEPLOY / "plan.sha256"
        if mode == "plan":
            publish(receipt, plan.encode(), 0o600)
            print(f"staging mirror 0064 and timer plan {plan}")
            return
        require(proof == plan == receipt.read_text(), "stale_plan")
        migrate(migrator, remote, role, read)
        require(runtime_role(runtime, owner, check_grants=True) == role, "replay_role_changed")
        try:
            install(read, runtime)
            caught_up = mirror_state(migrator)
            require(int(caught_up.split("|")[0]) > 190836 and source_state(caught_up) == caught_up,
                    "first_cycle_not_committed")
            command("systemctl", "enable", "--now", TIMER)
        except FirstCycleRunning:
            raise
        except Exception:
            stop()
            raise
        print(f"staging timer enabled after first cycle at {caught_up.split('|')[0]}")


if __name__ == "__main__":
    try:
        run(os.environ.get("SSH_ORIGINAL_COMMAND", ""))
    except Exception as error:
        print(f"staging mirror refused: {error if isinstance(error, Refused) else 'host_operation_failed'}")
        raise SystemExit(1) from None
