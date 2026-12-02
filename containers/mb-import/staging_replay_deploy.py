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
from contextlib import closing
from pathlib import Path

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
MODULES = ("check_feed_access.py", "etl.py", "live_alert.py", "live_feed.py", "live_job.py",
           "live_projection.py", "live_replay.py", "live_source.py", "refresh.py", "stream_extract.py")
TABLES = ("artist", "release_group", "release", "recording", "track", "url", "artist_url",
          "recording_url", "recording_music_video", "recording_isrc")
CURSORS = """pg_catalog.encode(pg_catalog.sha256(pg_catalog.convert_to((
    SELECT string_agg(concat_ws('|',table_name,dump_id,lines_done), E'\n' ORDER BY table_name COLLATE "C")
    FROM public.mb_import_cursor), 'UTF8')), 'hex')"""


class Refused(Exception):
    pass


def require(condition, reason):
    if not condition:
        raise Refused(reason)


def command(*args, env=ENV, data=None, timeout=30):
    result = subprocess.run(args, input=data, capture_output=True, env=env, timeout=timeout)
    if result.returncode:
        raise Refused(f"{Path(args[0]).name}_failed")
    return result.stdout


def parse(request):
    parts = request.split()
    require(len(parts) in (2, 3) and parts[0] in ("plan", "apply", "rollback"), "invalid_request")
    mode, ref, *proof = parts
    require(re.fullmatch(r"[a-f0-9]{40}", ref), "invalid_ref")
    require((mode == "apply") == bool(proof), "incorrect_plan_argument")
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
    output = command("systemctl", "show", "--property=ActiveState,UnitFileState", unit).decode().splitlines()
    inactive = {"ActiveState=inactive", "ActiveState=failed"}.intersection(output)
    enabled = {"UnitFileState=enabled", "UnitFileState=enabled-runtime"}.intersection(output)
    return bool(inactive) and not enabled


def check_credentials():
    for path in ("/home/ubuntu/secure-drop/metabrainz.env", "/etc/nntunev2/mb-replay-alert.url",
                 "/etc/nntunev2/musicbrainz-signing.gpg"):
        require(Path(path).is_file(), "missing_host_credential")


def install(read, runtime):
    CODE.mkdir(mode=0o755, parents=True, exist_ok=True)
    for name in MODULES:
        publish(CODE / name, read(f"containers/mb-import/{name}"), 0o755 if name == "live_alert.py" else 0o644)
    for name in (SERVICE, TIMER):
        unit = read(f"containers/mb-import/{name}").replace(b"/opt/nntunev2/mb-import/", str(CODE).encode() + b"/")
        publish(Path("/etc/systemd/system") / name, unit)
    def quoted(value):
        return '"' + value.replace("\\", "\\\\").replace('"', '\\"') + '"'
    env_file = "".join(f"{key}={quoted(value)}\n" for key, value in runtime.items() if key.startswith("PG"))
    publish(Path("/etc/nntunev2/mb-replay.env"), env_file.encode(), 0o600)
    command("systemctl", "daemon-reload")
    command("systemctl", "start", SERVICE, timeout=1900)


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
