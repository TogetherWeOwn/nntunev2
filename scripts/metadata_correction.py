#!/usr/bin/env python3
"""Move published tracks to the recording MusicBrainz now lists for them, with what members saved.

  metadata_correction.py                              dry run: print the plan and change nothing
  metadata_correction.py --receipt FILE               dry run: also list old IDs from an applied receipt
  metadata_correction.py --apply PLAN --receipt FILE  apply the plan that the dry run printed
  metadata_correction.py --rollback FILE [FILE ...]   undo corrections newest first in one transaction

NNTUNE_APP_DATABASE_URL names the database with tracks and accounts, NNTUNE_MIRROR_DATABASE_URL
the MusicBrainz mirror. A receipt holds account ids, so it is created readable by you alone.
Exit 1 means that nothing changed, unless the message says that the commit is unconfirmed.
"""

import argparse
from collections import defaultdict
import contextlib
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
from typing import NotRequired, TypedDict, cast

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / ".github/scripts"))
from apply_migration import ApplyError, connection_env  # noqa: E402

# Same length allowance as ARTIST_TITLE_LENGTH_TOLERANCE_MS in crates/nntune-music-source.
LENGTH_TOLERANCE_MS = 2_000
RECEIPT_ID = re.compile(r"[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}")

# Tables that name a song by recording: table, owner columns, recording column, its type, the rows
# that name songs, and which row stays when a member saved both the old and the new recording.
SAVED = (
    ("member_playlist_tracks", ("playlist_id",), "track_mbid", "text", "true", "t.position"),
    ("account_taste", ("user_id", "kind"), "target_id", "text", "t.kind = 'track'", "t.updated_at DESC"),
    ("taste_exclusions", ("user_id", "kind"), "target_id", "text", "t.kind = 'track'", "t.created_at"),
    ("member_hidden", ("user_id", "kind"), "mbid", "uuid", "t.kind = 'track'", "t.created_at"),
)

LEGACY_PLAYLIST_MATCHES = """SELECT 'member_library_items', m.old, m.new,
  jsonb_build_object('user_id', t.user_id, 'item_id', t.item_id)
FROM public.member_library_items t JOIN moves m ON EXISTS (
  SELECT FROM unnest(t.track_ids) AS id WHERE lower(id) = m.old)
WHERE t.kind = 'playlist'"""

TRACKS = """SELECT json_build_object('track_id', t.id, 'recording', t.mbid, 'release', t.release_id,
  'medium_no', t.medium_no, 'track_no', t.track_no, 'title', t.title, 'duration_ms', t.duration_ms)
FROM public.tracks t WHERE t.mbid IS NOT NULL ORDER BY t.id;"""

MIRROR = """WITH p AS MATERIALIZED (SELECT * FROM jsonb_to_recordset({tracks}) AS p(recording uuid, release uuid)),
listed AS (
  SELECT t.release_mbid, t.recording_mbid, t.medium_no, t.track_no, t.title
  FROM (SELECT DISTINCT release FROM p) d JOIN public.mb_track t ON t.release_mbid = d.release
  UNION SELECT t.release_mbid, t.recording_mbid, t.medium_no, t.track_no, t.title
  FROM (SELECT DISTINCT recording FROM p
    WHERE NOT EXISTS (SELECT FROM public.mb_release m WHERE m.mbid = p.release)) d
  JOIN public.mb_track t ON t.recording_mbid = d.recording)
SELECT json_build_object('kind', 'listing', 'release', t.release_mbid, 'recording', t.recording_mbid,
  'medium_no', t.medium_no, 'track_no', t.track_no, 'titles', json_build_array(t.title, r.title),
  'duration_ms', r.duration_ms)
FROM listed t JOIN public.mb_recording r ON r.mbid = t.recording_mbid
UNION ALL SELECT json_build_object('kind', 'release', 'release', mbid) FROM public.mb_release
WHERE mbid IN (SELECT release FROM p)
UNION ALL SELECT json_build_object('kind', 'recording', 'recording', mbid) FROM public.mb_recording
WHERE mbid IN (SELECT recording FROM p)
UNION ALL SELECT json_build_object('kind', 'merge', 'recording', old_mbid, 'into', recording_mbid)
FROM public.mb_recording_redirect WHERE old_mbid IN (SELECT recording FROM p);"""


class CorrectionError(Exception):
    pass


def literal(value: object) -> str:
    return "'" + json.dumps(value).replace("'", "''") + "'::jsonb"


class Session:
    """One psql session. Every statement returns JSON rows, and nothing is committed until commit()."""

    def __init__(self, variable):
        try:
            env = connection_env(os.environ.get(variable, ""))
        except ApplyError as error:
            raise CorrectionError(str(error).replace("DATABASE_URL", variable)) from None
        self.errors = tempfile.TemporaryFile("w+")
        self.process = subprocess.Popen(
            ["psql", "-XqAt", "-v", "ON_ERROR_STOP=1", "-v", "VERBOSITY=sqlstate"], env=env, text=True,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.errors)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        # An open transaction rolls back when its session ends.
        self.process.kill()
        self.process.wait()
        for pipe in (self.process.stdin, self.process.stdout, self.errors):
            with contextlib.suppress(BrokenPipeError):
                pipe.close()

    def fail(self):
        self.process.wait()
        self.errors.seek(0)
        found = [line for line in self.errors if line.startswith("ERROR:")]
        # Only the SQLSTATE: connection errors can name hosts and roles.
        raise CorrectionError(f"database refused: {found[0].split()[-1]}" if found else "database connection failed")

    def rows(self, sql: str):
        try:
            self.process.stdin.write(sql + "\nSELECT 'end';\n")
            self.process.stdin.flush()
        except BrokenPipeError:
            self.fail()
        found = []
        for line in self.process.stdout:
            if line == "end\n":
                return found
            found.append(json.loads(line))
        self.fail()

    def commit(self):
        try:
            self.process.communicate("COMMIT;\n")
        except BrokenPipeError:
            pass
        if self.process.returncode:
            raise CorrectionError("the commit is unconfirmed: keep the receipt and start a new dry run")


def place(row):
    return row["release"], row["medium_no"], row["track_no"]


def song(title):
    return " ".join((title or "").casefold().split())


def same_song(track, listing):
    lengths = track["duration_ms"], listing["duration_ms"]
    return (song(track["title"]) in map(song, listing["titles"]) and None not in lengths
            and abs(lengths[0] - lengths[1]) <= LENGTH_TOLERANCE_MS)


class Mirror:
    def __init__(self, rows):
        kinds = defaultdict(list)
        for row in rows:
            kinds[row.pop("kind")].append(row)
        self.at = {place(row): row for row in kinds["listing"]}
        self.on = defaultdict(set)
        for row in kinds["listing"]:
            self.on[row["release"]].add(row["recording"])
        self.releases = {row["release"] for row in kinds["release"]}
        self.recordings = {row["recording"] for row in kinds["recording"]}
        self.merged = {row["recording"]: row["into"] for row in kinds["merge"]}

    def match(self, track):
        """(new recording or None, why). A track that needs no change gives its own recording."""
        old, listing = track["recording"], self.at.get(place(track))
        if track["release"] not in self.releases:
            return None, "release_missing"
        if listing and listing["recording"] == old:
            return old, "same"
        if old in self.on[track["release"]]:
            return None, "position_moved"
        if old in self.recordings:
            return None, "recording_still_listed"
        if listing is None:
            return None, "position_missing"
        into = self.merged.get(old)
        if into:
            return (into, "merged") if listing["recording"] == into else (None, "merge_disagrees")
        return (listing["recording"], "same_position") if same_song(track, listing) else (None, "different_song")

    def editions(self, album):
        """Releases that list every one of these tracks at the same place, for a person to choose from."""
        listed = [{release for release in self.on if (row := self.at.get((release, *place(track)[1:])))
                   and row["recording"] == track["recording"]} for track in album]
        return sorted(set.intersection(*listed))


def make_plan(tracks, mirror):
    found = [(track, *mirror.match(track)) for track in tracks]
    targets, albums = defaultdict(set), defaultdict(list)
    for track, new, _ in found:
        targets[track["recording"]].add(new)
        albums[track["release"]].append(track)
    corrections, review, unchanged = [], [], 0
    for track, new, why in found:
        # A member saved the recording, not one copy of it, so all its copies move together or stay.
        if new not in (None, track["recording"]) and len(targets[track["recording"]]) > 1:
            new, why = None, "copies_disagree"
        if new is None:
            listing = mirror.at.get(place(track))
            review.append({**track, "reason": why, "listed": listing and listing["recording"]})
            if why == "release_missing":
                review[-1]["editions"] = mirror.editions(albums[track["release"]])
        elif new == track["recording"]:
            unchanged += 1
        else:
            corrections.append({**track, "new_recording": new, "reason": why})
    digest = hashlib.sha256(json.dumps(corrections, sort_keys=True).encode()).hexdigest()
    return {"plan": digest, "unchanged": unchanged, "corrections": corrections, "review": review}


def read_plan(app: Session):
    tracks = cast(list[dict[str, object]], app.rows(TRACKS))
    with Session("NNTUNE_MIRROR_DATABASE_URL") as mirror:
        listed = mirror.rows(MIRROR.format(tracks=literal(
            [{"recording": t["recording"], "release": t["release"]} for t in tracks])))
    return make_plan(tracks, Mirror(listed))


def begin(app):
    tables = ", ".join(f"public.{table}" for table in ("tracks", "library", "member_library_items", *(row[0] for row in SAVED)))
    app.rows(f"BEGIN; SET LOCAL lock_timeout = '5s'; LOCK TABLE {tables} IN SHARE ROW EXCLUSIVE MODE;")


def move_tracks(app, tracks, old, new):
    return app.rows(f"""UPDATE public.tracks t SET mbid = m.{new}
FROM jsonb_to_recordset({literal(tracks)}) AS m(track_id uuid, {old} uuid, {new} uuid)
WHERE t.id = m.track_id AND t.mbid = m.{old} RETURNING to_json(t.id);""")


def move_saved(app: Session, moves: list[dict[str, str]]) -> list[dict[str, object]]:
    names = f"m AS (SELECT * FROM jsonb_to_recordset({literal(moves)}) AS m(old text, new text))"
    undo: list[dict[str, object]] = []
    for table, owner, column, kind, songs, order in SAVED:
        owners = ", ".join(f"t.{name}" for name in owner)
        undo += cast(list[dict[str, object]], app.rows(f"""WITH {names}, r AS (SELECT t.ctid AS at, row_number() OVER w AS n,
    first_value(t.{column}::text) OVER w AS kept, first_value(t.xmin) OVER w AS version
  FROM public.{table} t LEFT JOIN m ON m.old = t.{column}::text
  WHERE {songs} AND t.{column}::text IN (SELECT old FROM m UNION SELECT new FROM m)
  WINDOW w AS (PARTITION BY {owners}, COALESCE(m.new, t.{column}::text) ORDER BY {order}, t.{column}))
DELETE FROM public.{table} t USING r WHERE t.ctid = r.at AND r.n > 1
RETURNING json_build_object('table', '{table}', 'removed', to_jsonb(t), 'kept', r.kept,
  'version', r.version, 'prior_version', t.xmin);"""))
        undo += cast(list[dict[str, object]], app.rows(f"""WITH {names} UPDATE public.{table} t SET {column} = m.new::{kind}
FROM m WHERE {songs} AND t.{column}::text = m.old
RETURNING json_build_object('table', '{table}', 'moved', to_jsonb(t), 'old', m.old,
  'version', t.xmin, 'prior_version', OLD.xmin);"""))
    # Ingest can store either case. Normalize both ends of a move before deduplicating the array.
    undo += cast(list[dict[str, object]], app.rows(f"""WITH {names}, ids AS (SELECT old, new FROM m UNION SELECT new, new FROM m),
n AS (SELECT l.idempotency_key AS key, l.recording_mbids AS old,
    (SELECT array_agg(id ORDER BY first) FROM (SELECT COALESCE(ids.new, u.id) AS id, min(u.ord) AS first
      FROM unnest(l.recording_mbids) WITH ORDINALITY AS u(id, ord) LEFT JOIN ids ON ids.old = lower(u.id)
      GROUP BY 1) d) AS new
  FROM public.library l WHERE EXISTS (SELECT FROM unnest(l.recording_mbids) id JOIN m ON m.old = lower(id)))
UPDATE public.library l SET recording_mbids = n.new FROM n WHERE l.idempotency_key = n.key
RETURNING json_build_object('table', 'library', 'key', n.key, 'old', n.old, 'new', n.new);"""))
    # Only deduplicate IDs involved in this playlist's corrections. Keep the first
    # position of each corrected song and preserve every unrelated entry.
    undo += cast(list[dict[str, object]], app.rows(f"""WITH {names}, remapped AS (
  SELECT t.user_id, t.item_id, (
    WITH affected AS MATERIALIZED (SELECT * FROM m WHERE EXISTS (
      SELECT FROM unnest(t.track_ids) AS id WHERE lower(id) = m.old)),
    ids AS (SELECT old, new FROM affected UNION SELECT new, new FROM affected)
    SELECT array_agg(id ORDER BY first) FROM (
      SELECT COALESCE(ids.new, u.id) AS id, min(u.ord) AS first
      FROM unnest(t.track_ids) WITH ORDINALITY AS u(id, ord)
      LEFT JOIN ids ON ids.old = lower(u.id)
      GROUP BY 1, CASE WHEN ids.new IS NULL THEN u.ord END
    ) d
  ) AS track_ids
  FROM public.member_library_items t WHERE t.kind = 'playlist'
    AND EXISTS (SELECT FROM unnest(t.track_ids) AS id JOIN m ON m.old = lower(id))
)
UPDATE public.member_library_items t SET track_ids = r.track_ids
FROM remapped r WHERE t.user_id = r.user_id AND t.kind = 'playlist' AND t.item_id = r.item_id
RETURNING json_build_object('table', 'member_library_items', 'user_id', t.user_id, 'item_id', t.item_id,
  'old', OLD.track_ids, 'new', t.track_ids, 'version', t.xmin, 'prior_version', OLD.xmin);"""))
    return undo


def restore_saved(app: Session, undo: list[dict[str, object]], step: int) -> None:
    for table, owner, column, kind, _, _ in SAVED:
        rows = [row for row in undo if row["table"] == table]
        same = " AND ".join(f"x.{name} = u.{name}" for name in owner)
        entry = f"(jsonb_populate_record(NULL::public.{table}, e->'{{}}')).*"
        # A re-add can reuse even the timestamp. Accept the applied version or a tuple
        # restored to that version by an earlier step of this transaction.
        app.rows(f"""WITH u AS (SELECT {entry.format('moved')}, e->>'old' AS old,
    (e->>'version')::xid AS version, (e->>'prior_version')::xid AS prior_version
  FROM jsonb_array_elements({literal([row for row in rows if 'moved' in row])}) e),
restored AS (
  UPDATE public.{table} x SET {column} = u.old::{kind} FROM u WHERE {same} AND x.{column} = u.{column}
    AND (x.xmin = u.version OR EXISTS (SELECT FROM pg_temp.correction_restored v
      WHERE v.table_id = x.tableoid AND v.row_id = x.ctid AND v.version = u.version))
    AND NOT EXISTS (SELECT FROM public.{table} x WHERE {same} AND x.{column} = u.old::{kind})
  RETURNING x.tableoid, x.ctid, u.prior_version)
INSERT INTO pg_temp.correction_restored SELECT restored.*, {step} FROM restored;""")
        # A duplicate comes back only when the survivor still has its original version.
        # With a legacy receipt we can also prove this by moving the survivor in this step.
        removed = literal([row for row in rows if 'removed' in row])
        app.rows(f"""WITH r AS MATERIALIZED (
  SELECT jsonb_populate_record(NULL::public.{table}, e->'removed') AS was, e->>'kept' AS kept,
    (e->>'version')::xid AS version, (e->>'prior_version')::xid AS prior_version
  FROM jsonb_array_elements({removed}) e),
restored AS (
  INSERT INTO public.{table} AS x SELECT (r.was).* FROM r
  WHERE EXISTS (SELECT FROM public.{table} x
    WHERE {' AND '.join(f'x.{name} = (r.was).{name}' for name in owner)} AND x.{column} = r.kept::{kind}
      AND (x.xmin = r.version OR EXISTS (SELECT FROM pg_temp.correction_restored v
        WHERE v.table_id = x.tableoid AND v.row_id = x.ctid
          AND (v.version = r.version OR (v.version IS NULL AND v.step = {step})))))
  ON CONFLICT DO NOTHING
  RETURNING x.tableoid, x.ctid, to_jsonb(x) AS row_data)
INSERT INTO pg_temp.correction_restored
SELECT x.tableoid, x.ctid, r.prior_version, {step} FROM restored x JOIN r
  ON to_jsonb(r.was) = x.row_data;""")
    app.rows(f"""UPDATE public.library l SET recording_mbids = u.old
FROM jsonb_to_recordset({literal([row for row in undo if row['table'] == 'library'])})
  AS u(key text, old text[], new text[])
WHERE l.idempotency_key = u.key AND l.recording_mbids = u.new;""")

    playlists = literal([row for row in undo if row["table"] == "member_library_items"])
    app.rows(f"""WITH restored AS (
  UPDATE public.member_library_items t SET track_ids = u.old
  FROM jsonb_to_recordset({playlists})
    AS u(user_id text, item_id text, old text[], new text[], version xid, prior_version xid)
  WHERE t.user_id = u.user_id AND t.kind = 'playlist' AND t.item_id = u.item_id AND t.track_ids = u.new
    AND (t.xmin = u.version OR EXISTS (SELECT FROM pg_temp.correction_restored v
      WHERE v.table_id = t.tableoid AND v.row_id = t.ctid AND v.version = u.version))
  RETURNING t.tableoid, t.ctid, u.prior_version)
INSERT INTO pg_temp.correction_restored SELECT restored.*, {step} FROM restored;""")


def write_receipt(path, receipt):
    try:
        with open(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "w") as file:
            json.dump(receipt, file)
            file.flush()
            os.fsync(file.fileno())
    except OSError as error:
        raise CorrectionError(f"cannot write the receipt: {error.strerror}") from None


def apply(app: Session, wanted, path):
    # A mirror refresh can change the plan while we wait for any of the app locks.
    begin(app)
    plan = read_plan(app)
    corrections = cast(list[dict[str, object]], plan["corrections"])
    if plan["plan"] != wanted or not corrections:
        raise CorrectionError("this is not the current plan: read a new dry run")
    pairs = cast(set[tuple[str, str]], {(row["recording"], row["new_recording"]) for row in corrections})
    moves = [{"old": old, "new": new} for old, new in sorted(pairs)]
    moved = move_tracks(app, corrections, "recording", "new_recording")
    if len(moved) != len(corrections):
        raise CorrectionError("not all tracks were updated")
    undo = move_saved(app, moves)
    transaction, = cast(list[str], app.rows("SELECT to_json(pg_current_xact_id());"))
    write_receipt(path, {"plan": wanted, "tracks": corrections, "saved": undo, "transaction": transaction})
    app.commit()
    return {"applied": wanted, "tracks": len(corrections), "saved": len(undo)}


class Receipt(TypedDict):
    plan: str
    tracks: list[dict[str, object]]
    saved: list[dict[str, object]]
    transaction: NotRequired[str]


def validate_versions(row: dict[str, object], label: str, fields: tuple[str, ...]) -> None:
    for field in fields:
        value = row.get(field)
        if not isinstance(value, str) or not re.fullmatch(r"[1-9][0-9]{0,9}", value) or int(value) >= 1 << 32:
            raise CorrectionError(f"{label} has an invalid {field}")


def validate_saved(entry: object, index: int, legacy: bool) -> None:
    label = f"receipt saved entry at index {index}"
    if not isinstance(entry, dict):
        raise CorrectionError(f"{label} must be an object")
    row = cast(dict[str, object], entry)
    table = row.get("table")
    if table in ("library", "member_library_items"):
        if table == "library":
            if set(row) != {"table", "key", "old", "new"} or not isinstance(row["key"], str):
                raise CorrectionError(f"{label} has an invalid library entry")
        else:
            if legacy:
                raise CorrectionError(f"{label} requires a transaction ID")
            if set(row) != {"table", "user_id", "item_id", "old", "new", "version", "prior_version"}:
                raise CorrectionError(f"{label} has unexpected or missing fields")
            user, item = row["user_id"], row["item_id"]
            if not isinstance(user, str) or not 1 <= len(user) <= 128 or not isinstance(item, str) or len(item) != 36:
                raise CorrectionError(f"{label} has an invalid legacy playlist key")
            validate_versions(row, label, ("version", "prior_version"))
        for field in ("old", "new"):
            ids = row[field]
            if not isinstance(ids, list) or not all(
                item is None or isinstance(item, str) for item in cast(list[object], ids)
            ):
                raise CorrectionError(f"{label} has an invalid {field} array")
        return

    schema = next(((owner, column) for name, owner, column, *_ in SAVED if name == table), None)
    if schema is None:
        raise CorrectionError(f"{label} has an unknown table")
    action, source = ("moved", "old") if "moved" in row else ("removed", "kept")
    versions = ("version",) if legacy else ("version", "prior_version")
    validate_versions(row, label, versions)
    if set(row) != {"table", action, source, *versions}:
        raise CorrectionError(f"{label} has unexpected or missing fields")
    owner, column = schema
    data = row[action]
    if not isinstance(data, dict):
        raise CorrectionError(f"{label} has an invalid {action} row")
    saved = cast(dict[str, object], data)
    if not all(isinstance(saved.get(key), str) for key in owner):
        raise CorrectionError(f"{label} has an invalid owner")
    for recording in (row[source], saved.get(column)):
        if not isinstance(recording, str) or not RECEIPT_ID.fullmatch(recording):
            raise CorrectionError(f"{label} has an invalid recording UUID")


def read_receipt(path: str) -> Receipt:
    try:
        receipt = cast(Receipt, json.loads(Path(path).read_text()))
        if not isinstance(receipt["tracks"], list) or not isinstance(receipt["saved"], list):
            raise TypeError
        if not isinstance(receipt["plan"], str):
            raise TypeError
    except (OSError, ValueError, KeyError, TypeError):
        raise CorrectionError("the receipt cannot be read") from None
    if "transaction" in receipt:
        transaction = receipt["transaction"]
        if not isinstance(transaction, str) or not re.fullmatch(r"[1-9][0-9]{0,19}", transaction):
            raise CorrectionError("the receipt has an invalid transaction ID")
    for index, track in enumerate(cast(list[object], receipt["tracks"])):
        if not isinstance(track, dict):
            raise CorrectionError(f"receipt track at index {index} must be an object")
        for field in ("track_id", "recording", "new_recording"):
            value = cast(dict[str, object], track).get(field)
            if not isinstance(value, str) or not RECEIPT_ID.fullmatch(value):
                raise CorrectionError(f"receipt track at index {index} has an invalid {field} UUID")
    for index, entry in enumerate(receipt["saved"]):
        validate_saved(entry, index, "transaction" not in receipt)
    return receipt


def report_saves(app: Session, moves: str, matches: str) -> list[object]:
    return cast(list[object], app.rows(f"""WITH moves AS MATERIALIZED ({moves}),
matches(table_name, old, new, entry) AS ({matches})
SELECT jsonb_build_object('table', table_name, 'old_recording', old, 'new_recording', new, 'entry', entry)
FROM matches ORDER BY table_name, old, new, entry;"""))


def legacy_playlist_saves(app: Session, corrections: list[object]) -> list[object]:
    if not corrections:
        return []
    return report_saves(app, f"""SELECT DISTINCT r.recording AS old, r.new_recording AS new
FROM jsonb_to_recordset({literal(corrections)}) AS r(recording text, new_recording uuid)""", LEGACY_PLAYLIST_MATCHES)


def late_saves(app: Session, receipt: Receipt) -> list[object]:
    # The receipt also knows about replacements without a MusicBrainz redirect.
    queries: list[str] = []
    for table, owner, column, _, songs, _ in SAVED:
        keys = ", ".join(f"'{key}', t.{key}" for key in owner)
        queries.append(f"""SELECT '{table}', m.old, m.new, jsonb_build_object({keys})
FROM public.{table} t JOIN moves m ON lower(t.{column}::text) = m.old WHERE {songs}""")
    queries.extend(("""SELECT 'library', m.old, m.new, jsonb_build_object('idempotency_key', t.idempotency_key)
FROM public.library t JOIN moves m ON EXISTS (
  SELECT FROM unnest(t.recording_mbids) AS id WHERE lower(id) = m.old)""", LEGACY_PLAYLIST_MATCHES))
    return report_saves(app, f"""SELECT DISTINCT r.recording AS old, r.new_recording AS new
FROM jsonb_to_recordset({literal(receipt["tracks"])}) AS r(track_id uuid, recording text, new_recording uuid)
JOIN public.tracks t ON t.id = r.track_id AND t.mbid = r.new_recording""", "\nUNION ALL\n".join(queries))


def rollback(app: Session, receipts: list[Receipt]) -> dict[str, object]:
    if any("transaction" not in receipt for receipt in receipts[:-1]):
        raise CorrectionError("only the oldest receipt can use the format without prior row versions")

    transactions = [int(receipt["transaction"]) for receipt in receipts if "transaction" in receipt]
    if any(newer <= older for newer, older in zip(transactions, transactions[1:])):
        raise CorrectionError("the receipts must be in reverse application order")

    newest: dict[object, object] = {}
    newest_transaction: dict[object, int] = {}
    oldest: dict[object, object] = {}
    for receipt in receipts:
        for track in receipt["tracks"]:
            key, new = track["track_id"], track["new_recording"]
            if key in oldest and oldest[key] != new:
                raise CorrectionError("the receipts must be in reverse order with no missing corrections")
            newest.setdefault(key, new)
            if "transaction" in receipt:
                newest_transaction.setdefault(key, int(receipt["transaction"]) % (1 << 32))
            oldest[key] = track["recording"]

    begin(app)
    # PostgreSQL may discard status for old committed transactions. For recent receipts,
    # refuse work whose apply never committed, even if a later apply reached the same IDs.
    unfinished = cast(list[object], app.rows(f"""SELECT to_json(value)
FROM jsonb_array_elements_text({literal(transactions)})
WHERE pg_xact_status(value::xid8) IN ('aborted', 'in progress');"""))
    if unfinished:
        raise CorrectionError("a receipt is from an apply that did not commit")

    current = cast(list[tuple[str, str | None, str]], app.rows(f"""SELECT json_build_array(id, mbid, xmin)
FROM public.tracks WHERE id IN (SELECT value::uuid FROM jsonb_array_elements_text({literal(list(oldest))}));"""))
    recordings = {key: recording for key, recording, _ in current}
    plans = [receipt["plan"] for receipt in receipts]
    rolled_back = plans[0] if len(plans) == 1 else plans
    if recordings == oldest:
        # A chain can end on the same IDs it started on. A track's latest apply version
        # distinguishes that case from a retry after the whole rollback committed.
        if recordings != newest or not any(newest_transaction.get(key) == int(xmin) for key, _, xmin in current):
            return {"rolled_back": rolled_back, "tracks": 0}
    # Reapplying the same plans reproduces the IDs, but writes new track tuples.
    # Check each track against the last receipt that touched it, before any restore.
    if recordings != newest or any(
        key in newest_transaction and newest_transaction[key] != int(xmin) for key, _, xmin in current
    ):
        raise CorrectionError("some of these tracks have changed since the receipts were written")

    # The locked tables keep the restored tuple locations valid until commit. PostgreSQL
    # supplies a new xmin on every write, so retain the receipt's version beside each tuple.
    app.rows("""CREATE TEMP TABLE correction_restored (
  table_id oid, row_id tid, version xid, step integer, PRIMARY KEY (table_id, row_id)
) ON COMMIT DROP;""")
    count = 0
    for step, receipt in enumerate(receipts):
        tracks = receipt["tracks"]
        moved = cast(list[object], move_tracks(app, tracks, "new_recording", "recording"))
        if len(moved) != len(tracks):
            raise CorrectionError("some of these tracks have changed since the receipts were written")
        restore_saved(app, receipt["saved"], step)
        count += len(moved)
    app.commit()
    return {"rolled_back": rolled_back, "tracks": count}


class Arguments(argparse.Namespace):
    apply: str | None
    rollback: list[str] | None
    receipt: str | None


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--apply", metavar="PLAN")
    action.add_argument("--rollback", metavar="FILE", nargs="+", action="extend")
    parser.add_argument("--receipt", metavar="FILE")
    args = parser.parse_args(namespace=Arguments())
    if args.receipt is not None and not args.receipt.strip():
        parser.error("--receipt requires a non-blank file path")
    if args.apply and args.receipt is None:
        parser.error("--apply requires --receipt")
    if args.rollback and any(not path.strip() for path in args.rollback):
        parser.error("--rollback requires non-blank file paths")
    if args.rollback and args.receipt is not None:
        parser.error("--rollback takes its own receipt")
    try:
        receipt = read_receipt(args.receipt) if args.receipt is not None and not args.apply else None
        rollback_receipts = [read_receipt(path) for path in args.rollback or []]
        with Session("NNTUNE_APP_DATABASE_URL") as app:
            if args.apply and args.receipt is not None:
                result = apply(app, args.apply, args.receipt)
            elif rollback_receipts:
                result = rollback(app, rollback_receipts)
            else:
                result = read_plan(app)
                result["legacy_playlist_saves"] = legacy_playlist_saves(app, cast(list[object], result["corrections"]))
                if receipt is not None:
                    result["late_saves"] = late_saves(app, receipt)
    except CorrectionError as error:
        sys.exit(f"metadata correction: {error}")
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
