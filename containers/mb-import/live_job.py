#!/usr/bin/env python3
"""Check the signed MusicBrainz packet sequence and publish pending changes."""

import argparse
import bz2
import fcntl
import hashlib
import json
import os
import re
import subprocess
import tempfile
import time
from contextlib import ExitStack, closing
from datetime import datetime, timezone
from pathlib import Path

from check_feed_access import TOKEN_FILE, read_token
from live_projection import LINKS
from live_replay import backfill_links, backfill_titles, publish, published_links, releasing, stage_packet
from live_source import BASELINE, BASELINE_DIGEST, connect, fill_track_names, seed
from refresh import MirrorSqlError, RefreshError, refresh_search_views, require_verified_transport
from stream_extract import extract

LAG_LIMIT = 6 * 60 * 60


def prepare_source(archive, work):
    with archive.open("rb") as packed:
        if hashlib.file_digest(packed, "sha256").hexdigest() != BASELINE_DIGEST:
            raise RefreshError("source_archive_digest_mismatch")
        packed.seek(0)
        with tempfile.TemporaryDirectory(dir=work) as directory, ExitStack() as cleanup:
            dump = Path(directory)
            with bz2.BZ2File(packed) as source:
                if extract(source, dump, cleanup):
                    raise RefreshError("source_archive_incomplete")
            seed(dump, work / "source.sqlite")


def name_tracks(archive, work):
    with archive.open("rb") as packed, tempfile.TemporaryDirectory(dir=work) as directory, ExitStack() as cleanup:
        dump = Path(directory)
        with bz2.BZ2File(packed) as source:
            if extract(source, dump, cleanup, ("track",)):
                raise RefreshError("source_archive_incomplete")
        with closing(connect(work / "source.sqlite")) as db:
            fill_track_names(db, dump)


class RunArgs(argparse.Namespace):
    work: Path
    token_file: Path
    keyring: Path
    signer: str


def cycle(args: RunArgs, report):
    import live_feed

    require_verified_transport()
    token = read_token(args.token_file)
    layout = os.environ.get("MB_MIRROR_LAYOUT", "row")
    if layout not in ("row", "compact"):
        raise RefreshError("unknown_mirror_layout")
    compact = layout == "compact"
    # The first cycle of a protected apply writes only its release, the bound its capacity report covers:
    # links, packets and the search views wait for the next run.
    release = releasing()
    with closing(connect(args.work / "source.sqlite")) as db:
        sequence, timestamp = publish(db, args.work, compact)
        report.update(sequence=sequence, published_at=timestamp.isoformat())
        if compact and set(published_links(db)) != set(LINKS):
            raise RefreshError("compact_link_backfill_required")
        if not compact and not release and (backfilled := backfill_links(db, args.work)):
            report.update(backfilled=backfilled)
        if not compact and (titled := backfill_titles(db, args.work)):
            report.update(titled=titled)
        if release:
            return
        last = sequence
        while (latest := live_feed.latest(token)) != last:
            if latest < last:
                raise RefreshError("feed_checkpoint_regressed")
            for number in range(last + 1, latest + 1):
                packet = live_feed.download(number, token, args.keyring, args.signer, args.work)
                stage_packet(db, packet, args.work, compact)
                last, timestamp = publish(db, args.work, compact)
                report.update(sequence=last, published_at=timestamp.isoformat(), applied=last - sequence)
    if not compact and refresh_search_views(args.work):
        report["search_views"] = "refreshed"


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--work", type=Path, required=True)
    commands = cli.add_subparsers(dest="command", required=True)
    prepare = commands.add_parser("prepare")
    prepare.add_argument("archive", type=Path)
    titles = commands.add_parser("titles", help="name tracks from a dump taken after the store gained names")
    titles.add_argument("archive", type=Path)
    run = commands.add_parser("run")
    run.add_argument("--keyring", type=Path, required=True)
    run.add_argument("--signer", required=True)
    run.add_argument("--token-file", type=Path, default=TOKEN_FILE)
    run.add_argument("--alert-command", type=Path, required=True)
    args = cli.parse_args(argv, namespace=RunArgs())
    start = time.monotonic()
    report = {"job": "mb-live-replay", "applied": 0}
    status = 0
    try:
        with (args.work / "replay.lock").open("a") as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                return 0
            if args.command == "prepare":
                prepare_source(args.archive, args.work)
                report.update(sequence=BASELINE)
            elif args.command == "titles":
                name_tracks(args.archive, args.work)
            else:
                cycle(args, report)
    except MirrorSqlError as error:
        report.update(event="mirror_replay_failed", sqlstate=error.sqlstate)
        status = 1
    except RefreshError as error:
        reason = str(error)
        report["event"] = reason if re.fullmatch(r"[a-z][a-z0-9_]{0,47}", reason) else "mirror_replay_failed"
        status = 1
    except Exception:
        report["event"], status = "replay_failed", 1
    if "published_at" in report:
        stamp = datetime.fromisoformat(report["published_at"])
        report["lag_seconds"] = max(0, int((datetime.now(timezone.utc) - stamp).total_seconds()))
        if report["lag_seconds"] > LAG_LIMIT:
            report.setdefault("event", "lag")
    report["duration_seconds"] = round(time.monotonic() - start, 3)
    report["observed_at"] = datetime.now(timezone.utc).isoformat()
    payload = json.dumps(report)
    print(payload, flush=True)
    if args.command == "run" and "event" in report:
        try:
            subprocess.run([str(args.alert_command)], input=payload + "\n", text=True, env={}, check=True,
                           timeout=15, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        except (OSError, subprocess.SubprocessError):
            print("mb-live-replay: alert delivery failed", flush=True)
            status = 1
    return status


if __name__ == "__main__":
    raise SystemExit(main())
