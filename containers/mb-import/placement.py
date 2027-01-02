"""Writer half of the publication protocol. The app coordinator owns the durable gate."""

import os
import re
import select
import subprocess
import sys
import time
import uuid
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path

# Installed beside this file. A checkout keeps it with the other scripts.
sys.path.append(str(Path(__file__).resolve().parent.parent.parent / ".github" / "scripts"))
from json_boundary import (
    JsonObject,
    decode_json,
    expect_list,
    expect_object,
    object_keys,
    optional_value,
    require_list,
    require_object,
)


GATE = "public.nntune_placement_gate_v1"
CLAIMS = "public.nntune_placement_claims_v1"
STATUS = "public.nntune_placement_ready_v2"
RECEIPTS = "public.nntune_publication_receipts_v1"
DISCONNECT = "public.nntune_placement_disconnect_v2"
# Serialize drain attempts, including retries of the same operation. Never
# hold the admission row while an application transaction is finishing.
DRAIN_LOCK = """IF NOT pg_catalog.pg_try_advisory_xact_lock(
        pg_catalog.hashtextextended('nntune.placement.drain', 0)) THEN
        RAISE EXCEPTION 'placement drain busy';
    END IF;"""
TABLES = f"""(SELECT count(*) = 2 FROM pg_catalog.pg_class
    WHERE oid IN ('{GATE}'::regclass, '{CLAIMS}'::regclass) AND relkind='r' AND relpersistence='p')"""
SETUP = f"""{TABLES}
    AND pg_catalog.to_regprocedure('{STATUS}(uuid,text[],xid8[])') IS NOT NULL
    AND pg_catalog.to_regprocedure('{DISCONNECT}(uuid)') IS NOT NULL"""
REQUIRE_SETUP = f"""IF NOT ({SETUP}) THEN
        RAISE EXCEPTION 'durable placement coordinator required';
    END IF;"""
DRAINED = f"in_flight=0 AND NOT EXISTS (SELECT FROM {CLAIMS} WHERE retired_at IS NULL)"
WAIT_MS = 15_000
LIFETIME = "(SELECT (extract(epoch FROM stats_reset)*1000000)::bigint FROM pg_catalog.pg_stat_checkpointer)"
SCHEMA_SEQUENCE = 31
STATE = "public.mb_cc0_refresh_state"


class RefreshError(Exception):
    pass


class PlacementError(RefreshError):
    """No authoritative proof. Never include a connection string or server error."""


def require(condition):
    if not condition:
        raise PlacementError("placement authority unverified")


@dataclass(frozen=True)
class Primary:
    host: str
    port: int
    database: str
    database_oid: int
    login: str
    login_oid: int
    incarnation: str
    started_us: int
    # Earlier starts this start provably continues, each with the NextXID of the
    # clean shutdown checkpoint that ended it and at which this start began.
    continues: list = ()
    # The checkpointer statistics reset time, read after this start began. A crash
    # reinitialization moves it, so an unchanged value earlier than the start shows
    # that no acknowledged commit of this start has been lost.
    lifetime: int | None = None

    def __post_init__(self):
        require(all(type(n) is int and n > 0 for n in
                    (self.port, self.database_oid, self.login_oid, self.started_us)))
        require(self.lifetime is None or type(self.lifetime) is int and self.lifetime > 0)
        require(self.port <= 65535 and re.fullmatch(r"[a-f0-9]{32}", self.incarnation))
        require(isinstance(self.continues, (list, tuple)) and all(
            isinstance(start, list) and len(start) == 3 and re.fullmatch(r"[a-f0-9]{32}", start[0])
            and type(start[1]) is int and start[1] > 0 and type(start[2]) is int and start[2] > 3
            for start in self.continues))
        # Each start has its own incarnation, so a start is never mistaken for another.
        require(len({self.incarnation, *(start[0] for start in self.continues)}) == len(self.continues) + 1)
        require(all(re.fullmatch(r"[a-z][a-z0-9_]*", s) for s in (self.database, self.login)))
        require(re.fullmatch(r"/[a-zA-Z0-9_./-]+|[a-zA-Z0-9.-]+", self.host))

    def identity(self):
        # The incarnation is supplied at postmaster launch, outside the data
        # directory. The trusted route must already attest continuity at bind.
        return f"""(NOT pg_catalog.pg_is_in_recovery()
            AND pg_catalog.current_setting('cluster_name') = '{self.incarnation}'
            AND pg_catalog.current_setting('port') = '{self.port}'
            AND extract(epoch FROM pg_catalog.pg_postmaster_start_time())*1000000 = {self.started_us}
            AND pg_catalog.current_database() = '{self.database}'
            AND EXISTS (SELECT FROM pg_catalog.pg_database WHERE datname=current_database()
                        AND oid={self.database_oid})
            AND session_user=current_user AND current_user='{self.login}'
            AND EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname=current_user AND oid={self.login_oid}
                        AND NOT (rolsuper OR rolcreaterole OR rolcreatedb OR rolreplication OR rolbypassrls)))"""

    def crash_free(self):
        if self.lifetime is None or self.lifetime >= self.started_us:
            return "false"
        return f"{LIFETIME} = {self.lifetime}"

    def route(self):
        return dict(PGHOST=self.host, PGPORT=str(self.port), PGDATABASE=self.database, PGUSER=self.login)


@dataclass(frozen=True)
class Authority:
    mirror: Primary
    application: Primary
    publishers: list


def primary(pins: JsonObject):
    # An unknown or missing key is a TypeError, never a default.
    return Primary(**{key: optional_value(pins, key) for key in object_keys(pins)})


def authority():
    path = os.environ.get("MB_PLACEMENT_AUTHORITY")
    if path is None:
        return None
    try:
        # Provisioned before opening admission. Never learn these pins from a
        # claim, the mirror, or a connection made during recovery.
        config = expect_object(decode_json(Path(path).read_text()))
        pins = Authority(primary(require_object(config, "mirror")), primary(require_object(config, "application")),
                         require_list(config, "publishers"))
        require(pins.application.incarnation != pins.mirror.incarnation)
        require(isinstance(pins.publishers, list) and 1 <= len(pins.publishers) <= 128
                and all(re.fullmatch("[0-9a-f]{32}", p) for p in pins.publishers))
        require(all(os.environ.get(k) == v for k, v in pins.mirror.route().items()))
        require(not os.environ.get("PGSERVICE") and not os.environ.get("PGHOSTADDR"))
        require(pins.mirror.host.startswith("/") or os.environ.get("PGSSLMODE") == "verify-full")
        return pins
    except (OSError, KeyError, TypeError, ValueError, RecursionError):
        raise PlacementError("invalid placement authority") from None


@contextmanager
def session(env, deadline):
    # One direct psql process per database. Only single, bounded scalar
    # responses, with ON_ERROR_STOP and no automatic reconnect or startup file.
    # The largest is a batch of 128 bound claims, about 160 bytes each.
    with subprocess.Popen(["psql", "-XAtqw", "-v", "ON_ERROR_STOP=1"], env=env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as proc:
        def scalar(statement):
            require(time.monotonic() < deadline)
            proc.stdin.write(statement.encode("ascii") + b"\n")
            proc.stdin.flush()
            data = bytearray()
            while not data.endswith(b"\n"):
                require(select.select([proc.stdout], [], [], max(0, deadline - time.monotonic()))[0])
                chunk = os.read(proc.stdout.fileno(), 8192)
                require(chunk and len(data) < 32768)
                data.extend(chunk)
            require(data.count(b"\n") == 1)
            return data[:-1].decode("ascii")

        try:
            yield scalar
        finally:
            proc.stdin.close()
            try:
                proc.wait(timeout=0.5)
            except subprocess.TimeoutExpired:
                proc.kill()


@dataclass(frozen=True)
class DirectDrain:
    pins: Authority
    close: str
    owned: str

    def run(self):
        try:
            self._run()
        except (OSError, ValueError, RecursionError, subprocess.SubprocessError):
            raise PlacementError("placement drain interrupted") from None

    def _run(self):
        deadline = time.monotonic() + WAIT_MS / 1000
        options = "-c search_path=pg_catalog -c idle_session_timeout=5000 -c idle_in_transaction_session_timeout=5000"
        mirror_env = dict(os.environ, PGOPTIONS=options, PGCONNECT_TIMEOUT="2")
        app = self.pins.application
        # Do not forward the mirror login, password, service or host overrides.
        app_env = dict(app.route(), PATH=os.environ["PATH"], PGCONNECT_TIMEOUT="2",
                       PGOPTIONS=options + " -c default_transaction_read_only=on -c statement_timeout=2000 -c lock_timeout=250",
                       PGSSLMODE="verify-full", PGGSSENCMODE="disable", PGAPPNAME="placement-outcome",
                       PGPASSFILE="/dev/null", PGSSLCERTMODE="disable")
        with session(mirror_env, deadline) as mirror:
            require(mirror(self.close + f"""
                DO $$ BEGIN {DRAIN_LOCK} END $$;
                CREATE TEMP TABLE observed ON COMMIT DROP AS
                    SELECT claim,publisher,app_xid,app_started_us,app_incarnation FROM {CLAIMS} WITH NO DATA;
                SELECT 1;""") == "1")
            if not app.host.startswith("/"):
                # Use only the application login's files. Fail under the durable
                # writer hold if trust or authentication is unavailable.
                root = os.environ.get("MB_PLACEMENT_APP_SSLROOTCERT", "")
                password_file = os.environ.get("MB_PLACEMENT_APP_PASSFILE", "")
                require(os.path.isabs(root) and os.path.isabs(password_file))
                app_env.update(PGSSLROOTCERT=root, PGPASSFILE=password_file,
                               PGCHANNELBINDING="require", PGREQUIREAUTH="scram-sha-256",
                               PGSSLMINPROTOCOLVERSION="TLSv1.3")
            with session(app_env, deadline) as read:
                delay = 0.05
                while True:
                    count = mirror(f"""SAVEPOINT snapshot;
                        WITH snapshot AS (
                            INSERT INTO pg_temp.observed
                            SELECT claim,publisher,app_xid,app_started_us,app_incarnation
                            FROM {CLAIMS} WHERE retired_at IS NULL RETURNING 1
                        ) SELECT coalesce((SELECT in_flight FROM {GATE} WHERE {self.owned}
                              AND in_flight=(SELECT count(*) FROM snapshot)), -1);""")
                    require(count.isdigit())
                    if self.ready(mirror, read, int(count)) and self.retire(mirror):
                        break
                    require(mirror("ROLLBACK TO snapshot; RELEASE snapshot; SELECT 1;") == "1")
                    time.sleep(min(delay, max(0, deadline - time.monotonic())))
                    delay = min(delay * 2, 0.25)
            require(mirror("COMMIT; SELECT 1;") == "1")

    def ready(self, mirror, read, count):
        # A cursor is scoped to the savepoint. Never carry a response into
        # another pass, even on a connection that is still healthy.
        app = self.pins.application
        publishers = ",".join(self.pins.publishers)
        lifetime = read(f"SELECT CASE WHEN {app.identity()} THEN {LIFETIME} END;")
        require(lifetime.isdigit())
        seen = False
        require(mirror(f"""DECLARE batches CURSOR FOR
            SELECT CASE WHEN bool_and(publisher = ANY('{{{publishers}}}'::text[]))
                        THEN json_agg(json_build_array(claim::text, publisher, app_xid::text,
                                                       app_started_us, app_incarnation)) END
            FROM (SELECT claim, publisher, app_xid, app_started_us, app_incarnation,
                         (row_number() OVER (ORDER BY claim)-1)/128 AS batch
                  FROM pg_temp.observed) s GROUP BY batch ORDER BY batch;
            SELECT 1;""") == "1")
        for offset in range(0, max(1, count), 128):
            rows = expect_list(decode_json(mirror("FETCH NEXT FROM batches;"))) if count else []
            require(len(rows) == min(128, count - offset))
            bound = [row for row in rows if row[2] is not None]
            require(all(re.fullmatch("[0-9a-f-]{36}", claim) and re.fullmatch("[0-9a-f]{32}", publisher)
                        and re.fullmatch("[0-9]+", xid) and int(xid) >= 3
                        and ((started, incarnation) == (None, None) or type(started) is int and started > 0
                             and isinstance(incarnation, str) and re.fullmatch("[0-9a-f]{32}", incarnation))
                        for claim, publisher, xid, started, incarnation in bound))
            # A restored server can reuse a transaction number. Only its exact receipt proves a commit.
            # Accept an abort only within the pinned server lifetime or its proven continuation.
            # Recheck a newer commit in another statement because the receipt snapshot can lag status.
            seen = seen or bool(bound)
            ends = {(i, s): end for i, s, end in app.continues}
            pinned = ",".join("t" if (row[4], row[3]) == (app.incarnation, app.started_us) else "f" for row in bound)
            live = ",".join("t" if int(row[2]) < ends.get((row[4], row[3]), 0) else "f" for row in bound)
            claims, owners, xids = (",".join(row[i] for row in bound) for i in range(3))
            result = read(f"""SELECT CASE WHEN {app.identity()}
                    AND current_setting('transaction_read_only')='on'
                    AND NOT EXISTS (SELECT FROM unnest('{{{publishers}}}'::uuid[]) p
                        WHERE NOT EXISTS (SELECT FROM public.storage_environments e WHERE e.id=p))
                THEN (SELECT coalesce(max(CASE
                        WHEN state = 'committed' AND NOT visible THEN 1
                        WHEN state = 'committed' AND exact THEN 0
                        WHEN state = 'aborted' AND (live OR pinned AND {app.crash_free()}) AND NOT named THEN 0
                        WHEN state IN ('committed','aborted') THEN 2
                        ELSE 1 END), 0)
                    FROM (SELECT pg_xact_status(b.x) AS state, b.live, b.pinned,
                            pg_visible_in_snapshot(b.x, pg_current_snapshot()) AS visible,
                            EXISTS (SELECT FROM {RECEIPTS} r
                                    WHERE r.claim=b.c AND r.publisher=b.p AND r.app_xid=b.x) AS exact,
                            EXISTS (SELECT FROM {RECEIPTS} r WHERE r.claim=b.c OR r.app_xid=b.x) AS named
                          FROM unnest('{{{claims}}}'::uuid[], '{{{owners}}}'::text[], '{{{xids}}}'::xid8[],
                                      '{{{live}}}'::boolean[], '{{{pinned}}}'::boolean[]) AS b(c, p, x, live, pinned)) s) END;""")
            require(result in ("0", "1", "2"))
            if result == "2":
                raise PlacementError("publication receipt does not match the transaction outcome")
            if result == "1":
                return False
        if not seen:
            return True
        # An asynchronous commit is visible before it is durable, and a crash loses it.
        # Retire only once the WAL holding every outcome read above is flushed, with no
        # crash since the first read.
        insert = read("SELECT pg_current_wal_insert_lsn();")
        require(re.fullmatch("[0-9A-F]{1,8}/[0-9A-F]{1,8}", insert))
        while (flushed := read(f"""SELECT CASE WHEN {app.identity()} AND {LIFETIME} = {lifetime}
                THEN pg_current_wal_flush_lsn() >= '{insert}'::pg_lsn END;""")) == "f":
            # The mirror transaction holds the drain lock; keep it from idling out.
            require(mirror("SELECT 1;") == "1")
            time.sleep(0.05)
        require(flushed == "t")
        return True

    def retire(self, mirror):
        # A bind can win during the application read. Roll back all provisional
        # retirements and release their locks before rechecking the new binding.
        return mirror(f"""WITH retired AS (
                UPDATE {CLAIMS} c SET retired_at=clock_timestamp() FROM pg_temp.observed o
                WHERE c.retired_at IS NULL AND c.claim=o.claim AND c.publisher=o.publisher
                  AND c.app_xid IS NOT DISTINCT FROM o.app_xid
                  AND c.app_started_us IS NOT DISTINCT FROM o.app_started_us
                  AND c.app_incarnation IS NOT DISTINCT FROM o.app_incarnation RETURNING 1
            ), drained AS (
                UPDATE {GATE} SET in_flight=in_flight-n
                FROM (SELECT count(*) AS n FROM retired) r
                WHERE {self.owned} AND in_flight=n RETURNING 1
            ) SELECT EXISTS (SELECT FROM drained);""") == "t"


def setup(pins):
    if pins is None:
        return REQUIRE_SETUP
    return f"""IF ({TABLES} AND {pins.mirror.identity()}) IS NOT TRUE THEN
        RAISE EXCEPTION 'placement coordinator identity unverified';
    END IF;"""


def checkpoint(sequence, digest, *, compact=False):
    if not re.fullmatch("[0-9a-f]{64}", digest):
        raise ValueError("invalid placement checkpoint")
    state = "mb_pruned.mb_cc0_refresh_state" if compact else STATE
    return (f"EXISTS (SELECT FROM {state} WHERE singleton AND sequence={int(sequence)} "
            f"AND schema_sequence={SCHEMA_SEQUENCE} AND snapshot_sha256='{digest}')")


def operation(kind, sequence, digest):
    if kind not in ("packet", "snapshot") or not re.fullmatch("[0-9a-f]{64}", digest):
        raise ValueError("invalid placement operation")
    return f"{kind}:{int(sequence)}:{digest}"


def claim(kind: str, before: tuple[int, str], after: tuple[int, str], *, compact=False):
    # Recheck the starting checkpoint after acquiring the row. A slow contender
    # arriving after another commit must not leave a stale claim behind.
    return _claim(operation(kind, *after), offline=False, start_at=checkpoint(*before, compact=compact),
                  end_at=checkpoint(*after, compact=compact))


def _claim(operation, *, offline, start_at, end_at):
    """Close admission durably before draining. An identical retry fences the old process."""
    pins = authority()
    writer = uuid.uuid4()
    ready = "singleton AND installed" + (" AND offline" if offline else "")
    owned = f"{ready} AND writer='{writer}' AND operation='{operation}'"
    start = f"""BEGIN;
SET LOCAL synchronous_commit = on;
SET LOCAL lock_timeout = '{WAIT_MS}ms';
SET LOCAL statement_timeout = '{WAIT_MS}ms';
DO $$ BEGIN
    {setup(pins)}
    {DRAIN_LOCK}
    UPDATE {GATE} SET writer='{writer}', operation='{operation}'
    WHERE {ready} AND ((writer IS NULL AND operation IS NULL) OR operation='{operation}');
    IF NOT FOUND THEN RAISE EXCEPTION 'placement gate unavailable'; END IF;
    IF NOT {start_at} THEN RAISE EXCEPTION 'placement checkpoint changed'; END IF;
END $$;
COMMIT;
BEGIN ISOLATION LEVEL READ COMMITTED;
SET LOCAL synchronous_commit = on;
SET LOCAL statement_timeout = '{WAIT_MS}ms';
"""
    start = DirectDrain(pins, start, owned) if pins else start + f"""DO $$ DECLARE
    pending bigint;
    outstanding bigint;
    removed bigint;
    drain uuid := pg_catalog.gen_random_uuid();
    delay double precision := 0.05;
BEGIN
    {DRAIN_LOCK}
    LOOP
        SELECT in_flight, (SELECT count(*) FROM {CLAIMS} WHERE retired_at IS NULL)
        INTO STRICT pending, outstanding FROM {GATE} WHERE {owned};
        IF pending <> outstanding THEN RAISE EXCEPTION 'placement claim count mismatch'; END IF;
        EXIT WHEN pending = 0;

        -- No new admissions. Wait without locking claims until every observed
        -- claim can be fenced before bind or has a proven terminal transaction.
        WITH observed AS MATERIALIZED (
            SELECT claim, publisher, app_xid FROM {CLAIMS} WHERE retired_at IS NULL
        ), proof AS MATERIALIZED (
            SELECT CASE WHEN count(app_xid)=0 THEN true ELSE {STATUS}(drain,
                array_agg(publisher ORDER BY claim) FILTER (WHERE app_xid IS NOT NULL),
                array_agg(app_xid ORDER BY claim) FILTER (WHERE app_xid IS NOT NULL))
            END AS ready FROM observed HAVING count(*)=pending
        ), retired AS (
            UPDATE {CLAIMS} c SET retired_at=clock_timestamp() FROM observed e
            WHERE (SELECT ready FROM proof)
              AND c.claim=e.claim AND c.publisher=e.publisher AND c.retired_at IS NULL
              AND c.app_xid IS NOT DISTINCT FROM e.app_xid
            RETURNING 1
        ) SELECT count(*) INTO removed FROM retired;
        IF removed > 0 THEN
            UPDATE {GATE} SET in_flight=in_flight-removed WHERE {owned} AND in_flight=removed;
            IF NOT FOUND THEN RAISE EXCEPTION 'placement claims changed'; END IF;
        ELSE
            PERFORM pg_catalog.pg_sleep(delay);
            delay := least(delay * 2, 0.25);
        END IF;
    END LOOP;
    PERFORM {DISCONNECT}(drain);
EXCEPTION WHEN query_canceled OR OTHERS THEN
    PERFORM {DISCONNECT}(drain);
    RAISE;
END $$;
COMMIT;
"""
    # Each transaction holds the same row through its commit. Even a late psql child
    # from a crashed import must pass this check before writing a single chunk.
    guard = f"""SET LOCAL synchronous_commit = on;
SET LOCAL lock_timeout = '{WAIT_MS}ms';
DO $$ BEGIN
    {setup(pins)}
    IF NOT EXISTS (SELECT FROM {GATE} WHERE {owned} AND {DRAINED} FOR UPDATE) THEN
        RAISE EXCEPTION 'placement writer superseded';
    END IF;
END $$;
"""
    finish = f"""BEGIN;
{guard}
DO $$ BEGIN
    IF NOT {end_at} THEN RAISE EXCEPTION 'placement checkpoint not confirmed'; END IF;
END $$;
UPDATE {GATE} SET writer=NULL, operation=NULL WHERE {owned};
COMMIT;
"""
    return start, guard, finish


def recover(kind, sequence, digest, *, compact=False):
    """Only an already committed atomic change can have this checkpoint. Never settle a dump here."""
    pins = authority()
    expected = operation(kind, sequence, digest)
    return f"""DO $$ BEGIN
    {setup(pins)}
    UPDATE {GATE} SET writer=NULL, operation=NULL
        WHERE singleton AND installed AND {DRAINED} AND operation='{expected}'
          AND {checkpoint(sequence, digest, compact=compact)};
    IF NOT FOUND AND EXISTS (SELECT FROM {GATE} WHERE operation='{expected}') THEN
        RAISE EXCEPTION 'placement recovery not confirmed';
    END IF;
END $$;"""


if __name__ == "__main__":
    # A full import has intermediate commits. The app must also keep the target
    # offline until independent verification of the full replacement.
    directory, digest = sys.argv[1:]
    if not re.fullmatch("[0-9a-f]{64}", digest):
        raise ValueError("invalid dump fingerprint")
    close, guard, finish = _claim("dump:" + digest, offline=True, start_at="true", end_at="true")
    if isinstance(close, DirectDrain):
        close.run()
        close = "BEGIN; " + guard + "COMMIT;"
    statements = close, guard, finish
    for name, sql in zip(("close", "guard", "finish"), statements, strict=True):
        (Path(directory) / (name + ".sql")).write_text(sql)
