import contextlib
import hashlib
import io
import json
import os
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from collections.abc import Callable
from concurrent.futures import Future, ThreadPoolExecutor
from pathlib import Path
from types import SimpleNamespace
from typing import NamedTuple, TypedDict, cast
from unittest.mock import DEFAULT, Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import live_replay
import staging_replay_deploy as deploy
import title_preflight
from recording_credit_load import load as load_credits
from recording_display_title_load import load as load_display_titles
from refresh import TABLES

INSTALLED = {deploy.SELF: Path(deploy.__file__).read_bytes()}
NOW = int(time.time())
# A synthetic volume pin, as the host's config would hold it, for a database in organization "target".
PIN = hashlib.sha256(b"organizations/target/databases/nntunev2-mb/branches/main").hexdigest()


def preflight_report(titles, **changes):
    report = {"titles": titles, "verdict": "pass", "reasons": [], "need_bytes": 1, "free_bytes": 1,
              "mirror": {"database": "postgres", "database_bytes": 28 << 30, "mb_track_bytes": 10 << 30,
                         "archiver_failing": False, "inactive_slots": 0, "read_at": NOW - 60, "pinned_host": True},
              "volume": {"database": "nntunev2-mb", "branch": "main", "identity": PIN, "capacity_bytes": 50 << 30,
                         "used_bytes": 19 << 30, "read_at": NOW - 30}}
    for path, value in changes.items():
        part, _, key = path.partition("__")
        report[part] = {**report[part], key: value} if key else value
    return report


class ReplayHost(TypedDict):
    timer: str
    env: str
    migrated: int
    journal: list[str]


class CompactHost(ReplayHost):
    active: bool
    rows: bool
    row_seq: str
    compact_seq: str | None
    installed: int
    on_compact_status: Callable[[], None] | None


class CompactHarness(NamedTuple):
    ref: str
    deploy_dir: Path
    code: Path
    state: CompactHost
    output: list[str]
    seq_digest: Callable[[int], str]
    write_store: Callable[..., None]


def printed_plan(output: list[str]) -> str:
    return cast(str, json.loads(output[-1])["plan"])


class StagingTest(unittest.TestCase):
    def test_refuses_unpinned_endpoint_and_wrong_database(self):
        config = {"host": "other.psdb.cloud", "replay": {"user": "fixture", "password": "fixture"}}
        with self.assertRaisesRegex(deploy.Refused, "unexpected_mirror_endpoint"):
            deploy.connection(config, "replay")
        with patch.object(deploy, "MIRROR_HOST_SHA", hashlib.sha256(config["host"].encode()).hexdigest()):
            env = deploy.connection(config, "replay")
        self.assertEqual((env["PGDATABASE"], env["PGSSLMODE"]), ("postgres", "verify-full"))
        with patch.object(deploy, "sql", return_value="nntunev2_staging|t"):
            with self.assertRaisesRegex(deploy.Refused, "unexpected_mirror_database"):
                deploy.mirror_state(env)

    def test_plan_and_stale_apply_do_not_write_mirror_or_install(self):
        with tempfile.TemporaryDirectory() as work:
            config = Mock()
            config.lstat.return_value = SimpleNamespace(st_uid=0, st_mode=0o600)
            config.is_symlink.return_value = False
            config.read_bytes.return_value = b"{}"
            envs = [{"PGUSER": "migrator"}, {"PGUSER": "replay"}]
            with (
                patch.object(deploy, "DEPLOY", Path(work)), patch.object(deploy, "CONFIG", config),
                patch.object(deploy, "revision") as revision, patch.object(deploy, "unit_off", return_value=True),
                patch.object(deploy, "check_credentials"),
                patch.object(deploy, "applier_locks", return_value=contextlib.nullcontext()),
                patch.object(deploy, "connection", side_effect=envs * 5),
                patch.object(deploy, "mirror_layout", return_value="row"),
                patch.object(deploy, "mirror_state", return_value="absent"),
                patch.object(deploy, "source_state", return_value=deploy.BASELINE),
                patch.object(deploy, "runtime_role", return_value="replay"),
                patch.object(deploy, "sql", side_effect=lambda env, statement, **_:
                             "f" if "updated_at >" in statement else "migrator"),
                patch.object(deploy, "settled", return_value=0),
                patch.object(deploy, "migrate") as migrate, patch.object(deploy, "install") as install,
                patch.object(deploy, "stop") as stop,
            ):
                revision.return_value = INSTALLED.get
                deploy.run(f"plan {'a' * 40}")
                digest = (Path(work) / "plan.sha256").read_text().split()[1]
                self.assertEqual(len(digest), 64)
                with self.assertRaisesRegex(deploy.Refused, "stale_plan"):
                    deploy.run(f"apply {'a' * 40} {'b' * 64}")
                # A stop withdraws the plan, so an apply queued behind it refuses.
                deploy.run(f"rollback {'a' * 40}")
                with self.assertRaisesRegex(deploy.Refused, "stale_plan"):
                    deploy.run(f"apply {'a' * 40} {digest}")
                # Nor once a later plan of the same state is issued.
                deploy.run(f"plan {'a' * 40}")
                with self.assertRaisesRegex(deploy.Refused, "stale_plan"):
                    deploy.run(f"apply {'a' * 40} {digest}")
                revision.return_value = {deploy.SELF: b"main moved the command"}.get
                for request in (f"plan {'a' * 40}", f"apply {'a' * 40} {'b' * 64}", f"mirror-plan {'a' * 40}"):
                    with self.assertRaisesRegex(deploy.Refused, "installed_command_differs_from_main"):
                        deploy.run(request)
                deploy.run(f"rollback {'a' * 40}")
                self.assertEqual(stop.call_count, 2)
                self.assertEqual(revision.call_count, 8)
                migrate.assert_not_called()
                install.assert_not_called()

    def test_first_cycle_timeout_leaves_the_service_running(self):
        def systemctl(*args, **_):
            return b"ActiveState=activating\nUnitFileState=static\nJob=7\n" if args[1] == "show" else b""

        with tempfile.TemporaryDirectory() as code, patch.object(deploy, "CODE", Path(code)), \
                patch.object(deploy, "DEPLOY", Path(code)), patch.object(deploy, "publish"), \
                patch.object(deploy, "START_TIMEOUT", 0), patch.object(deploy.time, "sleep"), \
                patch.object(deploy, "command", side_effect=systemctl):
            (Path(code) / deploy.ARMED).touch()
            with self.assertRaisesRegex(deploy.FirstCycleRunning, "first_cycle_still_running"):
                deploy.install(lambda name: b"", {}, None)

        with tempfile.TemporaryDirectory() as work:
            config = Mock()
            config.lstat.return_value = SimpleNamespace(st_uid=0, st_mode=0o600)
            config.is_symlink.return_value = False
            config.read_bytes.return_value = b"{}"
            for failure, stopped in ((deploy.FirstCycleRunning("first_cycle_still_running"), False),
                                     (deploy.Refused("first_cycle_not_committed"), True)):
                with (
                    patch.object(deploy, "DEPLOY", Path(work)), patch.object(deploy, "CONFIG", config),
                    patch.object(deploy, "revision", return_value=INSTALLED.get),
                    patch.multiple(deploy, check_credentials=DEFAULT, mirror_entries=DEFAULT, migrate=DEFAULT,
                                   unit_off=Mock(return_value=True), pending_titles=Mock(return_value=None),
                                   applier_locks=Mock(return_value=contextlib.nullcontext()),
                                   mirror_plan=Mock(return_value={"record": [], "apply": []}),
                                   runtime_role=Mock(return_value="replay"), sql=Mock(return_value="migrator"),
                                   settled=Mock(return_value=0)),
                    patch.object(deploy, "connection", side_effect=[{"PGUSER": "migrator"}, {"PGUSER": "replay"}] * 2),
                    patch.object(deploy, "mirror_layout", return_value="row"),
                    patch.object(deploy, "mirror_state", return_value="190836|31|digest"),
                    patch.object(deploy, "source_state", return_value="190836|31|digest"),
                    patch.object(deploy, "install", side_effect=failure), patch.object(deploy, "stop") as stop,
                    patch.object(deploy, "command") as command,
                ):
                    deploy.run(f"plan {'a' * 40}")
                    digest = (Path(work) / "plan.sha256").read_text().split()[1]
                    with self.assertRaisesRegex(deploy.Refused, str(failure)):
                        deploy.run(f"apply {'a' * 40} {digest}")
                    self.assertEqual(stop.called, stopped)
                    command.assert_not_called()

    def test_a_stop_during_apply_wins_and_the_timer_stays_off(self):
        config = Mock()
        config.lstat.return_value = SimpleNamespace(st_uid=0, st_mode=0o600)
        config.is_symlink.return_value = False
        config.read_bytes.return_value = b"{}"
        # A stop lands during apply's checks, or while the first cycle runs and holds the deploy lock.
        for where, stops, migrated in (("checks", 1, False), ("install", 2, True)):
            work = tempfile.mkdtemp()
            self.addCleanup(shutil.rmtree, work)
            applying = []
            def stop_at(here):
                def stopping(*_):
                    if here == where and applying:
                        deploy.run(f"rollback {'a' * 40}")
                return stopping
            with (
                patch.object(deploy, "DEPLOY", Path(work)), patch.object(deploy, "CONFIG", config),
                patch.object(deploy, "revision", return_value=INSTALLED.get),
                patch.multiple(deploy, check_credentials=DEFAULT, mirror_entries=DEFAULT,
                               unit_off=Mock(return_value=True), pending_titles=Mock(side_effect=stop_at("checks")),
                               applier_locks=Mock(return_value=contextlib.nullcontext()),
                               mirror_plan=Mock(return_value={"record": [], "apply": []}),
                               runtime_role=Mock(return_value="replay"), sql=Mock(return_value="migrator"),
                               settled=Mock(return_value=0)),
                patch.object(deploy, "connection", side_effect=[{"PGUSER": "migrator"}, {"PGUSER": "replay"}] * 2),
                patch.object(deploy, "mirror_layout", return_value="row"),
                patch.object(deploy, "mirror_state", side_effect=["190836|31|digest", "190836|31|digest",
                                                                  "190837|31|next"]),
                patch.object(deploy, "source_state", side_effect=lambda remote: remote),
                patch.object(deploy, "migrate") as migrate,
                patch.object(deploy, "install", side_effect=stop_at("install")), patch.object(deploy, "stop") as stop,
                patch.object(deploy, "command") as command,
            ):
                deploy.run(f"plan {'a' * 40}")
                digest = (Path(work) / "plan.sha256").read_text().split()[1]
                applying.append(True)
                with self.assertRaisesRegex(deploy.Refused, "stopped_during_apply"):
                    deploy.run(f"apply {'a' * 40} {digest}")
                self.assertEqual(stop.call_count, stops)
                self.assertEqual(migrate.called, migrated)
                command.assert_not_called()

    def test_titles_need_an_approval_and_a_fresh_matching_capacity_proof(self):
        planned = "c" * 40
        approvals, files, store = [], {deploy.CAPACITY: None}, {"installed": False, "published": True}
        def read(path):
            if path == deploy.APPROVALS:
                return json.dumps({"approvals": approvals}).encode()
            if path == deploy.CAPACITY:
                if files[path] is None:
                    raise deploy.Refused("git_failed")
                return files[path].encode()
            return INSTALLED.get(path, b"job code")
        titles = {"checkpoint": "190900|31|" + "a" * 64, "titles": 2, "title_bytes": 180, "title_digest": "e" * 64}
        live = {"database": "postgres", "database_bytes": 28 << 30, "mb_track_bytes": 10 << 30,
                "archiver_failing": False, "inactive_slots": 0, "read_at": NOW}
        mirror = {"sessions": 0, "now": NOW - 1000, "writes": 7, "tracked": "on", "local": None}
        def sql(env, statement, **_):
            if "pg_stat_activity" in statement:
                return f"{mirror['sessions']}|{mirror['now']}|{mirror['writes']}|{mirror['tracked']}"
            return json.dumps(live) if "json_build_object" in statement else "migrator"
        def install(read, runtime, granted):
            store["installed"] = granted
        pending = {"record": [], "apply": [("0105_mb_track_title.sql", "1" * 64)]}
        work = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, work)
        config = Mock()
        config.lstat.return_value = SimpleNamespace(st_uid=0, st_mode=0o600)
        config.is_symlink.return_value = False
        config.read_bytes.return_value = pinned = json.dumps({"volume_identity": PIN}).encode()
        with (
            patch.object(deploy, "DEPLOY", Path(work)), patch.object(deploy, "CONFIG", config),
            patch.object(deploy, "revision", return_value=read),
            patch.multiple(deploy, check_credentials=DEFAULT, mirror_entries=DEFAULT,
                           unit_off=Mock(return_value=True), pending_titles=Mock(side_effect=lambda local, env: dict(titles)),
                           runtime_role=Mock(return_value="replay"), sql=Mock(side_effect=sql),
                           command=Mock(side_effect=lambda *args, **_: b"LoadState=not-found\n" if "--property=LoadState" in args
                                        else b""),
                           connection=Mock(side_effect=lambda config, role: {"PGUSER": role}),
                           source_state=Mock(side_effect=lambda remote: mirror["local"] or remote),
                           mirror_plan=Mock(side_effect=lambda env, entries: pending),
                           # A granted cycle publishes titles and replays nothing, so the mirror stays put.
                           mirror_layout=Mock(return_value="row"),
                           mirror_state=Mock(return_value="190900|31|a"),
                           titles_confirmed=Mock(return_value=True),
                           titles_published=Mock(side_effect=lambda: store["published"])),
            patch.object(deploy, "migrate") as migrate, patch.object(deploy, "install", side_effect=install),
            patch.object(deploy, "stop") as stop,
            patch.object(deploy, "APPLIER_LOCKS", (Path(work) / "replay.lock", Path(work) / "absent" / "refresh.lock")),
            patch("builtins.print") as printed,
        ):
            with (Path(work) / "replay.lock").open("a") as held:
                deploy.fcntl.flock(held, deploy.fcntl.LOCK_EX)
                with self.assertRaisesRegex(deploy.Refused, "applier_running"):
                    deploy.run(f"plan {planned}")
            with self.assertRaisesRegex(deploy.Refused, "mirror_migration_pending"):
                deploy.run(f"plan {planned}")
            pending = {"record": [], "apply": []}
            # A release starts from equal checkpoints: a packet the mirror lacks would go first, outside the report.
            mirror["local"] = "190901|31|b"
            with self.assertRaisesRegex(deploy.Refused, "checkpoints_differ"):
                deploy.run(f"plan {planned}")
            mirror["local"] = None
            deploy.run(f"plan {planned}")
            shown = json.loads(printed.call_args_list[-2].args[0])
            self.assertEqual(shown, {**titles, "ref": planned, "job_code": deploy.job_code(read)})
            approval = {"mode": "titles", "plan": titles["title_digest"], "ref": planned, "verdict": "approve",
                        "model": "m", "reference": "r"}
            def apply(ref="a" * 40):
                deploy.run(f"plan {ref}")
                digest = printed.call_args.args[0].split()[-1]
                deploy.run(f"apply {ref} {digest}")
            report = preflight_report(shown)
            cases = (
                ([{**approval, "mode": "mirror-apply"}, {**approval, "plan": "f" * 64}], report,
                 "titles_not_approved_on_main"),
                ([approval], None, "capacity_proof_missing"),
                ([approval], "{", "capacity_proof_malformed"),
                ([approval], {**report, "verdict": "refuse"}, "capacity_proof_malformed"),
                ([approval], preflight_report(shown, volume=None), "capacity_proof_malformed"),
                ([approval], preflight_report(shown, volume__used_bytes="29"), "capacity_proof_malformed"),
                ([approval], preflight_report(shown, mirror__read_at=NOW - deploy.EVIDENCE_AGE - 120,
                                              volume__read_at=NOW - deploy.EVIDENCE_AGE - 60), "stale_evidence"),
                ([approval], preflight_report(shown, volume__read_at=NOW - 60 - deploy.EVIDENCE_SKEW - 1),
                 "unpaired_evidence"),
                ([approval], preflight_report(shown, volume__database="another-database"), "unexpected_volume"),
                ([approval], preflight_report(shown, volume__identity="f" * 64), "unexpected_volume"),
                # An older preflight's report never named its organization.
                ([approval], {**report, "volume": {key: value for key, value in report["volume"].items()
                                                   if key != "identity"}}, "capacity_proof_malformed"),
                ([approval], preflight_report(shown, mirror__pinned_host=False), "unexpected_mirror_endpoint"),
                ([approval], preflight_report({**shown, "title_digest": "f" * 64}), "capacity_proof_mismatch"),
                ([approval], preflight_report({**shown, "checkpoint": "190899|31|" + "a" * 64}),
                 "capacity_proof_mismatch"),
                ([approval], preflight_report({**shown, "job_code": "0" * 64}), "capacity_proof_mismatch"),
                ([{**approval, "ref": "d" * 40}], report, "capacity_proof_mismatch"),
                ([approval], preflight_report(shown, volume__used_bytes=(50 << 30) - (30 << 30) - 720 + 1),
                 "insufficient_mirror_headroom"),
            )
            for listed, proof, reason in cases:
                approvals[:] = listed
                files[deploy.CAPACITY] = proof if proof is None or isinstance(proof, str) else json.dumps(proof)
                with self.assertRaisesRegex(deploy.Refused, reason, msg=reason):
                    apply()
                migrate.assert_not_called()
            approvals[:] = [approval]
            files[deploy.CAPACITY] = json.dumps(report)
            for unpinned in (b"{}", b'{"volume_identity": ""}', b'{"volume_identity": null}'):
                config.read_bytes.return_value = unpinned
                with self.assertRaisesRegex(deploy.Refused, "volume_unpinned"):
                    apply()
            config.read_bytes.return_value = pinned
            migrate.assert_not_called()
            files[deploy.CAPACITY] = json.dumps(preflight_report(shown, volume__used_bytes=(50 << 30) - (30 << 30) - 720))
            live["database_bytes"] += 1
            with self.assertRaisesRegex(deploy.Refused, "insufficient_mirror_headroom"):
                apply()
            live["database_bytes"] -= 1
            store["published"] = False
            with self.assertRaisesRegex(deploy.Refused, "titles_not_published"):
                apply()
            stop.assert_called_once_with()
            # That apply wrote. A retry needs a report read once the mirror settled again: not while a session
            # of the replay role still writes, nor before the plan that found none, nor before a later run.
            store.update(installed=False, published=True)
            room = (50 << 30) - (30 << 30) - 720
            during = preflight_report(shown, mirror__read_at=NOW - 500, volume__read_at=NOW - 490,
                                      volume__used_bytes=room)
            files[deploy.CAPACITY] = json.dumps(during)
            mirror.update(sessions=1)
            with patch.object(deploy.time, "sleep"), self.assertRaisesRegex(deploy.Refused, "replay_still_writing"):
                apply()
            mirror.update(sessions=0, tracked="off")
            with self.assertRaisesRegex(deploy.Refused, "write_counts_untracked"):
                apply()
            mirror.update(now=NOW - 450, tracked="on")
            with self.assertRaisesRegex(deploy.Refused, "stale_evidence"):
                apply()
            after = preflight_report(shown, mirror__read_at=NOW - 150, volume__read_at=NOW - 140,
                                     volume__used_bytes=room)
            files[deploy.CAPACITY] = json.dumps(after)
            # A hand run that succeeded since wrote rows, so the mirror counts more writes.
            mirror.update(now=NOW - 440, writes=9)
            with self.assertRaisesRegex(deploy.Refused, "stale_evidence"):
                apply()
            self.assertFalse(store["installed"])
            self.assertEqual(json.loads((Path(work) / deploy.QUIET).read_text())["since"], NOW - 440)
            files[deploy.CAPACITY] = json.dumps(preflight_report(shown, mirror__read_at=NOW - 100,
                                                                 volume__read_at=NOW - 90, volume__used_bytes=room))
            mirror.update(now=NOW - 50)
            apply()
            self.assertEqual(store["installed"], {**titles, "ref": "a" * 40, "job_code": shown["job_code"]})

    def test_the_timer_waits_for_a_reported_cycle_past_the_seed(self):
        seed = "190836|31|" + "a" * 64
        root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, root)
        code, units, work = root / "code", root / "units", root / "deploy"
        units.mkdir()
        work.mkdir()
        host = {"mirror": seed, "store": seed, "titles": "unchecked", "feed": 190838, "start": "runs",
                "timer": "disabled", "journal": [], "cycles": 0, "verbs": [], "enabled": []}
        titles = {"checkpoint": seed, "titles": 2, "title_bytes": 180, "title_digest": "e" * 64}
        def cycle():
            # As the job does: a granted run publishes its titles and replays nothing; any other run replays.
            report = {"job": "mb-live-replay", "applied": 0}
            if (code / deploy.GRANT).exists():
                host["titles"] = "published"
            else:
                for number in range(int(host["mirror"].split("|")[0]) + 1, host["feed"] + 1):
                    host["mirror"] = host["store"] = f"{number}|31|{'b' * 64}"
                    report["applied"] += 1
            host["cycles"] += 1
            host["journal"].append(json.dumps(report))
        def command(*args, **_):
            if args[0] == "journalctl":
                if "--show-cursor" in args:
                    return f"-- cursor: {len(host['journal'])}\n".encode()
                self.assertIn("--boot", args)
                after, = (int(arg.removeprefix("--after-cursor=")) for arg in args if arg.startswith("--after-cursor="))
                return "".join(f"{line}\n" for line in host["journal"][after:]).encode()
            verb = args[1]
            if verb == "show":
                return (b"ActiveState=active\nUnitFileState=enabled\nJob=\n" if args[-1] == deploy.TIMER and
                        host["timer"] == "enabled" else b"ActiveState=inactive\nUnitFileState=static\nJob=\n")
            host["verbs"].append(verb)
            if verb == "start":
                # systemd logs each start under the unit as well; only a cycle that runs adds the job's report.
                host["journal"].append(f"{'Starting' if host['start'] == 'runs' else 'Dependency failed for'} "
                                       f"{deploy.SERVICE} - Apply signed MusicBrainz Live Data Feed packets...")
                if host["start"] == "runs":
                    cycle()
            elif verb in ("enable", "disable"):
                host["timer"] = f"{verb}d"
            if verb == "enable":
                host["enabled"].append((host["mirror"], host["store"], host["cycles"]))
            return b""
        real_publish = deploy.publish
        def publish(path, *rest):
            if root in path.parents:
                real_publish(path, *rest)
        config = Mock()
        config.lstat.return_value = SimpleNamespace(st_uid=0, st_mode=0o600)
        config.is_symlink.return_value = False
        config.read_bytes.return_value = b"{}"
        with (
            patch.multiple(deploy, DEPLOY=work, CODE=code, UNITS=units, CONFIG=config, check_credentials=DEFAULT,
                           mirror_entries=DEFAULT, migrate=DEFAULT,
                           revision=Mock(return_value=lambda path: INSTALLED.get(path, b"job code")),
                           applier_locks=Mock(return_value=contextlib.nullcontext()),
                           mirror_plan=Mock(return_value={"record": [], "apply": []}),
                           connection=Mock(side_effect=lambda config, role: {"PGHOST": "mirror",
                                                                             "PGDATABASE": "postgres", "PGUSER": role}),
                           mirror_layout=Mock(return_value="row"),
                           mirror_state=Mock(side_effect=lambda env: host["mirror"]),
                           source_state=Mock(side_effect=lambda remote: host["store"]),
                           pending_titles=Mock(side_effect=lambda local, env: None if host["titles"] == "published"
                                               else dict(titles)),
                           titles_confirmed=Mock(return_value=True),
                           titles_published=Mock(side_effect=lambda: host["titles"] == "published"),
                           approved=Mock(return_value=True), capacity=Mock(return_value="a" * 40),
                           runtime_role=Mock(return_value="replay"), sql=Mock(return_value="migrator"),
                           settled=Mock(return_value=0), command=Mock(side_effect=command),
                           publish=Mock(side_effect=publish)),
            patch.object(deploy.time, "sleep"), patch("builtins.print") as printed,
        ):
            def release():
                deploy.run(f"plan {'a' * 40}")
                deploy.run(f"apply {'a' * 40} {printed.call_args.args[0].split()[-1]}")
            # A title release at the seed publishes the titles with packets waiting, replays none, and stops.
            with self.assertRaisesRegex(deploy.Refused, "first_cycle_not_committed"):
                release()
            self.assertEqual((host["titles"], host["mirror"], host["store"]), ("published", seed, seed))
            self.assertEqual((host["timer"], host["verbs"][-3:]), ("disabled", ["start", "disable", "stop"]))
            self.assertFalse((code / deploy.GRANT).exists())
            # A plain release then runs an ordinary cycle. With no newer packet it stays at the seed and stops too.
            host["feed"] = 190836
            with self.assertRaisesRegex(deploy.Refused, "first_cycle_not_committed"):
                release()
            self.assertEqual((host["mirror"], host["timer"], host["cycles"]), (seed, "disabled", 2))
            # Its retry replays past the seed, and the timer starts only once both checkpoints match there.
            host["feed"] = 190838
            release()
            caught_up = f"190838|31|{'b' * 64}"
            self.assertEqual((host["timer"], host["verbs"][-3:]), ("enabled", ["start", "clean", "enable"]))
            self.assertEqual(host["enabled"], [(caught_up, caught_up, 3)])
            self.assertEqual(printed.call_args.args[0], "staging timer enabled after first cycle at 190838")
            # A later release whose start fails on a dependency runs no cycle. Its checkpoints match past the seed,
            # and only the missing report refuses it.
            deploy.run(f"rollback {'a' * 40}")
            host["start"] = "dependency"
            with self.assertRaisesRegex(deploy.Refused, "first_cycle_did_not_run"):
                release()
            self.assertEqual((host["timer"], host["verbs"][-3:], len(host["enabled"])),
                             ("disabled", ["start", "disable", "stop"], 1))
            self.assertFalse((code / deploy.GRANT).exists())
            # A retry runs a cycle with nothing newer to replay; it reported, so the timer starts again.
            host["start"] = "runs"
            release()
            self.assertEqual((host["timer"], host["enabled"][-1]), ("enabled", (caught_up, caught_up, 4)))
            # The store already said published before this recheck. The mirror must now agree.
            deploy.run(f"rollback {'a' * 40}")
            deploy.pending_titles.side_effect = lambda local, env: dict(titles, checkpoint=local)
            deploy.titles_confirmed.return_value = False
            with self.assertRaisesRegex(deploy.Refused, "titles_not_published"):
                release()
            self.assertEqual(host["timer"], "disabled")

    def test_only_the_first_cycle_of_apply_holds_the_title_grant(self):
        code = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, code)
        grant, armed, seen, locked = code / deploy.GRANT, code / deploy.ARMED, [], []
        titles = {"checkpoint": "c", "titles": 2, "title_bytes": 180, "title_digest": "e" * 64, "ref": "r",
                  "job_code": "j"}
        runtime = {"PGHOST": "mirror", "PGDATABASE": "postgres", "PGUSER": "replay"}
        published, locked_writes = [], []
        def publish(path, content, mode=0o644):
            published.append(path)
            locked_writes.append(stop_lock_held())
            if path == grant:
                path.write_bytes(content)
        def systemctl(*args, outcome=None, **_):
            if args[0] == "journalctl":
                return b"-- cursor: s=0\n" if "--show-cursor" in args else b'{"job": "mb-live-replay", "applied": 0}\n'
            if args[1] == "daemon-reload":
                locked_writes.append(stop_lock_held())
            if args[1] == "start":
                self.assertEqual(args[2:], ("--no-block", deploy.SERVICE))
                seen.append(json.loads(grant.read_text()) if grant.exists() else None)
                locked.append(stop_lock_held())
                if outcome == "stopped":
                    armed.unlink()
            if args[1] == "show":
                return {"failed": b"ActiveState=failed\nUnitFileState=static\nJob=\n",
                        "running": b"ActiveState=activating\nUnitFileState=static\nJob=9\n"}.get(
                    outcome, b"ActiveState=inactive\nUnitFileState=static\nJob=\n")
            return b""
        def stop_lock_held():
            with (code / "stop.lock").open("a") as probe:
                try:
                    deploy.fcntl.flock(probe, deploy.fcntl.LOCK_EX | deploy.fcntl.LOCK_NB)
                except BlockingIOError:
                    return True
                return False
        with patch.object(deploy, "CODE", code), patch.object(deploy, "DEPLOY", code), \
                patch.object(deploy, "START_TIMEOUT", 0), patch.object(deploy.time, "sleep"):
            # A stop before the install writes nothing; the install writes all and queues its cycle under the lock.
            for granted, outcome, raised, stopped in (
                    (titles, None, "stopped_during_apply", "before"),
                    (titles, None, None, None),
                    (titles, "failed", "first_cycle_failed", None),
                    (titles, "running", "first_cycle_still_running", None),
                    (titles, "stopped", "stopped_during_apply", None),
                    (None, None, None, None)):
                grant.write_text("left by an interrupted apply")
                published.clear()
                if stopped == "before":
                    armed.unlink(missing_ok=True)
                else:
                    armed.touch()
                with patch.object(deploy, "command", side_effect=lambda *a, **k: systemctl(*a, outcome=outcome, **k)), \
                        patch.object(deploy, "publish", side_effect=publish):
                    if raised:
                        with self.assertRaisesRegex(deploy.Refused, raised):
                            deploy.install(lambda name: b"", runtime, granted)
                    else:
                        deploy.install(lambda name: b"", runtime, granted)
                self.assertFalse(grant.exists())
                self.assertEqual(published == [], stopped == "before")
            expected = {"title_digest": "e" * 64, "titles": 2, "title_bytes": 180, "target": ["mirror", "postgres"]}
            self.assertEqual([None if g is None else {k: g[k] for k in expected} for g in seen],
                             [expected] * 4 + [None])
            self.assertTrue(all(NOW < g["expires"] <= time.time() + 60 for g in seen[:4]))
            # A stop takes the same lock, so it either finds no start queued or stops the one that is.
            self.assertEqual(locked, [True] * 5)
            self.assertTrue(locked_writes and all(locked_writes))
            grant.write_text("{}")
            with patch.object(deploy, "command"):
                deploy.stop()
            self.assertFalse(grant.exists())

    def test_a_stop_voids_every_plan_issued_before_or_during_it(self):
        config = Mock()
        config.lstat.return_value = SimpleNamespace(st_uid=0, st_mode=0o600)
        config.is_symlink.return_value = False
        config.read_bytes.return_value = b"{}"
        work = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, work)
        with (
            patch.object(deploy, "DEPLOY", Path(work)), patch.object(deploy, "CONFIG", config),
            patch.object(deploy, "revision", return_value=INSTALLED.get),
            patch.multiple(deploy, check_credentials=DEFAULT, mirror_entries=DEFAULT, migrate=DEFAULT, install=DEFAULT,
                           stop=DEFAULT, command=DEFAULT, unit_off=Mock(return_value=True), pending_titles=Mock(return_value=None),
                           applier_locks=Mock(return_value=contextlib.nullcontext()),
                           mirror_plan=Mock(return_value={"record": [], "apply": []}),
                           runtime_role=Mock(return_value="replay"), sql=Mock(return_value="migrator"),
                           settled=Mock(return_value=0), source_state=Mock(side_effect=lambda remote: remote),
                           connection=Mock(side_effect=lambda config, role: {"PGUSER": role}),
                           mirror_layout=Mock(return_value="row"),
                           mirror_state=Mock(side_effect=lambda env: "190900|31|b" if deploy.install.called
                                             else "190836|31|a")),
            patch("builtins.print") as printed,
        ):
            def plan():
                deploy.run(f"plan {'a' * 40}")
                return printed.call_args.args[0].split()[-1]
            def rollback():
                deploy.run(f"rollback {'a' * 40}")
            # A stop while the plan reads the mirror: the plan issues nothing an apply could use.
            deploy.settled.side_effect = lambda *_: rollback() or 0
            with self.assertRaisesRegex(deploy.Refused, "stopped_during_plan"):
                plan()
            deploy.settled.side_effect = None
            self.assertFalse((Path(work) / "plan.sha256").exists())
            # A stop that lands while an apply waits to arm withdraws the plan that apply carries.
            digest, stopping, landed = plan(), deploy.stopping, []
            def queued():
                if not landed:
                    landed.append(True)
                    rollback()
                return stopping()
            with patch.object(deploy, "stopping", side_effect=queued), \
                    self.assertRaisesRegex(deploy.Refused, "stale_plan"):
                deploy.run(f"apply {'a' * 40} {digest}")
            deploy.migrate.assert_not_called()
            # A fresh plan after the stop goes through.
            deploy.run(f"apply {'a' * 40} {plan()}")
            deploy.migrate.assert_called_once()
            self.assertEqual(deploy.stop.call_count, 2)

    def test_a_write_starts_under_the_stop_lock_and_a_stop_does_not_wait_for_it(self):
        work = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, work)
        started, spawned, popen, gate = [], threading.Event(), deploy.subprocess.Popen, work / "gate"
        os.mkfifo(gate)
        def release():
            # Should the test fail with the write still waiting, the gate opens, so its shell does not outlive it.
            with contextlib.suppress(OSError):
                os.close(os.open(gate, os.O_WRONLY | os.O_NONBLOCK))
        self.addCleanup(release)
        def spawn(*args, **kwargs):
            with (work / "stop.lock").open("a") as probe:
                try:
                    deploy.fcntl.flock(probe, deploy.fcntl.LOCK_EX | deploy.fcntl.LOCK_NB)
                except BlockingIOError:
                    started.append("under the stop lock")
                else:
                    started.append("unlocked")
            try:
                return popen(*args, **kwargs)
            finally:
                spawned.set()
        with patch.object(deploy, "DEPLOY", work), patch.object(deploy, "stop"), patch("builtins.print"), \
                patch.object(deploy.subprocess, "Popen", side_effect=spawn):
            with self.assertRaisesRegex(deploy.Refused, "stopped_during_apply"):
                deploy.command("true", begin=deploy.unstopped("stopped_during_apply"))
            self.assertEqual(started, [], "nothing starts before the dispatch arms")
            (work / deploy.ARMED).touch()
            # The write commits only once the test opens the gate, so the stop must finish while it is under way.
            output = []
            write = ("sh", "-c", 'read go < "$0"; echo committed', str(gate))
            writer = threading.Thread(daemon=True, target=lambda: output.append(
                deploy.command(*write, begin=deploy.unstopped("stopped_during_apply"))))
            writer.start()
            self.assertTrue(spawned.wait(10), "the write never started")
            stop = threading.Thread(daemon=True, target=deploy.run, args=(f"rollback {'a' * 40}",))
            stop.start()
            stop.join(10)
            self.assertFalse(stop.is_alive(), "the stop waited for the write")
            self.assertTrue(writer.is_alive())
            with gate.open("w") as go:
                go.write("go\n")
            writer.join(10)
            self.assertEqual(output, [b"committed\n"], "a write under way runs to its end")
            with self.assertRaisesRegex(deploy.Refused, "stopped_during_apply"):
                deploy.command("true", begin=deploy.unstopped("stopped_during_apply"))
            self.assertEqual(started, ["under the stop lock"])

    def test_a_stop_voids_mirror_plans_and_starts_no_further_migration(self):
        entries = [("0001_mb_mirror.sql", "1" * 64), ("0064_mb_cc0_refresh_state.sql", "2" * 64)]
        ledger, approvals, stop_in = [], [], []
        def read(path):
            if path == deploy.APPROVALS:
                return json.dumps({"approvals": approvals}).encode()
            return INSTALLED.get(path, b"runner")
        def sql(env, statement, **_):
            if "current_user;" in statement:
                return "migrator"
            if "to_regclass" in statement:
                return f"{'t' if ledger else 'f'}|1|{deploy.MIRROR_SCHEMA[entries[1][0]]}|1|1"
            return "\n".join(" ".join(row) for row in ledger)
        def runner(read, ref, env, file, record_only, *_):
            if file in stop_in:
                rollback()
            ledger.append(next(entry for entry in entries if entry[0] == file))
        def rollback():
            deploy.run(f"rollback {'a' * 40}")
        config = Mock()
        config.lstat.return_value = SimpleNamespace(st_uid=0, st_mode=0o600)
        config.is_symlink.return_value = False
        config.read_bytes.return_value = b"{}"
        work = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, work)
        planned = deploy.mirror_plan
        with (
            patch.object(deploy, "DEPLOY", Path(work)), patch.object(deploy, "CONFIG", config),
            patch.object(deploy, "revision", return_value=read),
            patch.multiple(deploy, mirror_entries=Mock(return_value=entries), unit_off=Mock(return_value=True),
                           mirror_layout=Mock(return_value="row"),
                           mirror_state=Mock(return_value="x"), sql=Mock(side_effect=sql), stop=DEFAULT,
                           apply_migration=Mock(side_effect=runner),
                           connection=Mock(side_effect=lambda config, role: {"PGHOST": "mirror", "PGUSER": role}),
                           command=Mock(return_value=b"LoadState=not-found\n"),
                           APPLIER_LOCKS=(Path(work) / "replay.lock", Path(work) / "absent" / "refresh.lock")),
            patch("builtins.print") as printed,
        ):
            def plan():
                deploy.run(f"mirror-plan {'a' * 40}")
                digest = json.loads(printed.call_args.args[0])["plan"]
                approvals.append({"mode": "mirror-record", "plan": digest, "ref": "a" * 40, "verdict": "approve",
                                  "model": "m", "reference": "r"})
                return digest
            def record(digest):
                deploy.run(f"mirror-record {'c' * 40} {digest}")
            # An approved plan issued before a stop records nothing after it.
            digest = plan()
            rollback()
            with self.assertRaisesRegex(deploy.Refused, "stale_plan"):
                record(digest)
            # A plan still running when the stop came issues nothing.
            with patch.object(deploy, "mirror_plan", side_effect=lambda *args: rollback() or planned(*args)), \
                    self.assertRaisesRegex(deploy.Refused, "stopped_during_plan"):
                plan()
            self.assertFalse((Path(work) / deploy.MIRROR_RECEIPT).exists())
            self.assertEqual(ledger, [])
            # A stop while the first migration runs: it commits, and the second never starts.
            digest = plan()
            stop_in.append(entries[0][0])
            with self.assertRaisesRegex(deploy.Refused, "stopped_during_mirror_step"):
                record(digest)
            self.assertEqual(ledger, entries[:1])
            # A fresh plan after the stop records the rest.
            stop_in.clear()
            record(plan())
            self.assertEqual(ledger, entries)

    def test_pending_titles_count_copy_bytes_and_digest(self):
        self.assertEqual(deploy.TITLE_CAP, live_replay.MAX_BACKFILL)
        work = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, work)
        release, recording = "0A1B2C3D-0000-4000-8000-00000000000A", "0a1b2c3d-0000-4000-8000-00000000000b"
        db = sqlite3.connect(work / "source.sqlite")
        db.executescript(f"""CREATE TABLE release (id INTEGER PRIMARY KEY, gid TEXT);
            CREATE TABLE recording (id INTEGER PRIMARY KEY, gid TEXT, name TEXT);
            CREATE TABLE medium (id INTEGER PRIMARY KEY, release INTEGER, position INTEGER);
            CREATE TABLE track (id INTEGER PRIMARY KEY, recording INTEGER, medium INTEGER, position INTEGER, name TEXT);
            INSERT INTO release VALUES (1, '{release}');
            INSERT INTO recording VALUES (1, '{recording}', 'Shaved Women');
            INSERT INTO medium VALUES (1, 1, 1);
            INSERT INTO track VALUES (1, 1, 1, 4, 'Tab	here\\back
line'), (2, 1, 1, 3, 'Shaved Women'),
                (3, 1, 1, 2, NULL);""")
        db.commit()
        local = "190900|31|digest"
        def pending(confirmed=False):
            with patch.object(deploy, "WORK", work), patch.object(deploy, "titles_confirmed", return_value=confirmed):
                return deploy.pending_titles(local, {})
        self.assertIsNone(pending(), "a store before format 3 has no titles to publish")
        db.executescript("CREATE TABLE track_title (since INTEGER NOT NULL, state TEXT NOT NULL);"
                         "INSERT INTO track_title VALUES (190899, 'untitled');")
        self.assertIsNone(pending(), "an unnamed track publishes nothing")
        db.execute("UPDATE track SET name='Shaved Women (John Peel session 28/3/79)' WHERE id=3")
        db.commit()
        lines = (f"{release.lower()}\t{recording}\t1\t2\tShaved Women (John Peel session 28/3/79)\n"
                 f"{release.lower()}\t{recording}\t1\t4\tTab\\there\\\\back\\nline\n").encode()
        expected = {"checkpoint": local, "titles": 2, "title_bytes": len(lines),
                    "title_digest": hashlib.sha256(local.encode() + lines).hexdigest()}
        self.assertEqual(pending(), expected)
        with patch.object(deploy, "TITLE_CAP", len(lines) + (1 << 20) - 1):
            with self.assertRaisesRegex(deploy.Refused, "title_backfill_too_large"):
                pending()
        full = SimpleNamespace(f_bavail=2 * len(lines) - 1, f_frsize=1)
        with patch.object(deploy.os, "statvfs", return_value=full):
            with self.assertRaisesRegex(deploy.Refused, "insufficient_host_headroom"):
                pending()
        db.execute("UPDATE track_title SET state='published'")
        db.commit()
        self.assertEqual(pending(), expected, "an older publication needs the same protected check")
        self.assertIsNone(pending(confirmed=True))
        db.execute("UPDATE track SET name=NULL WHERE id=3")
        db.commit()
        db.close()
        with self.assertRaisesRegex(deploy.Refused, "track_titles_unnamed"):
            pending()

    def test_titles_clear_waits_out_long_statements_and_a_retry_finishes_after_any_failure(self):
        root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, root)
        deploy_dir, work = root / "deploy", root / "work"
        deploy_dir.mkdir()
        work.mkdir()
        (deploy_dir / deploy.ARMED).touch()
        remote = f"190900|31|{'d' * 64}"
        with sqlite3.connect(work / "source.sqlite") as db:
            db.executescript(f"""CREATE TABLE state (seq INTEGER, digest TEXT, timestamp TEXT, sql TEXT);
                INSERT INTO state VALUES (190900, '{'d' * 64}', 't', NULL);
                CREATE TABLE track (id INTEGER PRIMARY KEY, recording INTEGER, medium INTEGER, position INTEGER,
                                    name TEXT);
                INSERT INTO track VALUES (1, 1, 1, 1, 'A recording (2009 remaster)');
                CREATE TABLE track_title (since INTEGER NOT NULL, state TEXT NOT NULL);
                INSERT INTO track_title VALUES (190900, 'published');
                PRAGMA user_version=3;""")
        db.close()
        mirror = {"titles": ["r1\t1\t1\tc1\tA recording (2009 remaster)\n"]}
        # Simulated seconds each statement takes. The server cancels one past the statement_timeout its SQL
        # sets; the client kills psql past the deadline it waits. Nothing commits after either.
        took, killed, ran = {}, [], []
        class Psql:
            def __init__(self, args, **_):
                self.args = args
            def __enter__(self):
                return self
            def __exit__(self, *_):
                pass
            def kill(self):
                killed.append(self.args)
            def communicate(self, data, timeout):
                text = data.decode()
                kind = "copy" if "COPY (" in text else "clear"
                ran.append(kind)
                value, unit = re.search(r"statement_timeout='(\d+)(s|min)'", text).groups()
                limit = int(value) * (60 if unit == "min" else 1)
                if kind == "copy":
                    out = Path(self.args[self.args.index("-o") + 1])
                    out.write_text("cut off\n" * 4)
                if took[kind] > timeout:
                    raise deploy.subprocess.TimeoutExpired(self.args, timeout)
                self.returncode = 3 if took[kind] > limit else 0
                if self.returncode == 0 and kind == "copy":
                    out.write_text("".join(mirror["titles"]))
                elif self.returncode == 0:
                    mirror["titles"] = []
                return b"", b""
        # The deploy disk has `room` bytes beyond what the deploy directory holds when it is set; the store's disk
        # has room for the store once more. A small title cap lets the room an export leaves matter.
        size, cap, room = (work / "source.sqlite").stat().st_size, 1024, [0]
        def store_size():
            return (work / "source.sqlite").stat().st_size
        def used():
            return sum(f.stat().st_size for f in deploy_dir.rglob("*") if f.is_file())
        def leave(extra):
            room[0] = used() + extra
        def free(path):
            return room[0] - used() if path == deploy_dir else store_size()
        def attempt(copy, clear, stop_after_backup=False):
            took.update(copy=copy, clear=clear)
            publish = deploy.publish
            def published(path, *rest):
                publish(path, *rest)
                if stop_after_backup and path.name == "manifest.json":
                    (deploy_dir / deploy.ARMED).unlink()
            with patch.multiple(deploy, DEPLOY=deploy_dir, WORK=work, free=free, TITLE_CAP=cap, publish=published,
                                live_mirror=Mock(return_value={"archiver_failing": False, "inactive_slots": 0})), \
                    patch.object(deploy.subprocess, "Popen", Psql), patch("builtins.print") as printed:
                deploy.clear_titles({}, remote)
            return json.loads(printed.call_args.args[0])
        def store_format():
            with contextlib.closing(sqlite3.connect(work / "source.sqlite")) as db:
                return db.execute("PRAGMA user_version").fetchone()[0]
        # A dispatch died inside a downgrade large enough to spill into the store, leaving a hot journal that no
        # read-only read gets past. The next dispatch rolls it back. Without room for a copy of the store it refuses
        # before it exports anything; with room, its export, cut off at the server's limit, leaves no backup and
        # changes nothing.
        crash = """import os, sqlite3, sys
db = sqlite3.connect(sys.argv[1], isolation_level=None)
db.execute("PRAGMA cache_size=10")
db.execute("BEGIN IMMEDIATE")
db.execute("ALTER TABLE track DROP COLUMN name")
db.execute("CREATE TABLE spill AS WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 100) "
           "SELECT zeroblob(4000) FROM n")
os._exit(0)"""
        deploy.subprocess.run([sys.executable, "-I", "-c", crash, work / "source.sqlite"], check=True)
        with patch.object(deploy, "WORK", work), self.assertRaisesRegex(sqlite3.OperationalError, "readonly"):
            deploy.source_state(remote)
        leave(cap + size)
        with self.assertRaisesRegex(deploy.Refused, "insufficient_host_headroom"):
            attempt(copy=31, clear=1)
        self.assertEqual(ran, [])
        # Room for one export, one backup and the downgrade's journal, and nothing more.
        leave(cap + 2 * size)
        with self.assertRaisesRegex(deploy.Refused, "psql_failed"):
            attempt(copy=deploy.TITLES_STATEMENT_LIMIT + 1, clear=1)
        self.assertEqual((store_format(), len(mirror["titles"]), list(deploy_dir.glob("titles-clear-*"))), (3, 1, []))
        # The retry's headroom does not count that export. A stop that lands while it writes the backup lets the
        # backup finish, and the downgrade refuses.
        with self.assertRaisesRegex(deploy.Refused, "stopped_during_mirror_step"):
            attempt(copy=31, clear=1, stop_after_backup=True)
        (deploy_dir / deploy.ARMED).touch()
        backup, = deploy_dir.glob("titles-clear-*")
        self.assertEqual((store_format(), len(mirror["titles"])), (3, 1))
        # The next retry reuses that backup, so it needs room for an export and the journal, not a second copy of the
        # store. A clear cut off at the limit keeps the titles; the store is at format 2 and the backup holds both.
        leave(cap + store_size())
        with self.assertRaisesRegex(deploy.Refused, "psql_failed"):
            attempt(copy=31, clear=deploy.TITLES_STATEMENT_LIMIT + 1)
        self.assertEqual((store_format(), len(mirror["titles"]), list(deploy_dir.glob("titles-clear-*"))),
                         (2, 1, [backup]))
        manifest = json.loads((backup / "manifest.json").read_text())
        self.assertEqual(hashlib.sha256((backup / "titles.tsv").read_bytes()).hexdigest(), manifest["sha256"])
        with contextlib.closing(sqlite3.connect(backup / "source.sqlite")) as saved:
            self.assertEqual(saved.execute("SELECT name FROM track").fetchall(), [("A recording (2009 remaster)",)])
        # With the backup kept and the store downgraded, a retry needs room for the export alone. A connection
        # that hangs past the server's limit is cut by the client, and nothing commits.
        leave(cap)
        with self.assertRaises(deploy.subprocess.TimeoutExpired):
            attempt(copy=31, clear=10 ** 6)
        self.assertEqual((len(killed), len(mirror["titles"])), (1, 1))
        # A start in this state takes the store back to format 3 with no names. A fresh retry whose statements
        # take nearly the whole limit then finishes with the first backup, and has no room for another copy.
        with contextlib.closing(sqlite3.connect(work / "source.sqlite")) as db:
            db.executescript("""ALTER TABLE track ADD COLUMN name TEXT;
                CREATE TABLE track_title (since INTEGER NOT NULL, state TEXT NOT NULL); PRAGMA user_version=3;""")
        leave(cap + store_size())
        attempt(copy=deploy.TITLES_STATEMENT_LIMIT - 1, clear=deploy.TITLES_STATEMENT_LIMIT - 1)
        self.assertEqual((store_format(), mirror["titles"], list(deploy_dir.glob("titles-clear-*"))), (2, [], [backup]))
        self.assertEqual(json.loads((backup / "manifest.json").read_text()), manifest)
        # A retry after the clear committed, as when the job died before hearing back, keeps that backup.
        attempt(copy=1, clear=1)
        self.assertEqual(list(deploy_dir.glob("titles-clear-*")), [backup])
        # A later backout at this sequence, whose store holds titles the mirror never got, needs room to save the
        # store again, and saves it.
        with contextlib.closing(sqlite3.connect(work / "source.sqlite")) as db:
            db.executescript("""ALTER TABLE track ADD COLUMN name TEXT; UPDATE track SET name = 'Live in Leeds';
                CREATE TABLE track_title (since INTEGER NOT NULL, state TEXT NOT NULL); PRAGMA user_version=3;""")
        leave(cap + store_size())
        with self.assertRaisesRegex(deploy.Refused, "insufficient_host_headroom"):
            attempt(copy=1, clear=1)
        self.assertFalse((deploy_dir / "titles-clear.tsv").exists())
        leave(cap + 2 * store_size())
        self.assertEqual(attempt(copy=1, clear=1)["store_format"], 2)
        saved, = set(deploy_dir.glob("titles-clear-*")) - {backup}
        with contextlib.closing(sqlite3.connect(saved / "source.sqlite")) as db:
            self.assertEqual(db.execute("SELECT name FROM track").fetchall(), [("Live in Leeds",)])
        self.assertEqual(store_format(), 2)
        # Another such backout at this sequence saves its own store, rather than take the last one's backup for it.
        with contextlib.closing(sqlite3.connect(work / "source.sqlite")) as db:
            db.executescript("""ALTER TABLE track ADD COLUMN name TEXT; UPDATE track SET name = 'Live at Wembley';
                CREATE TABLE track_title (since INTEGER NOT NULL, state TEXT NOT NULL); PRAGMA user_version=3;""")
        leave(cap + 2 * store_size())
        attempt(copy=1, clear=1)
        newest, = set(deploy_dir.glob("titles-clear-*")) - {backup, saved}
        with contextlib.closing(sqlite3.connect(newest / "source.sqlite")) as db:
            self.assertEqual(db.execute("SELECT name FROM track").fetchall(), [("Live at Wembley",)])
        # A store from before the link backfill has no titles to drop: the step leaves its format and says so.
        with contextlib.closing(sqlite3.connect(work / "source.sqlite")) as db:
            db.execute("PRAGMA user_version=1")
        self.assertEqual((attempt(copy=1, clear=1)["store_format"], store_format()), (1, 1))
        # Titles that no backup at this sequence holds get a backup of their own, even over a store with no names.
        # Only the export shows that, so an attempt without room for the copy refuses after it and removes it.
        mirror["titles"] = ["r2\t1\t1\tc2\tAnother title\n"]
        leave(cap)
        with self.assertRaisesRegex(deploy.Refused, "insufficient_host_headroom"):
            attempt(copy=1, clear=1)
        self.assertFalse((deploy_dir / "titles-clear.tsv").exists())
        leave(cap + store_size())
        attempt(copy=1, clear=1)
        other, = set(deploy_dir.glob("titles-clear-*")) - {backup, saved, newest}
        self.assertEqual(((other / "titles.tsv").read_text(), mirror["titles"]), ("r2\t1\t1\tc2\tAnother title\n", []))
        # A store format this step does not know refuses before anything runs.
        with contextlib.closing(sqlite3.connect(work / "source.sqlite")) as db:
            db.execute("PRAGMA user_version=4")
        ran.clear()
        with self.assertRaisesRegex(deploy.Refused, "unknown_store_format"):
            attempt(copy=1, clear=1)
        self.assertEqual(ran, [])

    def test_capacity_evidence_must_be_whole_pinned_fresh_and_paired(self):
        titles = {"ref": "c" * 40, "job_code": "d" * 64, "checkpoint": "190900|31|" + "a" * 64, "titles": 1000,
                  "title_bytes": 100 << 20, "title_digest": "e" * 64}
        report = preflight_report(titles)
        self.assertEqual(deploy.evidence(report, NOW), [])
        self.assertEqual(deploy.evidence({**report, "titles": None, "volume": None}, NOW),
                         ["missing_evidence:titles", "missing_evidence:volume"])
        for path, value, reason in (("titles__title_bytes", -1, "malformed_evidence:titles"),
                                    ("titles__checkpoint", "190900|30|" + "a" * 64, "malformed_evidence:titles"),
                                    ("mirror__read_at", "2026-12-16T00:00:00Z", "malformed_evidence:mirror"),
                                    ("mirror__archiver_failing", 0, "malformed_evidence:mirror"),
                                    ("mirror__database", "nntunev2_staging", "unexpected_mirror_endpoint"),
                                    ("mirror__pinned_host", False, "unexpected_mirror_endpoint"),
                                    ("volume__branch", "dev", "unexpected_volume"),
                                    ("volume__read_at", NOW + deploy.EVIDENCE_SKEW + 1, "stale_evidence")):
            self.assertIn(reason, deploy.evidence(preflight_report(titles, **{path: value}), NOW), path)
        # A report counts only once the appliers' last writes had ended and the volume metric caught up.
        settled = NOW - 60 - deploy.EVIDENCE_LAG
        self.assertEqual(deploy.evidence(report, NOW, settled), [])
        self.assertEqual(deploy.evidence(report, NOW, settled + 1), ["stale_evidence"])
        aged = preflight_report(titles, mirror__read_at=NOW - deploy.EVIDENCE_AGE, volume__read_at=NOW - deploy.EVIDENCE_AGE)
        self.assertEqual(deploy.evidence(aged, NOW), [])
        self.assertEqual(deploy.evidence(aged, NOW + 1), ["stale_evidence"])

        mirror, volume = report["mirror"], report["volume"]
        need = 3 * mirror["mb_track_bytes"] + 4 * titles["title_bytes"]
        exact = {**volume, "used_bytes": volume["capacity_bytes"] - need}
        self.assertEqual(deploy.room(titles, mirror, exact), ([], need, need))
        short = {**exact, "used_bytes": exact["used_bytes"] + 1}
        self.assertEqual(deploy.room(titles, mirror, short)[0], ["insufficient_mirror_headroom"])
        for change, reason in (({"archiver_failing": True}, "wal_archiving_failing"),
                               ({"inactive_slots": 1}, "replication_slot_retains_wal")):
            self.assertEqual(deploy.room(titles, {**mirror, **change}, exact)[0], [reason])
        huge = {**titles, "title_bytes": deploy.TITLE_CAP}
        self.assertIn("title_backfill_too_large", deploy.room(huge, mirror, {**volume, "used_bytes": 0})[0])

    def test_title_preflight_writes_the_report_apply_reads(self):
        def metric(name, value):
            return {"metric": name, "values": [{"role": "replica", "value": 1}, {"role": "primary", "value": value}]}
        def served(*metrics):
            body = json.dumps({"metrics": list(metrics)}).encode()
            return patch.object(title_preflight.urllib.request, "urlopen",
                                return_value=contextlib.nullcontext(io.BytesIO(body)))
        capacity, used = title_preflight.METRICS
        env = {"PGHOST": "h", "PGUSER": "u", "PGPASSWORD": "p", "PLANETSCALE_ORG": "target",
               "PLANETSCALE_SERVICE_TOKEN_ID": "i", "PLANETSCALE_SERVICE_TOKEN": "t",
               "PLANETSCALE_DATABASE": "another-database", "PLANETSCALE_BRANCH": "dev"}
        with patch.dict(title_preflight.os.environ, env, clear=True), \
                patch.object(title_preflight.time, "time", return_value=NOW):
            with served(metric(capacity, 50 << 30), metric(used, "1024")) as opened:
                target = title_preflight.read_volume()
            self.assertEqual(target, {"database": "nntunev2-mb", "branch": "main", "identity": PIN,
                                      "capacity_bytes": 50 << 30, "used_bytes": 1024, "read_at": NOW})
            self.assertIn("/v1/organizations/target/databases/nntunev2-mb/branches/main/",
                          opened.call_args.args[0].full_url)
            # The same readings from a database of that name in another organization name another volume.
            with patch.dict(title_preflight.os.environ, PLANETSCALE_ORG="different"), \
                    served(metric(capacity, 50 << 30), metric(used, "1024")):
                foreign = title_preflight.read_volume()
            for metrics in ((metric(capacity, 50 << 30),), (metric(capacity, "5.3e10"), metric(used, 1)),
                            (metric(capacity, 50 << 30), metric(used, 1), metric(used, 2))):
                with served(*metrics):
                    self.assertIsNone(title_preflight.read_volume())
            for outcome in (SimpleNamespace(returncode=0, stdout="psql: notice"),
                            SimpleNamespace(returncode=1, stdout="{}"),
                            deploy.subprocess.TimeoutExpired("psql", 60)):
                with patch.object(title_preflight.subprocess, "run", side_effect=[outcome]):
                    self.assertIsNone(title_preflight.read_mirror())
        # Only the observer's host, user and password reach libpq, which must verify the server before sending them.
        hostile = {**env, "PGSSLMODE": "disable", "PGHOSTADDR": "192.0.2.1", "PGSERVICE": "elsewhere", "PGPORT": "6432",
                   "PGDATABASE": "other", "PGSSLROOTCERT": "/tmp/any.crt", "PGGSSENCMODE": "require"}
        with patch.dict(title_preflight.os.environ, hostile, clear=True), \
                patch.object(title_preflight.subprocess, "run",
                             return_value=SimpleNamespace(returncode=0, stdout='{"database": "postgres"}')) as ran:
            self.assertEqual(title_preflight.read_mirror(), {"database": "postgres", "pinned_host": False})
        libpq = {key: value for key, value in ran.call_args.kwargs["env"].items() if key.startswith("PG")}
        pinned = {"PGHOST": "h", "PGPORT": "5432", "PGDATABASE": "postgres", "PGSSLMODE": "verify-full",
                  "PGSSLROOTCERT": "/etc/ssl/certs/ca-certificates.crt", "PGGSSENCMODE": "disable"}
        self.assertEqual({key: libpq.pop(key) for key in pinned}, pinned)
        self.assertEqual(set(libpq), {"PGUSER", "PGPASSWORD", "PGCONNECT_TIMEOUT", "PGOPTIONS"})
        titles = {"ref": "c" * 40, "job_code": "d" * 64, "checkpoint": "190900|31|" + "a" * 64, "titles": 1000,
                  "title_bytes": 100 << 20, "title_digest": "e" * 64}
        report = preflight_report(titles)
        work = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, work)
        path = work / "titles.json"
        path.write_text(json.dumps(titles))
        for volume, code, reasons in ((report["volume"], 0, []), (None, 1, ["missing_evidence:volume"])):
            with (patch.object(title_preflight, "read_mirror", return_value=report["mirror"]),
                  patch.object(title_preflight, "read_volume", return_value=volume),
                  patch.object(title_preflight.time, "time", return_value=NOW), patch("builtins.print") as printed):
                self.assertEqual(title_preflight.main(["preflight", str(path)]), code)
            written = json.loads(printed.call_args.args[0])
            self.assertEqual((written["verdict"], written["reasons"]), ("refuse" if reasons else "pass", reasons))
        self.assertEqual(set(written), set(report))
        self.assertEqual(title_preflight.main(["preflight"]), 2)
        # apply takes the target's reading and refuses the same reading from the other organization.
        def check(volume):
            committed = {deploy.CAPACITY: json.dumps({**report, "volume": volume}).encode()}
            return deploy.capacity(committed.get, None, titles, 0, PIN)
        with patch.object(deploy, "live_mirror", return_value=report["mirror"]):
            self.assertEqual(check(target), titles["ref"])
            with self.assertRaisesRegex(deploy.Refused, "unexpected_volume"):
                check(foreign)

    def test_applier_lock_is_handed_to_the_state_directory_owner(self):
        work = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, work)
        owner = work.stat()
        with (patch.object(deploy, "APPLIER_LOCKS", (work / "replay.lock", work / "absent" / "refresh.lock")),
              patch.object(deploy, "command", return_value=b"LoadState=not-found\n"),
              patch.object(deploy.os, "fchown") as chown, deploy.applier_locks()):
            pass
        self.assertEqual([call.args[1:] for call in chown.call_args_list], [(owner.st_uid, owner.st_gid)])

    def test_unit_off_needs_inactive_disabled_and_no_queued_job(self):
        cases = (("ActiveState=failed\nUnitFileState=static\nJob=\n", True),
                 ("ActiveState=inactive\nUnitFileState=disabled\nJob=\n", True),
                 ("ActiveState=inactive\nUnitFileState=static\nJob=4242\n", False),
                 ("ActiveState=activating\nUnitFileState=static\nJob=4242\n", False),
                 ("ActiveState=inactive\nUnitFileState=enabled\nJob=\n", False))
        for shown, off in cases:
            with patch.object(deploy, "command", return_value=shown.encode()):
                self.assertEqual(deploy.unit_off(deploy.SERVICE), off, shown)

    def test_compact_activation_can_retry_without_starting_the_timer(self):
        revision = "a" * 40
        checkpoint = deploy.BASELINE
        migrator = {"PGHOST": "mirror", "PGUSER": "migrator"}
        runtime = {"PGUSER": "replay"}
        receipt = deploy.compact_receipt(revision, False, checkpoint, checkpoint, migrator)
        def read(path: str):
            return Path(deploy.__file__).read_bytes() if path == deploy.SELF else b"fixture"

        work = Path(self.enterContext(tempfile.TemporaryDirectory()))
        (work / deploy.ARMED).touch()
        built: dict[str, str] = {}

        def artifact(_: dict[str, str], sha: str):
            return built.setdefault("sha", sha) == sha

        with contextlib.closing(sqlite3.connect(work / "source.sqlite")) as db, db:
            db.execute("CREATE TABLE projection_link (gid TEXT PRIMARY KEY)")
            db.executemany("INSERT INTO projection_link VALUES (?)", ((gid,) for gid in live_replay.LINKS))
        with (
            patch.object(deploy, "WORK", work),
            patch.object(deploy, "DEPLOY", work),
            patch.object(deploy, "applier_locks", side_effect=contextlib.nullcontext),
            patch.object(deploy, "quiet"), patch.object(deploy, "check_credentials"),
            patch.object(deploy, "compact_status", return_value=(False, checkpoint, checkpoint)) as status,
            patch.object(deploy, "source_state", return_value=checkpoint),
            patch.object(deploy, "title_state", return_value="unchecked") as titles,
            patch.object(deploy, "compact_artifact", side_effect=artifact),
            patch.object(deploy, "sql", side_effect=lambda _, query, **reader: "f" if deploy.BARCODE_LOST in query else
                         "t|t" if reader else "migrator" if "current_user" in query else "100"),
            patch.object(deploy, "runtime_role", return_value="replay"),
            patch.object(deploy, "install", side_effect=[OSError, None, None, None]) as install,
            patch.object(deploy, "activate_compact") as activate,
            patch.object(deploy, "command") as command, patch("builtins.print"),
        ):
            # A build made with titles, then the same checkpoint after they were cleared, then with them again.
            for state, reason in (("unchecked", "track_titles_unchecked"), ("published", "compact_api_reader_missing"),
                                  ("untitled", "compact_candidate_not_ready"),
                                  ("published", "compact_api_reader_missing")):
                titles.return_value = state
                with self.subTest(state), self.assertRaisesRegex(deploy.Refused, reason):
                    deploy.compact("compact-activate", revision, receipt, read, migrator, runtime)
            install.assert_not_called()
            with self.assertRaises(OSError):
                deploy.compact("compact-activate", revision, receipt, read, migrator, runtime, "api")
            activate.assert_not_called()
            command.assert_not_called()
            activate.side_effect = lambda *_: setattr(status, "return_value", (True, checkpoint, checkpoint))
            deploy.compact("compact-activate", revision, receipt, read, migrator, runtime, "api")
            activate.assert_called_once_with(migrator, "replay", "api")
            command.assert_not_called()
            with self.assertRaisesRegex(deploy.Refused, "stale_compact_plan"):
                deploy.compact("compact-resume", revision, receipt, read, migrator, runtime)
            active_receipt = deploy.compact_receipt(revision, True, checkpoint, checkpoint, migrator)
            deploy.compact("compact-activate", revision, active_receipt, read, migrator, runtime, "corrected")
            activate.assert_called_with(migrator, "replay", "corrected")
            deploy.compact("compact-resume", revision, active_receipt, read, migrator, runtime)
            install.assert_called_with(read, runtime, None, compact=True, start=False)
            command.assert_called_once_with("systemctl", "enable", "--now", deploy.TIMER)

    def test_mirror_plan_maps_schema_and_receipts(self):
        entries = [("0001_a.sql", "1" * 64), ("0064_mb_cc0_refresh_state.sql", "2" * 64),
                   ("0065_mb_mirror_slim.sql", "3" * 64)]
        base = deploy.MIRROR_SCHEMA["0064_mb_cc0_refresh_state.sql"]
        def plan(schema, rows=None, size="1|1", seeded="1"):
            replies = [f"{'f' if rows is None else 't'}|{seeded}|{schema}|{size}"] + ([] if rows is None else [rows])
            with patch.object(deploy, "sql", side_effect=replies):
                return deploy.mirror_plan({}, entries)
        fresh = plan(base)
        self.assertEqual((fresh["record"], fresh["apply"]), (entries[:2], entries[2:]))
        done = plan(deploy.MIRROR_SCHEMA["0065_mb_mirror_slim.sql"], "\n".join(" ".join(e) for e in entries))
        self.assertEqual((done["record"], done["apply"]), ([], []))
        rollback = entries + [("0066_restore.sql", "4" * 64)]
        ledger = "\n".join(" ".join(entry) for entry in rollback)
        with (patch.dict(deploy.MIRROR_SCHEMA, {"0066_restore.sql": base}),
              patch.object(deploy, "sql", side_effect=[f"t|1|{base}|1|1", ledger])):
            self.assertEqual(deploy.mirror_plan({}, rollback)["schema"], "0066_restore.sql")
        for schema, rows, reason in ((base, f"0065_mb_mirror_slim.sql {'3' * 64}", "ledger_does_not_match_schema"),
                                     (base, f"0001_a.sql {'9' * 64}", "ledger_does_not_match_schema"),
                                     ("0" * 64, None, "unexpected_mirror_schema")):
            with self.assertRaisesRegex(deploy.Refused, reason):
                plan(schema, rows)
        with self.assertRaisesRegex(deploy.Refused, "import_state_singleton_missing"):
            plan(base, seeded="0")
        with self.assertRaisesRegex(deploy.Refused, "insufficient_disk_headroom"):
            plan(base, size=f"{deploy.DISK_CAP}|1")
        with patch.dict(deploy.MIRROR_SCHEMA, clear=True, values={"0064_mb_cc0_refresh_state.sql": base}):
            with self.assertRaisesRegex(deploy.Refused, "unpinned_mirror_migration"):
                plan(base)

    def test_mirror_steps_need_a_fresh_plan_and_stay_separate(self):
        entries = [("0001_mb_mirror.sql", "1" * 64), ("0064_mb_cc0_refresh_state.sql", "2" * 64),
                   ("0065_mb_mirror_slim.sql", "3" * 64)]
        db = {"schema": deploy.MIRROR_SCHEMA[entries[1][0]], "ledger": [], "fail": None}
        files = {path: b"runner" for path in deploy.RUNNER}
        files[deploy.SELF] = Path(deploy.__file__).read_bytes()
        approvals = []
        def read(path):
            return json.dumps({"approvals": approvals}).encode() if path == deploy.APPROVALS else files[path]
        def sql(env, statement, **_):
            if "current_user;" in statement:
                return "migrator"
            if "to_regclass" in statement:
                return f"{'t' if db['ledger'] else 'f'}|1|{db['schema']}|1|1"
            return "\n".join(" ".join(row) for row in db["ledger"])
        def runner(read, ref, env, file, record_only, *_):
            if db["fail"] == "silent":
                return
            if not record_only:
                db["schema"] = deploy.MIRROR_SCHEMA[file]
            db["ledger"].append(next(entry for entry in entries if entry[0] == file))
            if db["fail"] == file:
                raise deploy.Refused("client_lost_after_commit")
        def plan(*modes, ref="a" * 40):
            with patch("builtins.print") as printed:
                deploy.mirror("mirror-plan", "a" * 40, None, read, env)
            digest = json.loads(printed.call_args.args[0])["plan"]
            approvals.extend({"mode": mode, "plan": digest, "ref": ref, "verdict": "approve",
                              "model": "m", "reference": "r"} for mode in modes)
            return digest
        def refused(mode, digest, reason):
            with self.assertRaisesRegex(deploy.Refused, reason):
                deploy.mirror(mode, "c" * 40, digest, read, env)
        env = {"PGHOST": "mirror", "PGUSER": "migrator"}
        work = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, work)
        lock = Path(work) / "replay.lock"
        with (
            patch.object(deploy, "DEPLOY", Path(work)), patch.object(deploy, "mirror_entries", return_value=entries),
            patch.object(deploy, "unit_off", return_value=True), patch.object(deploy, "mirror_state", return_value="x"),
            patch.object(deploy, "sql", side_effect=sql), patch.object(deploy, "apply_migration", side_effect=runner),
            patch.object(deploy, "APPLIER_LOCKS", (lock, Path(work) / "absent" / "refresh.lock")),
            patch.object(deploy, "command", return_value=b"LoadState=not-found\n"),
        ):
            (Path(work) / deploy.ARMED).touch()
            refused("mirror-record", "b" * 64, "stale_plan")
            self.assertNotEqual(plan(), plan(), "every issuance is unique")
            refused("mirror-record", "b" * 64, "stale_plan")
            digest = plan("mirror-apply")
            refused("mirror-record", digest, "plan_not_approved_on_main")
            refused("mirror-record", digest, "stale_plan")
            refused("mirror-apply", plan("mirror-apply"), "nothing_to_do_in_this_step")
            refused("mirror-record", plan("mirror-record", ref="c" * 40), "plan_not_approved_on_main")
            digest = plan("mirror-record")
            approvals.append({"mode": "mirror-record", "plan": digest, "verdict": "approve"})
            refused("mirror-record", digest, "invalid_approvals")
            approvals.pop()
            with self.assertRaisesRegex(deploy.Refused, "invalid_approvals"):
                deploy.approved(lambda path: b'{"approvals": [], "approvals": []}', "mirror-apply", digest, "a" * 40)
            digest = plan("mirror-record")
            files[deploy.RUNNER[0]] = b"changed runner"
            refused("mirror-record", digest, "stale_plan")
            files[deploy.RUNNER[0]] = b"runner"
            digest = plan("mirror-record")
            with lock.open("a") as held:
                deploy.fcntl.flock(held, deploy.fcntl.LOCK_EX)
                refused("mirror-record", digest, "applier_running")
            refused("mirror-record", digest, "stale_plan")
            digest = plan("mirror-record")
            with patch.object(deploy, "command", return_value=b"LoadState=loaded\n"):
                refused("mirror-record", digest, "applier_lock_unavailable")
            digest = plan("mirror-record")
            with patch.object(deploy, "unit_off", return_value=False):
                refused("mirror-record", digest, "competing_service_active")
            digest = plan("mirror-record")
            with patch.object(deploy, "mirror_state", side_effect=["x", "moved"]):
                refused("mirror-record", digest, "replay_checkpoint_moved")
            db["fail"] = "silent"
            refused("mirror-record", plan("mirror-record"), "readback_mismatch")
            db["fail"] = entries[0][0]
            refused("mirror-record", plan("mirror-record"), "client_lost_after_commit")
            deploy.mirror("mirror-record", "c" * 40, plan("mirror-record"), read, env)
            self.assertEqual((db["ledger"], db["schema"]), (entries[:2], deploy.MIRROR_SCHEMA[entries[1][0]]))
            digest = plan("mirror-apply")
            with patch.object(deploy, "mirror_state", side_effect=["x", "x", "moved"]):
                refused("mirror-apply", digest, "replay_checkpoint_moved")
            with patch("builtins.print") as printed:
                deploy.mirror("mirror-plan", "a" * 40, None, read, env)
            final = json.loads(printed.call_args.args[0])
            self.assertEqual((final["schema"], final["record"], final["apply"]), (entries[2][0], [], []))
            self.assertEqual(deploy.parse(f"mirror-plan {'a' * 40}"), ("mirror-plan", "a" * 40, None))
            self.assertEqual(deploy.parse(f"titles-clear {'a' * 40} {'b' * 64}"), ("titles-clear", "a" * 40, "b" * 64))
            with self.assertRaisesRegex(deploy.Refused, "incorrect_plan_argument"):
                deploy.parse(f"titles-clear {'a' * 40}")
            with self.assertRaisesRegex(deploy.Refused, "incorrect_plan_argument"):
                deploy.parse(f"mirror-apply {'a' * 40}")

    def test_only_the_mirror_steps_build_and_seed_a_new_database(self):
        entries = [("0001_mb_mirror.sql", "1" * 64), ("0064_mb_cc0_refresh_state.sql", "2" * 64),
                   ("0065_mb_mirror_slim.sql", "3" * 64)]
        db = {"objects": deploy.NOTHING, "ledger": [], "schema": None, "rows": set(), "state": "untouched", "checkpoint": "",
              "writes": [], "fail": None}
        def sql(env, statement, **_):
            if "current_user;" in statement:
                return "migrator"
            if "mb_import_cursor') THEN" in statement:
                return "postgres|f"
            if "oid >= 16384" in statement:
                return f"{db['objects']}|{' '.join(db['rows'])}|{'t' if db['ledger'] else 'f'}"
            if "applied_by ~" in statement:
                authored = all(author.startswith(f"{deploy.BOOTSTRAP} ") for *_, author in db["ledger"])
                return f"{'t' if authored else 'f'}|{int(db['state'] == 'untouched')}"
            if "mb_import_state') IS NULL" in statement:
                return "f" if db["ledger"] else "t"
            if "pg_database_size" in statement:
                return f"{'t' if db['ledger'] else 'f'}|1|{db['schema']}|1|1"
            if "file || ' ' || sha256" in statement:
                return "\n".join(f"{file} {sha}" for file, sha, _ in db["ledger"])
            if "WHERE singleton" in statement:
                return db["checkpoint"]
            self.assertIn(deploy.SEED, statement)
            if db["fail"] == "seed":
                raise deploy.Refused("psql_failed")
            db["writes"].append("seed")
            db["rows"].add("mb_cc0_refresh_state")
            db["checkpoint"] = deploy.BASELINE
            return ""
        def runner(read, ref, env, file, record_only, author):
            self.assertFalse(record_only)
            db["writes"].append(file)
            db.update(objects=deploy.MIRROR_OBJECTS[file], schema=deploy.MIRROR_SCHEMA[file])
            db["ledger"].append((*next(entry for entry in entries if entry[0] == file), f"{author} {ref}"))
            db["rows"].add("mb_import_state")
            if db["fail"] == file:
                raise deploy.Refused("client_lost_after_commit")
        approvals = []
        def read(path):
            if path == deploy.APPROVALS:
                return json.dumps({"approvals": approvals}).encode()
            return INSTALLED.get(path, b"")
        def plan():
            with patch("builtins.print") as printed:
                deploy.mirror("mirror-plan", "a" * 40, None, read, env)
            issued = json.loads(printed.call_args.args[0])
            approvals.append({"mode": "mirror-apply", "plan": issued["plan"], "ref": "a" * 40, "verdict": "approve",
                              "model": "m", "reference": "r"})
            return issued
        def apply(issued):
            deploy.mirror("mirror-apply", "c" * 40, issued["plan"], read, env)
        env = {"PGHOST": "mirror", "PGUSER": "migrator"}
        work = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, work)
        with (
            patch.object(deploy, "DEPLOY", Path(work)), patch.object(deploy, "mirror_entries", return_value=entries),
            patch.object(deploy, "unit_off", return_value=True), patch.object(deploy, "sql", side_effect=sql),
            patch.object(deploy, "apply_migration", side_effect=runner),
            patch.object(deploy, "APPLIER_LOCKS", (Path(work) / "replay.lock", Path(work) / "absent" / "refresh.lock")),
            patch.object(deploy, "command", return_value=b"LoadState=not-found\n"), patch("builtins.print"),
        ):
            (Path(work) / deploy.ARMED).touch()
            # plan and apply never write a database nothing was imported into.
            with self.assertRaisesRegex(deploy.Refused, "mirror_not_imported"):
                deploy.mirror_state(env)
            issued = plan()
            self.assertEqual((issued["apply"], issued["record"], issued["seed"]),
                             ([list(entry) for entry in entries], [], True))
            # A step cut short after its second migration committed leaves the rest, and the seed, to a fresh plan.
            db["fail"] = entries[1][0]
            with self.assertRaisesRegex(deploy.Refused, "client_lost_after_commit"):
                apply(issued)
            db["fail"] = "seed"
            issued = plan()
            self.assertEqual((issued["apply"], issued["seed"]), ([list(entries[2])], True))
            with self.assertRaisesRegex(deploy.Refused, "psql_failed"):
                apply(issued)
            db["fail"] = None
            issued = plan()
            self.assertEqual((issued["apply"], issued["seed"]), ([], True))
            apply(issued)
            self.assertEqual(db["writes"], [file for file, _ in entries] + ["seed"])
            self.assertTrue(all(author == f"{deploy.BOOTSTRAP} {'c' * 40}" for *_, author in db["ledger"]))
            self.assertEqual(deploy.mirror_state(env, entries), "seeded")
            issued = plan()
            self.assertEqual((issued["apply"], issued["seed"]), ([], False))
            with self.assertRaisesRegex(deploy.Refused, "nothing_to_do_in_this_step"):
                apply(issued)
            # Only an untouched database or one the bootstrap alone wrote reads as new; nothing else is written.
            for change in ({"rows": {"mb_import_state", "mb_track"}}, {"state": "imported"},
                           {"checkpoint": "190900|31|" + "b" * 64},
                           {"ledger": [(file, sha, f"someone {'c' * 40}") for file, sha, _ in db["ledger"]]},
                           {"ledger": db["ledger"][:1]}, {"ledger": [], "rows": set()}, {"objects": "0" * 64}):
                kept = {key: db[key] for key in change}
                db.update(change)
                with self.assertRaisesRegex(deploy.Refused, "unexpected_mirror_database"):
                    plan()
                db.update(kept)
            # An object made between plan and apply stops apply before it writes.
            db.update(objects=deploy.NOTHING, ledger=[], schema=None, rows=set(), checkpoint="", writes=[],
                      fail=entries[0][0])
            with self.assertRaisesRegex(deploy.Refused, "client_lost_after_commit"):
                apply(plan())
            db["fail"] = None
            issued = plan()
            db["objects"] = "0" * 64
            with self.assertRaisesRegex(deploy.Refused, "unexpected_mirror_database"):
                apply(issued)
            self.assertEqual(db["writes"], [entries[0][0]])
            # A writer that starts during the bootstrap stops it before its next migration.
            db.update(objects=deploy.NOTHING, ledger=[], schema=None, rows=set(), checkpoint="", writes=[])
            issued = plan()
            moved = runner
            def importing(*args):
                moved(*args)
                db["rows"].add("mb_track")
            with patch.object(deploy, "apply_migration", side_effect=importing), \
                    self.assertRaisesRegex(deploy.Refused, "unexpected_mirror_database"):
                apply(issued)
            self.assertEqual(db["writes"], [entries[0][0]])

    def test_a_refused_first_migration_leaves_a_new_database_new(self):
        # The real runner, against a psql that commits each session it accepts and refuses pg_trgm until granted.
        work = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, work)
        db = work / "db.json"
        db.write_text(json.dumps({"denied": True, "committed": []}))
        (work / "psql").write_text(f"""#!{sys.executable}
import json, sys
state = json.load(open({str(db)!r}))
session = sys.stdin.read()
if "--single-transaction" not in sys.argv or state["denied"] and "CREATE EXTENSION" in session:
    sys.exit("permission denied to create extension")
state["committed"].append(session)
json.dump(state, open({str(db)!r}, "w"))
""")
        (work / "psql").chmod(0o755)
        root = Path(__file__).resolve().parents[3]
        committed = lambda: json.loads(db.read_text())["committed"]
        def ledger(env, statement, **_):
            self.assertEqual(statement, "SELECT to_regclass('public.schema_migrations') IS NOT NULL;")
            return "t" if any("public.schema_migrations" in session for session in committed()) else "f"
        def apply(file):
            deploy.apply_migration(lambda path: (root / path).read_bytes(), "c" * 40,
                                   {"PGHOST": "mirror", "PGUSER": "migrator", "PGPASSWORD": "p"}, file, False,
                                   deploy.BOOTSTRAP)
        with (
            patch.object(deploy, "DEPLOY", work), patch.object(deploy, "sql", side_effect=ledger),
            patch.object(deploy, "ENV", {**deploy.ENV, "PATH": f"{work}:/usr/bin:/bin"}), patch("builtins.print"),
        ):
            (work / deploy.ARMED).touch()
            with self.assertRaisesRegex(deploy.Refused, "runner_refused_0001_mb_mirror.sql"):
                apply("0001_mb_mirror.sql")
            self.assertEqual(committed(), [])
            # With the privilege granted, the retry commits the ledger, the migration and its receipt together.
            db.write_text(json.dumps({"denied": False, "committed": []}))
            apply("0001_mb_mirror.sql")
            [session] = committed()
            for part in ("CREATE TABLE IF NOT EXISTS public.schema_migrations", 'CREATE EXTENSION IF NOT EXISTS "pg_trgm"',
                         "INSERT INTO public.schema_migrations"):
                self.assertIn(part, session)
            # Once the ledger exists, the runner runs as it always does.
            apply("0014_mb_import_resume_dlq.sql")
            self.assertEqual(len(committed()), 3)

    def test_an_imported_mirror_never_takes_a_seed_it_may_have_replayed_past(self):
        work = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, work)
        config = Mock()
        config.lstat.return_value = SimpleNamespace(st_uid=0, st_mode=0o600)
        config.is_symlink.return_value = False
        config.read_bytes.return_value = b"{}"
        mirror = {"ledger": None, "later": "f"}
        def sql(env, statement, **_):
            if "schema_migrations') IS NOT NULL;" in statement:
                return "f" if mirror["ledger"] is None else "t"
            if "FROM public.schema_migrations" in statement:
                return "\n".join(mirror["ledger"])
            return mirror["later"] if "updated_at >" in statement else "migrator"
        with (
            patch.object(deploy, "DEPLOY", Path(work)), patch.object(deploy, "CONFIG", config),
            patch.object(deploy, "revision", return_value=INSTALLED.get),
            patch.multiple(deploy, unit_off=Mock(return_value=True), check_credentials=DEFAULT,
                           applier_locks=Mock(return_value=contextlib.nullcontext()),
                           connection=Mock(side_effect=lambda config, role: {"PGHOST": "mirror", "PGUSER": role}),
                           mirror_entries=Mock(return_value=[]), mirror_layout=Mock(return_value="row"),
                           mirror_state=Mock(return_value="absent"),
                           source_state=Mock(return_value=deploy.BASELINE), runtime_role=Mock(return_value="replay"),
                           sql=Mock(side_effect=sql), settled=Mock(return_value=0), migrate=DEFAULT),
            patch("builtins.print"),
        ):
            # Only apply creates an imported mirror's checkpoint table, and seeds it.
            with self.assertRaisesRegex(deploy.Refused, "mirror_checkpoint_absent"):
                deploy.run(f"mirror-plan {'a' * 40}")
            # A receipt for the checkpoint's migration, or a row stamped after the seed, shows the mirror once had
            # the table, so it may be past the seed: whatever its ledger, neither plan nor apply seeds it again.
            moved = [(["0001_mb_mirror.sql", "0064_mb_cc0_refresh_state.sql"], "f"), (["0065_mb_mirror_slim.sql"], "f"),
                     (None, "t"), ([], "t"), (["0001_mb_mirror.sql", "0030_mb_mirror_w6b.sql"], "t")]
            for mirror["ledger"], mirror["later"] in moved:
                for request in (f"plan {'a' * 40}", f"apply {'a' * 40} {'b' * 64}"):
                    with self.assertRaisesRegex(deploy.Refused, "checkpoint_table_dropped"):
                        deploy.run(request)
            self.assertFalse((Path(work) / "plan.sha256").exists())
            for mirror["ledger"] in (None, [], ["0001_mb_mirror.sql", "0030_mb_mirror_w6b.sql"]):
                mirror["later"] = "f"
                deploy.run(f"plan {'a' * 40}")
                self.assertTrue((Path(work) / "plan.sha256").exists())
            deploy.migrate.assert_not_called()

    def _compact_harness(self) -> CompactHarness:
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        deploy_dir, work, code, units = root / "deploy", root / "work", root / "code", root / "units"
        for directory in (deploy_dir, work, code, units):
            directory.mkdir()
        ref = "a" * 40
        def seq_digest(n: int) -> str:
            return f"{n}|31|{hex(n)[2:].zfill(64)}"
        base = seq_digest(190900)
        store_path = work / "source.sqlite"

        def write_store(seq: int, outbox: bytes | None = None, titled: bool = False):
            store_path.unlink(missing_ok=True)
            track_name = "'A recording (live)'" if titled else "NULL"
            with contextlib.closing(sqlite3.connect(store_path)) as db, db:
                db.executescript(f"""CREATE TABLE state (seq INTEGER, digest TEXT, timestamp TEXT, sql BLOB);
                    CREATE TABLE release (id INTEGER PRIMARY KEY, gid TEXT);
                    CREATE TABLE recording (id INTEGER PRIMARY KEY, gid TEXT, name TEXT);
                    CREATE TABLE medium (id INTEGER PRIMARY KEY, release INTEGER, position INTEGER);
                    CREATE TABLE track (id INTEGER PRIMARY KEY, recording INTEGER, medium INTEGER, position INTEGER, name TEXT);
                    CREATE TABLE track_title (since INTEGER NOT NULL, state TEXT NOT NULL);
                    INSERT INTO state VALUES ({seq}, '{hex(seq)[2:].zfill(64)}', '2026-12-01T00:00:00+00:00', NULL);
                    INSERT INTO release VALUES (1, '55555555-5555-4555-8555-555555555555');
                    INSERT INTO recording VALUES (1, '88888888-8888-4888-8888-888888888888', 'A recording');
                    INSERT INTO medium VALUES (1, 1, 1);
                    INSERT INTO track VALUES (1, 1, 1, 1, {track_name});
                    INSERT INTO track_title VALUES ({seq}, 'untitled');""")
                if outbox is not None:
                    db.execute("UPDATE state SET sql = ?", (outbox,))

        write_store(190900)
        state: CompactHost = {"active": False, "rows": True, "row_seq": base, "compact_seq": None, "timer": "disabled",
                 "env": "", "migrated": 0, "installed": 0, "journal": [], "on_compact_status": None}
        def read(path: str) -> bytes:
            return INSTALLED.get(path, b"fixture")

        def connection(_: object, role: str) -> dict[str, str]:
            return {"PGHOST": "mirror", "PGDATABASE": "postgres", "PGUSER": role}

        def mirror_state(*_: object) -> str:
            return state["row_seq"] if state["rows"] else "absent"

        def compact_artifact(*_: object) -> bool:
            return state["compact_seq"] is not None

        config = SimpleNamespace(
            lstat=lambda: SimpleNamespace(st_uid=0, st_mode=0o600),
            is_symlink=lambda: False,
            read_bytes=lambda: json.dumps({"api_reader": "api"}).encode(),
        )
        real_publish = deploy.publish

        def publish(path: Path, content: bytes, mode: int = 0o644):
            if path == Path("/etc/nntunev2/mb-replay.env"):
                state["env"] = content.decode()
                state["installed"] += 1
            elif root in path.parents:
                real_publish(path, content, mode)

        def sql(env: dict[str, str], statement: str, **kwargs: object):
            if "mb_cutover_active" in statement and "pg_namespace" in statement:
                return f"{'t' if state['active'] else 'f'}|{'t' if state['rows'] else 'f'}"
            if deploy.BARCODE_LOST in statement:
                return "f"
            if "has_table_privilege" in statement and "mb_release_barcode" in statement:
                return "t"
            if "has_table_privilege" in statement and "mb_recording_credit" in statement:
                return "t"
            if "pg_total_relation_size" in statement or "pg_database_size" in statement:
                return "100"
            if kwargs.get("variables"):
                return "t|t"
            if "current_user" in statement:
                return "migrator"
            return ""

        def compact_status(migrator: dict[str, str]):
            hook = state["on_compact_status"]
            if hook:
                state["on_compact_status"] = None
                hook()
            return state["active"], state["row_seq"] if state["rows"] else None, state["compact_seq"]

        def command(*args: str, begin: contextlib.AbstractContextManager[None] = contextlib.nullcontext(), **_: object):
            with begin:
                if args[0] == "journalctl":
                    if "--show-cursor" in args:
                        return f"-- cursor: {len(state['journal'])}\n".encode()
                    after, = (int(a.removeprefix("--after-cursor=")) for a in args if a.startswith("--after-cursor="))
                    return "".join(f"{line}\n" for line in state["journal"][after:]).encode()
                verb = args[1]
                if verb == "show":
                    return (b"ActiveState=active\nUnitFileState=enabled\nJob=\n"
                            if args[-1] == deploy.TIMER and state["timer"] == "enabled"
                            else b"ActiveState=inactive\nUnitFileState=static\nJob=\n")
                if verb == "enable":
                    state["timer"] = "enabled"
                elif verb == "disable":
                    state["timer"] = "disabled"
                elif verb == "start":
                    with contextlib.closing(sqlite3.connect(store_path)) as db:
                        outbox = cast(bytes | None, db.execute("SELECT sql FROM state").fetchone()[0])
                    if outbox and b"mb_pruned.mb_cc0_refresh_state" in outbox and "MB_MIRROR_LAYOUT=compact" not in (state["env"] or ""):
                        raise deploy.Refused("first_cycle_failed")
                    state["journal"].append(json.dumps({"job": "mb-live-replay", "applied": 0}))
            return b""

        def build_sql(migrator: dict[str, str], source: bytes, checkpoint: str, artifact: str):
            with deploy.unstopped("stopped_during_compact_step"):
                state["compact_seq"] = state["row_seq"]

        def activate(migrator: dict[str, str], role: str, api_reader: str):
            with deploy.unstopped("stopped_during_compact_step"):
                state["active"] = True

        def undo(migrator: dict[str, str]):
            with deploy.unstopped("stopped_during_compact_step"):
                state["active"] = False

        def migrate(*_: object):
            with deploy.unstopped("stopped_during_apply"):
                state["migrated"] += 1

        stack = self.enterContext(contextlib.ExitStack())
        output: list[str] = []
        stack.enter_context(patch("builtins.print", side_effect=output.append))
        stack.enter_context(patch.multiple(
            deploy, DEPLOY=deploy_dir, WORK=work, CODE=code, UNITS=units, CONFIG=config,
            revision=Mock(return_value=read),
            connection=Mock(side_effect=connection),
            applier_locks=Mock(side_effect=contextlib.nullcontext),
            check_credentials=DEFAULT, mirror_entries=Mock(return_value=[]),
            mirror_plan=Mock(return_value={"record": [], "apply": []}),
            mirror_state=Mock(side_effect=mirror_state),
            runtime_role=Mock(return_value="replay"), settled=Mock(return_value=0),
            compact_status=Mock(side_effect=compact_status),
            compact_artifact=Mock(side_effect=compact_artifact),
            compact_sql=Mock(side_effect=build_sql), activate_compact=Mock(side_effect=activate),
            undo_compact=Mock(side_effect=undo), check_api_reader=Mock(return_value="api"),
            compact_digest=Mock(return_value="fixture"),
            migrate=Mock(side_effect=migrate), sql=Mock(side_effect=sql),
            command=Mock(side_effect=command), publish=Mock(side_effect=publish),
        ))
        stack.enter_context(patch.object(deploy.time, "sleep"))
        return CompactHarness(ref, deploy_dir, code, state, output, seq_digest, write_store)

    def test_packed_marker_refuses_plan_and_apply_before_and_after_packed_packet(self):
        h = self._compact_harness()
        ref, state = h.ref, h.state

        deploy.run(f"plan {ref}")
        row_plan = h.output[-1].split()[-1]
        deploy.run(f"apply {ref} {row_plan}")
        self.assertEqual((state["timer"], state["migrated"]), ("enabled", 1))
        self.assertNotIn("MB_MIRROR_LAYOUT=compact", state["env"])

        deploy.run(f"rollback {ref}")
        deploy.run(f"plan {ref}")
        pre_switch_apply = h.output[-1].split()[-1]
        deploy.run(f"compact-build {ref}")
        built_plan = printed_plan(h.output)
        deploy.run(f"compact-build {ref}")
        self.assertEqual((state["active"], state["compact_seq"]), (False, state["row_seq"]))
        deploy.run(f"compact-activate {ref} {built_plan}")
        active_plan = printed_plan(h.output)
        self.assertEqual((state["active"], state["timer"]), (True, "disabled"))
        self.assertIn("MB_MIRROR_LAYOUT=compact", state["env"])

        before = (state["migrated"], state["installed"], state["env"], state["timer"], state["active"])
        for request in (f"apply {ref} {pre_switch_apply}", f"plan {ref}", f"apply {ref} {pre_switch_apply}", f"plan {ref}"):
            with self.subTest(before_packet=request):
                with self.assertRaisesRegex(deploy.Refused, r"compact_layout_active.*compact-resume.*compact-undo"):
                    deploy.run(request)
                self.assertEqual((state["migrated"], state["installed"], state["env"], state["timer"], state["active"]),
                                 before)

        deploy.run(f"compact-activate {ref} {active_plan}")
        self.assertEqual((state["active"], state["timer"]), (True, "disabled"))
        deploy.run(f"compact-resume {ref} {active_plan}")
        self.assertEqual(state["timer"], "enabled")
        self.assertIn("MB_MIRROR_LAYOUT=compact", state["env"])

        deploy.run(f"compact-pause {ref}")
        state["compact_seq"] = h.seq_digest(190901)
        h.write_store(190901, b"BEGIN;\nUPDATE mb_pruned.mb_cc0_refresh_state SET sequence=190901;\nCOMMIT;\n")
        before = (state["migrated"], state["installed"], state["env"], state["timer"])
        for request in (f"apply {ref} {pre_switch_apply}", f"plan {ref}"):
            with self.subTest(after_packet=request):
                with self.assertRaisesRegex(deploy.Refused, r"compact_layout_active.*compact-resume.*compact-undo"):
                    deploy.run(request)
                self.assertEqual((state["migrated"], state["installed"], state["env"], state["timer"]), before)

        state["compact_seq"] = state["row_seq"]
        h.write_store(190900, titled=True)
        pending_report = deploy.pending_titles(state["row_seq"], {})
        assert pending_report is not None
        before = (state["migrated"], state["installed"], state["env"], state["timer"], state["active"])
        for request in (f"apply {ref} {pre_switch_apply}", f"plan {ref}"):
            with self.subTest(waiting_titles=request):
                with self.assertRaisesRegex(deploy.Refused, r"compact_layout_active.*compact-resume.*compact-undo"):
                    deploy.run(request)
                self.assertFalse((h.code / deploy.GRANT).exists())
                self.assertEqual(deploy.title_state(), "untitled")
                self.assertEqual((state["migrated"], state["installed"], state["env"], state["timer"], state["active"]),
                                 before)
        deploy.run(f"compact-status {ref}")
        deploy.run(f"compact-undo {ref} {printed_plan(h.output)}")
        undone_plan = printed_plan(h.output)
        self.assertEqual(state["active"], False)
        self.assertNotIn("MB_MIRROR_LAYOUT=compact", state["env"])
        deploy.run(f"compact-undo {ref} {undone_plan}")
        self.assertEqual(state["active"], False)
        self.assertNotIn("MB_MIRROR_LAYOUT=compact", state["env"])
        deploy.run(f"plan {ref}")
        self.assertEqual(cast(str, json.loads(h.output[-2])["title_digest"]),
                         pending_report["title_digest"])
        h.write_store(190900)
        deploy.run(f"plan {ref}")
        deploy.run(f"apply {ref} {h.output[-1].split()[-1]}")
        self.assertEqual((state["timer"], state["migrated"]), ("enabled", 2))

    def test_layout_table_gates_mirror_and_compact_commands_across_all_states(self):
        h = self._compact_harness()
        ref, state = h.ref, h.state

        with self.assertRaisesRegex(deploy.Refused, r"compact_layout_inactive.*compact-activate"):
            deploy.run(f"compact-retire {ref} {'0' * 64}")

        deploy.run(f"compact-build {ref}")
        deploy.run(f"compact-activate {ref} {printed_plan(h.output)}")
        built_plan = printed_plan(h.output)
        for request in (f"compact-build {ref}", f"mirror-apply {ref} {built_plan}", f"mirror-record {ref} {built_plan}"):
            with self.subTest(compact_active=request):
                with self.assertRaisesRegex(deploy.Refused, r"compact_layout_active.*compact-undo"):
                    deploy.run(request)
        self.assertFalse((h.deploy_dir / deploy.MIRROR_RECEIPT).exists())

        state["compact_seq"] = h.seq_digest(190901)
        h.write_store(190901)
        deploy.run(f"compact-status {ref}")
        with self.assertRaisesRegex(deploy.Refused, "compact_retire_requires_dependent_migrations"):
            deploy.run(f"compact-retire {ref} {printed_plan(h.output)}")
        state["rows"] = False  # Simulate a database retired by a later migration.
        deploy.run(f"compact-status {ref}")
        retired_plan = printed_plan(h.output)
        self.assertEqual((state["active"], state["rows"]), (True, False))
        deploy.run(f"compact-retire {ref} {retired_plan}")
        self.assertEqual((state["active"], state["rows"]), (True, False))
        for request in (f"plan {ref}", f"apply {ref} {'0' * 64}", f"mirror-plan {ref}",
                        f"titles-clear {ref} {retired_plan}", f"compact-build {ref}", f"compact-activate {ref} {retired_plan}",
                        f"compact-undo {ref} {retired_plan}"):
            with self.subTest(retired=request):
                with self.assertRaisesRegex(deploy.Refused, r"compact_layout_retired.*compact-resume"):
                    deploy.run(request)
        deploy.run(f"compact-resume {ref} {retired_plan}")
        self.assertEqual(state["timer"], "enabled")

        for mode, (_, allowed) in deploy.COMMANDS.items():
            for layout in deploy.ALL_LAYOUTS - allowed:
                with self.subTest(disallowed=(mode, layout)), self.assertRaises(deploy.Refused) as raised:
                    deploy.require_layout(mode, layout)
                named = [candidate for candidate in deploy.COMMANDS if candidate in str(raised.exception)]
                self.assertTrue(named, str(raised.exception))
                self.assertTrue(all(layout in deploy.COMMANDS[candidate][1] for candidate in named))
        with patch.object(deploy, "sql", return_value="x|t"), \
                self.assertRaisesRegex(deploy.Refused, "unexpected_mirror_database"):
            deploy.mirror_layout({})

    def test_compact_storage_budget_counts_retained_barcodes(self):
        h = self._compact_harness()
        deploy.run(f"compact-build {h.ref}")
        original_sql = cast(Mock, deploy.sql)

        with contextlib.closing(sqlite3.connect(":memory:")) as db:
            db.executescript("""ATTACH DATABASE ':memory:' AS pg_catalog;
                CREATE TABLE pg_catalog.pg_namespace (oid, nspname);
                CREATE TABLE pg_catalog.pg_class (oid, relnamespace, relname, relkind);
                INSERT INTO pg_namespace VALUES (1, 'mb_pruned'), (2, 'public');
                INSERT INTO pg_class VALUES (1, 1, 'delta_release_barcode', 'r'),
                    (2, 1, 'mb_release_barcode', 'v'), (3, 2, 'mb_release_barcode', 'r'),
                    (4, 2, 'mb_release', 'r');""")
            sizes = {1: deploy.COMPACT_RELATION_CAP - 1, 3: 1}
            db.create_function("pg_total_relation_size", 1, sizes.__getitem__)

            def sql(env: dict[str, str], statement: str, **kwargs: object):
                if "pg_total_relation_size" in statement:
                    return str(cast(int, db.execute(statement).fetchall()[0][0]))
                return cast(str, original_sql(env, statement, **kwargs))

            with patch.object(deploy, "sql", side_effect=sql):
                deploy.run(f"compact-status {h.ref}")
                size = cast(int, json.loads(h.output[-1])["compact_bytes"])
                self.assertEqual(size, deploy.COMPACT_RELATION_CAP)
                with self.assertRaisesRegex(deploy.Refused, "compact_candidate_not_ready"):
                    deploy.run(f"compact-activate {h.ref} {printed_plan(h.output)}")

    def test_rollback_withdraws_every_compact_plan_and_fresh_status_recovers(self):
        h = self._compact_harness()
        ref, state = h.ref, h.state

        deploy.run(f"compact-build {ref}")
        built_plan = printed_plan(h.output)
        deploy.run(f"compact-activate {ref} {built_plan}")
        active_plan = printed_plan(h.output)
        deploy.run(f"compact-status {ref}")
        status_plan = printed_plan(h.output)
        self.assertEqual(status_plan, active_plan)

        deploy.run(f"rollback {ref}")
        before = (state["installed"], state["timer"], state["active"], state["rows"])
        for mode in ("compact-resume", "compact-activate", "compact-undo"):
            with self.subTest(after_rollback=mode):
                with self.assertRaisesRegex(deploy.Refused, r"stale_compact_plan.*compact-status"):
                    deploy.run(f"{mode} {ref} {status_plan}")
                self.assertEqual((state["installed"], state["timer"], state["active"], state["rows"]), before)
        state["compact_seq"] = h.seq_digest(190901)
        h.write_store(190901)
        with self.assertRaisesRegex(deploy.Refused, r"stale_compact_plan.*compact-status"):
            deploy.run(f"compact-retire {ref} {status_plan}")
        self.assertTrue(state["rows"])
        state["compact_seq"] = state["row_seq"]
        h.write_store(190900)

        h.output.clear()
        state["on_compact_status"] = lambda: deploy.run(f"rollback {ref}")
        with self.assertRaisesRegex(deploy.Refused, "stopped_during_plan"):
            deploy.run(f"compact-status {ref}")
        self.assertEqual(len(h.output), 1)
        self.assertIn("staging timer disabled", h.output[0])

        deploy.run(f"compact-status {ref}")
        fresh_plan = printed_plan(h.output)
        self.assertNotEqual(fresh_plan, status_plan)
        deploy.run(f"compact-resume {ref} {fresh_plan}")
        self.assertEqual(state["timer"], "enabled")
        deploy.run(f"compact-pause {ref}")
        self.assertEqual(state["timer"], "disabled")
        deploy.run(f"compact-resume {ref} {fresh_plan}")
        self.assertEqual(state["timer"], "enabled")

        deploy.run(f"compact-pause {ref}")
        real_stopping = deploy.stopping
        stopped: list[bool] = []

        def stop_before_arm():
            if not stopped:
                stopped.append(True)
                deploy.run(f"rollback {ref}")
            return real_stopping()

        with patch.object(deploy, "stopping", side_effect=stop_before_arm), \
                self.assertRaisesRegex(deploy.Refused, r"stale_compact_plan.*compact-status"):
            deploy.run(f"compact-resume {ref} {fresh_plan}")
        self.assertEqual(state["timer"], "disabled")

        deploy.run(f"compact-status {ref}")
        undo_plan = printed_plan(h.output)
        self.assertNotIn(undo_plan, (status_plan, fresh_plan))
        deploy.run(f"compact-undo {ref} {undo_plan}")
        self.assertFalse(state["active"])
        deploy.run(f"plan {ref}")
        row_plan = h.output[-1].split()[-1]
        saved_receipt = (h.deploy_dir / "plan.sha256").read_bytes()
        deploy.run(f"mirror-plan {ref}")
        mirror_plan_digest = printed_plan(h.output)
        saved_mirror = (h.deploy_dir / deploy.MIRROR_RECEIPT).read_bytes()
        deploy.run(f"rollback {ref}")
        (h.deploy_dir / "plan.sha256").write_bytes(saved_receipt)
        with self.assertRaisesRegex(deploy.Refused, r"stale_plan.*plan"):
            deploy.run(f"apply {ref} {row_plan}")
        (h.deploy_dir / deploy.MIRROR_RECEIPT).write_bytes(saved_mirror)
        with self.assertRaisesRegex(deploy.Refused, r"stale_plan.*mirror-plan"):
            deploy.run(f"mirror-record {ref} {mirror_plan_digest}")
        self.assertEqual(state["timer"], "disabled")


@unittest.skipUnless(os.environ.get("MB_REFRESH_TEST_POSTGRES") == "disposable-ci", "disposable CI PostgreSQL")
class MirrorPostgresTest(unittest.TestCase):
    """The release command's grants and title clear before and after confirmation and edition search."""

    def setUp(self):
        port = int(os.environ.get("PGPORT", "5432"))
        admin = {"PATH": os.environ["PATH"], "PGHOST": "127.0.0.1", "PGHOSTADDR": "127.0.0.1", "PGPORT": str(port),
                 "PGUSER": "postgres", "PGDATABASE": "nntune_mb_import_ci", "PGPASSWORD": "synthetic-fixture-only"}
        self.env = admin
        self.assertEqual(self.sql("SELECT current_database(), current_user, pg_is_in_recovery()"),
                         "nntune_mb_import_ci|postgres|f")
        self.role = {name: f"mb_{name}_{os.getpid()}" for name in ("replay", "api", "readers", "worker", "partial",
                                                                   "other")}
        for role in self.role.values():
            self.sql(f"CREATE ROLE {role}")
            self.addCleanup(self.sql, f"DROP ROLE {role}", env=admin)
        database = f"mb_release_fixture_{os.getpid()}"
        self.sql(f"CREATE DATABASE {database}")
        self.addCleanup(self.sql, f"DROP DATABASE {database} WITH (FORCE)", env=admin)
        self.env = {**admin, "PGDATABASE": database}
        root = Path(__file__).resolve().parents[3]
        for migration in ("0001_mb_mirror.sql", "0014_mb_import_resume_dlq.sql", "0016_mb_track.sql",
                          "0030_mb_mirror_w6b.sql", "0064_mb_cc0_refresh_state.sql", "0065_mb_mirror_slim.sql",
                          "0105_mb_track_title.sql"):
            self.sql((root / "migrations" / migration).read_text())
        for table, (names, _, _) in TABLES.items():
            rows = (Path(__file__).parent / "expected" / f"mbdump-{table}.tsv").read_text()
            self.sql(f"COPY mb_{table} ({names.replace(' ', ',')},updated_at) FROM STDIN;\n{rows}\\.\n")
        self.remote = f"190900|31|{'d' * 64}"
        tables = ",".join(f"public.mb_{name}" for name in deploy.TABLES)
        self.sql(f"""INSERT INTO {deploy.CHECKPOINT} VALUES (true,190900,31,now(),'{'d' * 64}');
            GRANT SELECT, INSERT, UPDATE, DELETE ON {tables} TO {self.role['replay']};
            GRANT SELECT, UPDATE ON {deploy.CHECKPOINT} TO {self.role['replay']};""")

    def sql(self, text: str, env: dict[str, str] | None = None):
        return subprocess.run(["psql", "-XqAt", "-v", "ON_ERROR_STOP=1"], input=text, env=env or self.env, text=True,
                              check=True, capture_output=True, timeout=30).stdout.strip()

    def add_writer_columns(self):
        self.sql((Path(__file__).resolve().parents[3] / "migrations/0121_mb_title_confirmation.sql").read_text())

    def apply(self):
        """The readers' grant as every apply commits it, beside the replay role's grants."""
        deploy.sql(self.env, f"BEGIN;\n{deploy.READERS}\nCOMMIT;",
                   variables=("-v", f"replay_role={self.role['replay']}"))

    def granted(self):
        """The roles holding SELECT on the checkpoint table itself, other than its owner."""
        return set(self.sql(f"""SELECT x.grantee::regrole FROM pg_class c, aclexplode(c.relacl) x
            WHERE c.oid = '{deploy.CHECKPOINT}'::regclass AND x.privilege_type = 'SELECT'
              AND x.grantee <> c.relowner""").split())

    def readable(self):
        """The fixture roles for which a reader's has_table_privilege check on the checkpoint passes."""
        return {name for name, role in self.role.items()
                if self.sql(f"SELECT has_table_privilege('{role}', '{deploy.CHECKPOINT}', 'SELECT')") == "t"}

    def test_postgres_apply_gives_the_checkpoint_to_whole_table_readers_of_mb_track_only(self):
        role = self.role
        self.sql(f"""GRANT SELECT ON public.mb_track, public.mb_recording TO {role['api']};
            GRANT SELECT (singleton, sequence) ON {deploy.CHECKPOINT} TO {role['api']};
            GRANT SELECT ON public.mb_track TO {role['readers']};
            GRANT {role['readers']} TO {role['worker']};
            GRANT SELECT (release_mbid, recording_mbid, medium_no, track_no, title) ON public.mb_track
                TO {role['partial']};
            GRANT SELECT ON public.mb_recording, public.mb_release TO {role['other']};""")
        self.assertEqual(self.granted(), {role["replay"]})
        # The next writer's migration adds columns between two applies; each apply converges on the same grants.
        for step in ("apply at 0105", "apply again", "apply after the writer's columns"):
            with self.subTest(step):
                if step == "apply after the writer's columns":
                    self.add_writer_columns()
                self.apply()
                self.assertEqual(self.granted(), {role["replay"], role["api"], role["readers"]})
                self.assertEqual(self.readable(), {"replay", "api", "readers", "worker"})

    def test_postgres_apply_with_no_reader_of_mb_track_grants_nothing(self):
        self.sql(f"""GRANT SELECT ON public.mb_track TO PUBLIC;
            GRANT SELECT (title) ON public.mb_track TO {self.role['partial']};""")
        self.apply()
        self.assertEqual(self.granted(), {self.role["replay"]})
        self.assertEqual(self.readable(), {"replay"})

    def test_postgres_compact_activation_needs_the_named_api_login_to_read_it(self):
        self.add_writer_columns()
        replay, api, other, group, migrator = (self.role[k] for k in ("replay", "api", "other", "readers", "worker"))
        database = f"ts-nntunev2-reader{os.getpid()}-db"
        rows = [f"public.mb_{name}" for name in deploy.TABLES]
        unread = ["public.mb_recording_url", "public.mb_recording_music_video"]
        self.sql(f"""ALTER ROLE {api} LOGIN; ALTER ROLE {migrator} LOGIN PASSWORD 'synthetic-fixture-only';
            GRANT SELECT ON {", ".join(rows)} TO {other}, {migrator};
            GRANT SELECT ON {deploy.CHECKPOINT} TO {migrator};
            GRANT SELECT ON {", ".join(row for row in rows if row not in unread)} TO {api};
            GRANT SELECT ON {", ".join(unread)} TO {group};
            CREATE EXTENSION roaringbitmap;""")
        loaded = ("public.mb_recording_credit", "public.mb_recording_display_title")
        migrations = Path(__file__).resolve().parents[3] / "migrations"
        for migration in ("0086_mb_recording_credit.sql", "0088_mb_recording_display_title.sql",
                          "0091_mb_release_barcode.sql"):
            # The grants copy those of a search view this fixture lacks.
            self.sql((migrations / migration).read_text().partition("DO $$")[0])
        self.sql(f"""INSERT INTO {loaded[0]} SELECT mbid, 0, mbid, 'Red', '' FROM public.mb_recording;
            INSERT INTO {loaded[1]} VALUES ('88888888-8888-4888-8888-888888888888', 'Red Bar');
            INSERT INTO mb_release_barcode VALUES ('55555555-5555-4555-8555-555555555555', '{1:014}');
            GRANT SELECT, INSERT, UPDATE ON mb_release_barcode TO {migrator};
            GRANT SELECT ON {", ".join(loaded)}, public.mb_release_barcode TO {api};
            GRANT TRIGGER, UPDATE ON {deploy.CHECKPOINT} TO {migrator};
            GRANT SELECT, INSERT, UPDATE, DELETE ON {", ".join(loaded)} TO {migrator}""")
        self.sql(f'CREATE DATABASE "{database}" TEMPLATE {self.env["PGDATABASE"]}')
        self.addCleanup(self.sql, f'DROP DATABASE "{database}" WITH (FORCE)', env=self.env)
        self.env = {**self.env, "PGDATABASE": database}
        self.sql(f'GRANT CREATE ON DATABASE "{database}" TO {migrator}')
        coordinator = {**self.env, "PGUSER": migrator}
        work = Path(self.enterContext(tempfile.TemporaryDirectory()))
        (work / deploy.ARMED).touch()
        self.enterContext(patch.object(deploy, "DEPLOY", work))
        packed_schema = "SELECT to_regnamespace('mb_pruned')"

        def build():
            with (patch.object(deploy, "applier_locks", contextlib.nullcontext), patch.object(deploy, "quiet"),
                  patch.object(deploy, "title_state", return_value="untitled"),
                  patch.object(deploy, "compact_links", return_value=deploy.COMPACT_LINKS_SHA),
                  patch.object(deploy, "source_state", return_value=self.remote),
                  patch.object(deploy, "compact_status", side_effect=lambda _: (
                      False, self.remote, self.remote if self.sql(packed_schema) else None)), patch("builtins.print")):
                deploy.compact("compact-build", "a" * 40, None, lambda path: (migrations.parent / path).read_bytes(),
                               coordinator, None)

        with patch.object(deploy, "DISK_CAP", 2 * deploy.COMPACT_RELATION_CAP):
            with self.assertRaisesRegex(deploy.Refused, "insufficient_disk_headroom"):
                build()
            self.assertFalse(self.sql(packed_schema))

        schema = f"SET search_path = pg_catalog; SELECT {deploy.SCHEMA}"
        planned = self.sql(schema)
        for right, table in ((right, table) for table, rights in ((deploy.CHECKPOINT, ("TRIGGER", "UPDATE")),
                             ("mb_release_barcode", ("SELECT", "INSERT", "UPDATE")),
                             *((table, ("SELECT", "INSERT", "UPDATE", "DELETE")) for table in loaded)) for right in rights):
            kind = "barcode" if table == "mb_release_barcode" else "recording"
            with self.subTest(f"a build without {right} on {table}"):
                self.sql(f"REVOKE {right} ON {table} FROM {migrator}")
                with self.assertRaisesRegex(deploy.Refused, f"compact_{kind}_rights_missing"):
                    build()
                self.assertEqual((self.sql(packed_schema), self.sql(schema)), ("", planned))
                self.sql(f"GRANT {right} ON {table} TO {migrator}")
        build()
        self.assertEqual(self.sql(schema), planned)  # Or mirror-plan would refuse while a packed copy exists.
        for table, function in (("mb_cc0_refresh_state", "mb_barcode_follows_release"), ("mb_release", "mb_barcodes_return"),
                                ("mb_recording", "mb_recordings_return")):
            with self.subTest(f"{function} on {table}"):  # Only the packed copy's own two triggers are left out.
                self.assertNotEqual(self.sql(f"""BEGIN; CREATE TRIGGER stray AFTER UPDATE ON public.{table}
                    FOR EACH ROW EXECUTE FUNCTION mb_pruned.{function}(); {schema}; ROLLBACK;"""), planned)

        def packed():
            """Whether the API would switch layout, and who may use the packed one."""
            return self.sql("""SELECT EXISTS (SELECT FROM pg_class WHERE relnamespace = n.oid
                    AND relname = 'mb_cutover_active'),
                (SELECT string_agg(x.grantee::regrole::text, ' ' ORDER BY x.grantee::regrole::text)
                 FROM aclexplode(n.nspacl) x WHERE x.grantee <> n.nspowner)
                FROM pg_namespace n WHERE nspname = 'mb_pruned'""")

        def refused(reason: str, step, *args: str):
            with self.assertRaisesRegex(deploy.Refused, reason):
                step(coordinator, *args)
            self.assertEqual(packed(), "f|")

        def switch(_):
            """compact-activate up to its first change to the host."""
            receipt = deploy.compact_receipt("a" * 40, False, self.remote, self.remote, coordinator)
            with (patch.object(deploy, "applier_locks", contextlib.nullcontext), patch.object(deploy, "quiet"),
                  patch.object(deploy, "title_state", return_value="untitled"),
                  patch.object(deploy, "source_state", return_value=self.remote),
                  patch.object(deploy, "compact_links", return_value=deploy.COMPACT_LINKS_SHA),
                  patch.object(deploy, "compact_status", return_value=(False, self.remote, self.remote)),
                  patch.object(deploy, "check_credentials"), patch.object(deploy, "runtime_role", return_value=replay),
                  patch.object(deploy, "install", side_effect=deploy.Refused("host_changed")), patch("builtins.print")):
                deploy.compact("compact-activate", "a" * 40, receipt, lambda path: (migrations.parent / path).read_bytes(),
                               coordinator, None, api)

        # `other` reads all ten tables throughout, and must not stand in for the API's login.
        refused("compact_api_reader_not_scoped", deploy.check_api_reader, api)
        self.sql(f"GRANT {group} TO {api}")
        refused("compact_api_reader_needs_set_role", deploy.check_api_reader, api)
        refused("psql_failed", deploy.activate_compact, replay, api)
        self.sql(f"GRANT {api} TO {migrator} WITH INHERIT FALSE, SET TRUE; GRANT UPDATE ON public.mb_url TO {api}")
        refused("compact_api_reader_not_scoped", deploy.check_api_reader, api)
        self.sql(f"REVOKE UPDATE ON public.mb_url FROM {api}")
        deploy.check_api_reader(coordinator, api)
        self.sql(f"UPDATE {deploy.COMPACT_STATE} SET revision = revision + 1")
        refused("psql_failed", deploy.activate_compact, replay, api)
        self.sql(f"UPDATE {deploy.COMPACT_STATE} SET revision = revision - 1")
        for kind in (1, 2):  # Artist names, then release titles.
            with self.subTest(trigrams=kind):
                self.sql(f"UPDATE mb_pruned.mb_title_trigrams SET kind = kind + 10 WHERE kind = {kind}")
                refused("psql_failed", deploy.activate_compact, replay, api)
                self.sql(f"UPDATE mb_pruned.mb_title_trigrams SET kind = {kind} WHERE kind = {kind + 10}")
        self.sql("ALTER TABLE mb_pruned.mb_release_rank_pages RENAME TO away")
        refused("psql_failed", deploy.activate_compact, replay, api)
        self.sql("ALTER TABLE mb_pruned.away RENAME TO mb_release_rank_pages")
        # A release without a row may have a mark. These sort before every release here.
        marks = """INSERT INTO mb_pruned.delta_release_barcode
            SELECT lpad(to_hex(n), 32, '0')::uuid FROM generate_series(1, 1000) n"""
        empty = "TRUNCATE mb_pruned.delta_release_barcode"
        barcode_view = self.sql("SELECT pg_get_viewdef('mb_pruned.mb_release_barcode'::regclass)")
        view = "CREATE OR REPLACE VIEW mb_pruned.mb_release_barcode AS "
        for early, fault, mend in (
            ("compact_barcode_entry_missing",
             f"{marks}; INSERT INTO mb_pruned.delta_release_barcode SELECT release_mbid FROM mb_release_barcode", empty),
            ("compact_barcode_entry_missing",  # A barcode for a release without a row. The trigger refuses one today.
             f"""SET session_replication_role = replica;
                INSERT INTO mb_pruned.delta_release_barcode VALUES ('ffffffff-ffff-4fff-8fff-ffffffffffff', '{2:014}')""",
             empty),
            ("host_changed", f"{view} SELECT * FROM mb_release_barcode WHERE false", view + barcode_view),
            ("psql_failed", f"REVOKE SELECT ON mb_release_barcode FROM {migrator}",
             f"GRANT SELECT ON mb_release_barcode TO {migrator}"),
        ):
            with self.subTest(fault):
                self.sql(fault)
                try:
                    refused("psql_failed", deploy.activate_compact, replay, api)  # The proof, under its lock.
                    refused(early, switch)  # What comes before the first change to the host.
                finally:
                    self.sql(mend)
        for table in (*loaded, "public.mb_release_barcode"):
            with self.subTest(hidden=table):  # From the packed view's owner alone, so its own look would miss nothing.
                self.sql(f"""ALTER TABLE {table} ENABLE ROW LEVEL SECURITY;
                    CREATE POLICY api_only ON {table} TO {api} USING (true)""")
                refused("psql_failed", deploy.activate_compact, replay, api)
                self.sql(f"DROP POLICY api_only ON {table}; ALTER TABLE {table} DISABLE ROW LEVEL SECURITY")
        self.sql(marks)
        refused("host_changed", switch)
        self.sql("UPDATE mb_pruned.mb_recording_track_pages SET bucket = -1 - bucket")
        refused("psql_failed", deploy.activate_compact, replay, api)
        self.sql("UPDATE mb_pruned.mb_recording_track_pages SET bucket = -1 - bucket")

        owner = self.role["partial"]
        self.sql(f"""ALTER ROLE {owner} LOGIN PASSWORD 'synthetic-fixture-only';
            ALTER TABLE public.mb_release_barcode OWNER TO {owner};
            GRANT SELECT ON public.mb_release TO {owner}""")

        def barcode(code: int, *, active: bool):
            source = work / "barcodes.tsv"
            source.write_text(f"55555555-5555-4555-8555-555555555555\t{code:014}\n")
            self.assertEqual(self.sql(f"SELECT has_schema_privilege('{owner}', 'mb_pruned', 'USAGE')"), "f")
            result = subprocess.run([sys.executable, "-I", str(Path(deploy.__file__).with_name("release_barcode_load.py")),
                                     "load", str(source), "--pause", "0"], env={**self.env, "PGUSER": owner},
                                    capture_output=True, text=True, timeout=30)
            if active:
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("packed barcode load requires write access", result.stderr)
            else:
                self.assertEqual(result.returncode, 0, result.stderr)
            return self.sql("SELECT barcode FROM public.mb_release_barcode")

        self.assertEqual(barcode(2, active=False), f"{2:014}")
        for _ in range(2):  # A retry converges on the same grants.
            deploy.activate_compact(coordinator, replay, api)
            self.assertEqual(packed(), "t|" + " ".join(sorted((replay, api, other))))
        self.assertEqual(barcode(3, active=True), f"{2:014}")  # The public upsert rolled back too.
        for reader in (api, other):
            self.assertEqual(self.sql(f"""SET ROLE {reader};
                SELECT name FROM mb_pruned.mb_artist_like('%First%');
                SELECT mbid FROM mb_pruned.mb_release_like('%A release%') r(mbid)"""),
                "First Artist\n55555555-5555-4555-8555-555555555555")
        for reader in (api, other, replay):
            self.assertEqual(self.sql(f"SET ROLE {reader}; SELECT barcode FROM mb_pruned.mb_release_barcode"), f"{2:014}")
            for table in ("mb_release_barcode", "delta_release_barcode"):
                self.assertEqual(self.sql(f"""SELECT has_table_privilege('{reader}', 'mb_pruned.{table}', 'SELECT'),
                    has_table_privilege('{reader}', 'mb_pruned.{table}', 'INSERT, UPDATE, DELETE')"""), "t|f")
            self.assertEqual(self.sql(f"SET ROLE {reader}; SELECT title FROM mb_pruned.mb_recording_display_title"), "Red Bar")
            for table in (f"{kind}_recording_{name}" for kind in ("mb", "delta") for name in ("credit", "display_title")):
                self.assertEqual(self.sql(f"""SELECT has_table_privilege('{reader}', 'mb_pruned.{table}', 'SELECT'),
                    has_table_privilege('{reader}', 'mb_pruned.{table}', 'INSERT, UPDATE, DELETE')"""), "t|f")

        def load(name: str):
            """One credit and one display title in place of all there are, except the credits of other recordings."""
            source = work / "loaded.tsv"
            with patch.dict(os.environ, coordinator, clear=True):
                source.write_text(f"{recording}\t0\t{recording}\t{name}\t\n")
                load_credits(source, 1, 0)
                source.write_text(f"{recording}\t{name}\n")
                load_display_titles(source, True, 1, 0)

        def shown(layout):
            return self.sql(f"""SET ROLE {api}; TABLE {layout}.mb_recording_display_title;
                SELECT credited_name FROM {layout}.mb_recording_credit WHERE recording_mbid = '{recording}'""")
        recording = "dddddddd-dddd-4ddd-8ddd-dddddddddddd"
        load("New")
        self.assertEqual(shown("mb_pruned"), f"{recording}|New\nNew")
        deploy.undo_compact(coordinator)
        self.assertEqual(packed(), "f|")
        self.assertEqual(barcode(4, active=False), f"{4:014}")
        self.assertEqual(shown("public"), f"{recording}|New\nNew")  # Before any packet, replay has nothing to hand back.

        def until(reached: str, running: Callable[[], bool]):
            limit = time.monotonic() + 30
            while self.sql(reached) != "t":
                self.assertTrue(running(), "it ended too early")
                self.assertLess(time.monotonic(), limit)
                time.sleep(0.05)

        @contextlib.contextmanager
        def held(table: str, mode: str):
            with subprocess.Popen(["psql", "-Xq"], stdin=subprocess.PIPE, env=self.env, text=True) as holder:
                try:
                    assert holder.stdin is not None
                    holder.stdin.write(f"BEGIN; LOCK TABLE {table} IN {mode} MODE;\n")
                    holder.stdin.flush()
                    until(f"SELECT EXISTS (SELECT FROM pg_locks WHERE relation = '{table}'::regclass AND granted "
                          f"AND mode = '{mode.title().replace(' ', '')}Lock')", lambda: holder.poll() is None)
                    yield
                finally:
                    holder.kill()

        def waits(work: Future[None] | Future[str], lock: str):
            until(f"SELECT EXISTS (SELECT FROM pg_locks WHERE NOT granted AND {lock})", lambda: not work.done())

        def reload_barcode():
            source = work / "barcodes.tsv"
            source.write_text(f"55555555-5555-4555-8555-555555555555\t{5:014}\n")
            loader = Path(deploy.__file__).with_name("release_barcode_load.py")
            subprocess.run([sys.executable, "-I", str(loader), "load", str(source), "--pause", "0"],
                           env=coordinator, check=True, timeout=30)

        with self.subTest("undo during a post-packet barcode load"), ThreadPoolExecutor() as pool:
            deploy.activate_compact(coordinator, replay, api)
            self.sql(f"UPDATE {deploy.COMPACT_STATE} SET sequence = sequence + 1")
            with held("mb_pruned.delta_release_barcode", "SHARE"):
                loading = pool.submit(reload_barcode)
                waits(loading, "relation = 'mb_pruned.delta_release_barcode'::regclass")
                deploy.undo_compact(coordinator)
            loading.result()
            self.assertEqual(self.sql("SELECT barcode FROM public.mb_release_barcode"), f"{5:014}")
            self.sql(f"UPDATE {deploy.COMPACT_STATE} SET sequence = sequence - 1")

        for table, packet in ((t, p) for p in (False, True) for t in loaded):
            overlay = table.replace("public.mb_", "mb_pruned.delta_")
            name = f"{overlay} {packet}"
            with self.subTest(loading=overlay, packet=packet), ThreadPoolExecutor() as pool:
                deploy.activate_compact(coordinator, replay, api)
                if packet:
                    self.sql(f"UPDATE {deploy.COMPACT_STATE} SET sequence = sequence + 1")
                # An undo gives up after 5 s. A full chunk can take longer than that.
                replaying: Future[str] | None = None
                with held(overlay, "SHARE"):
                    loading = pool.submit(load, name)
                    waits(loading, f"relation = '{overlay}'::regclass")
                    deploy.undo_compact(coordinator)
                    if packet:  # Replay hands the rows the overlay here, so it has to wait for what the chunk adds.
                        replaying = pool.submit(self.sql, f"UPDATE {deploy.CHECKPOINT} SET sequence = sequence + 1")
                        waits(replaying, "locktype = 'transactionid'")
                loading.result()
                if replaying is not None:
                    replaying.result()
                self.assertEqual(shown("public"), f"{recording}|{name}\n{name}")
                if packet:  # Restore the build checkpoint before the next independent switch.
                    self.sql(f"""UPDATE {deploy.CHECKPOINT} SET sequence = sequence - 1;
                        UPDATE {deploy.COMPACT_STATE} SET sequence = sequence - 1""")
        with self.subTest("a load while a switch compares the layouts"), ThreadPoolExecutor() as pool:
            with held("mb_pruned.mb_title_trigrams", "ACCESS EXCLUSIVE"):
                switching = pool.submit(deploy.activate_compact, coordinator, replay, api)
                waits(switching, "relation = 'mb_pruned.mb_title_trigrams'::regclass")
                loading = pool.submit(load, "Switch")
                waits(loading, "locktype = 'transactionid'")
            switching.result()
            loading.result()
            deploy.undo_compact(coordinator)
            self.assertEqual(shown("public"), f"{recording}|Switch\nSwitch")
        self.sql(f"TRUNCATE {', '.join(loaded)}")
        deploy.activate_compact(coordinator, replay, api)  # Healthy before the first load of either.

    def test_edition_search_follows_confirmation_and_search_reader_grants(self):
        migrations = Path(__file__).resolve().parents[3] / "migrations"
        self.sql((migrations / "0077_mb_search_views.sql").read_text())
        self.add_writer_columns()
        role = self.role
        self.sql(f"""GRANT SELECT ON mb_track TO {role['readers']}, {role['api']}, {role['partial']};
            GRANT SELECT ON mb_search_track TO {role['readers']};
            GRANT {role['readers']} TO {role['worker']};
            GRANT SELECT (mbid) ON mb_search_track TO {role['partial']};
            UPDATE mb_cc0_refresh_state SET titles_sequence = sequence;
            UPDATE mb_track SET title = (SELECT string_agg(md5(i::text), '') FROM generate_series(1,250) i)
                WHERE title IS NOT NULL;""")
        self.apply()
        migration = (migrations / "0122_mb_search_edition.sql").read_text()
        self.sql(migration)

        def search(reader):
            return self.sql(f"SET ROLE {role[reader]}; SELECT length(title) FROM mb_search_edition")

        def reads(reader):
            return self.sql(f"SELECT has_table_privilege('{role[reader]}', 'mb_search_edition', 'SELECT')") == "t"

        self.assertEqual(search("worker"), "8000")
        self.assertFalse(reads("api"))
        self.sql(f"GRANT SELECT ON mb_search_track TO {role['api']}")
        self.apply()
        self.assertEqual({name for name in role if reads(name)}, {"readers", "worker", "api"})
        self.sql(migration)
        self.assertEqual(self.sql("SELECT revision FROM mb_cc0_refresh_state"), "1")
        self.sql("UPDATE mb_cc0_refresh_state SET sequence=sequence+1")
        self.assertEqual(search("api"), "")
        self.sql("UPDATE mb_cc0_refresh_state SET titles_sequence=sequence")
        self.assertEqual(search("api"), "8000")
        self.sql("UPDATE mb_cc0_refresh_state SET titles_sequence=NULL")
        self.assertEqual(search("api"), "")

    def test_postgres_titles_clear_withdraws_the_confirmation_with_the_titles_or_neither(self):
        root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, root)
        deploy_dir, work = root / "deploy", root / "work"
        deploy_dir.mkdir()
        work.mkdir()
        (deploy_dir / deploy.ARMED).touch()

        def titled_store():
            (work / "source.sqlite").unlink(missing_ok=True)
            with contextlib.closing(sqlite3.connect(work / "source.sqlite")) as db, db:
                db.executescript(f"""CREATE TABLE state (seq INTEGER, digest TEXT, timestamp TEXT, sql TEXT);
                    INSERT INTO state VALUES (190900, '{'d' * 64}', 't', NULL);
                    CREATE TABLE track (id INTEGER PRIMARY KEY, recording INTEGER, medium INTEGER, position INTEGER,
                                        name TEXT);
                    INSERT INTO track VALUES (70, 50, 60, 1, 'A recording (2009 remaster)');
                    CREATE TABLE track_title (since INTEGER NOT NULL, state TEXT NOT NULL);
                    INSERT INTO track_title VALUES (190900, 'published');
                    PRAGMA user_version=3;""")
            # Two editions of one recording print it differently; medium 2 stays untitled.
            self.sql("""UPDATE public.mb_track SET title = CASE
                WHEN release_mbid <> '55555555-5555-4555-8555-555555555555' THEN 'A recording (Leeds session)'
                WHEN track_no = 1 THEN 'A recording (2009 remaster)' ELSE 'A recording (live)' END
                WHERE medium_no = 1""")

        def state():
            titles, checkpoint = self.sql(f"""SELECT count(title), (SELECT to_jsonb(s) FROM {deploy.CHECKPOINT} s)
                FROM public.mb_track""").split("|", 1)
            checkpoint = json.loads(checkpoint)
            return int(titles), checkpoint.get("titles_sequence", "absent"), checkpoint.get("revision", "absent")

        def clear(late_title=False):
            real = deploy.sql

            def sql(env, statement, **kwargs):
                out = real(env, statement, **kwargs)
                if late_title and "COPY (" in statement:
                    # A title written after the export: the clear must find it and change nothing.
                    self.sql("UPDATE public.mb_track SET title = 'A recording (demo)' WHERE medium_no = 2")
                return out
            with patch.multiple(deploy, DEPLOY=deploy_dir, WORK=work, free=Mock(return_value=1 << 40), sql=sql,
                                live_mirror=Mock(return_value={"archiver_failing": False, "inactive_slots": 0})), \
                    patch("builtins.print"):
                deploy.clear_titles(self.env, self.remote)

        for schema in ("0105", "0105 and the writer's columns"):
            with self.subTest(schema):
                if schema != "0105":
                    self.add_writer_columns()
                    self.sql(f"UPDATE {deploy.CHECKPOINT} SET titles_sequence = 190900, revision = 7")
                confirmed = ("absent", "absent") if schema == "0105" else (190900, 7)
                titled_store()
                self.assertEqual(state(), (3, *confirmed))
                with self.assertRaisesRegex(deploy.Refused, "psql_failed"):
                    clear(late_title=True)
                self.assertEqual(state(), (4, *confirmed))
                clear()
                withdrawn = ("absent", "absent") if schema == "0105" else (None, 8)
                self.assertEqual(state(), (0, *withdrawn))
                # A retry after the clear committed changes nothing more.
                clear()
                self.assertEqual(state(), (0, *withdrawn))

    def test_postgres_compact_layout_blocks_row_apply_and_rollback_withdraws_compact_plans(self):
        self.add_writer_columns()
        replay, api, migrator = (self.role[name] for name in ("replay", "api", "worker"))
        database = f"ts-nntunev2-guard{os.getpid()}-db"
        rows = [f"public.mb_{name}" for name in deploy.TABLES]
        loaded = ("public.mb_recording_credit", "public.mb_recording_display_title")
        migrations = Path(__file__).resolve().parents[3] / "migrations"
        self.sql((migrations / "0070_mb_recording_credits.sql").read_text())
        for migration in ("0086_mb_recording_credit.sql", "0088_mb_recording_display_title.sql",
                          "0091_mb_release_barcode.sql"):
            self.sql((migrations / migration).read_text().partition("DO $$")[0])
        self.sql(f"""ALTER ROLE {api} LOGIN;
            ALTER ROLE {replay} LOGIN PASSWORD 'synthetic-fixture-only';
            ALTER ROLE {migrator} LOGIN PASSWORD 'synthetic-fixture-only';
            INSERT INTO {loaded[0]} SELECT mbid, 0, mbid, 'Red', '' FROM public.mb_recording;
            INSERT INTO {loaded[1]} VALUES ('88888888-8888-4888-8888-888888888888', 'Red Bar');
            INSERT INTO public.mb_release_barcode VALUES ('55555555-5555-4555-8555-555555555555', '{1:014}');
            CREATE EXTENSION roaringbitmap;""")
        self.sql(f'CREATE DATABASE "{database}" TEMPLATE {self.env["PGDATABASE"]}')
        self.addCleanup(self.sql, f'DROP DATABASE "{database}" WITH (FORCE)', env=self.env)
        self.env = {**self.env, "PGDATABASE": database}
        self.sql(f"""GRANT CREATE ON DATABASE "{database}" TO {migrator};
            GRANT TEMP ON DATABASE "{database}" TO {replay};
            GRANT USAGE ON SCHEMA public TO {replay};
            GRANT SELECT ON {", ".join(rows)}, {", ".join(loaded)}, public.mb_release_barcode TO {api};
            GRANT SELECT, INSERT, UPDATE, DELETE ON {", ".join(rows)} TO {replay};
            GRANT SELECT, UPDATE ON {deploy.CHECKPOINT} TO {replay};
            GRANT SELECT ON public.mb_import_cursor TO {migrator};
            GRANT SELECT, TRIGGER, UPDATE ON {deploy.CHECKPOINT} TO {migrator};
            GRANT SELECT ON {", ".join(rows)} TO {migrator};
            GRANT SELECT, INSERT, UPDATE ON public.mb_release_barcode TO {migrator};
            GRANT SELECT, INSERT, UPDATE, DELETE ON {", ".join(loaded)} TO {migrator};
            GRANT {api} TO {migrator} WITH INHERIT FALSE, SET TRUE;""")

        coordinator = {**self.env, "PGUSER": migrator, "PGPASSWORD": "synthetic-fixture-only"}
        runtime_env = {**self.env, "PGUSER": replay, "PGPASSWORD": "synthetic-fixture-only"}
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        deploy_dir, work, code, units = root / "deploy", root / "work", root / "code", root / "units"
        for directory in (deploy_dir, work, code, units):
            directory.mkdir()
        store_path = work / "source.sqlite"
        next_digest = "e" * 64

        def write_store(seq: int, digest: str, outbox: bytes | None = None, titled: bool = False):
            store_path.unlink(missing_ok=True)
            track_name = "'A recording (live)'" if titled else "NULL"
            with contextlib.closing(sqlite3.connect(store_path)) as db, db:
                db.executescript(f"""CREATE TABLE state (seq INTEGER, digest TEXT, timestamp TEXT, sql BLOB);
                    CREATE TABLE release (id INTEGER PRIMARY KEY, gid TEXT);
                    CREATE TABLE recording (id INTEGER PRIMARY KEY, gid TEXT, name TEXT);
                    CREATE TABLE medium (id INTEGER PRIMARY KEY, release INTEGER, position INTEGER);
                    CREATE TABLE track (id INTEGER PRIMARY KEY, recording INTEGER, medium INTEGER, position INTEGER, name TEXT);
                    CREATE TABLE track_title (since INTEGER NOT NULL, state TEXT NOT NULL);
                    INSERT INTO state VALUES ({seq}, '{digest}', '2026-12-01T00:00:00+00:00', NULL);
                    INSERT INTO release VALUES (1, '55555555-5555-4555-8555-555555555555');
                    INSERT INTO recording VALUES (1, '88888888-8888-4888-8888-888888888888', 'A recording');
                    INSERT INTO medium VALUES (1, 1, 1);
                    INSERT INTO track VALUES (1, 1, 1, 1, {track_name});
                    INSERT INTO track_title VALUES ({seq}, 'untitled');""")
                if outbox is not None:
                    db.execute("UPDATE state SET sql = ?", (outbox,))

        write_store(190900, "d" * 64)
        host: ReplayHost = {"timer": "disabled", "env": "", "migrated": 0, "journal": []}
        real_publish, real_command, real_sql = deploy.publish, deploy.command, deploy.sql

        def publish(path: Path, content: bytes, mode: int = 0o644):
            if path == Path("/etc/nntunev2/mb-replay.env"):
                host["env"] = content.decode()
            elif root in path.parents:
                real_publish(path, content, mode)

        def command(*args: str, begin: contextlib.AbstractContextManager[None] = contextlib.nullcontext(),
                    env: dict[str, str] = deploy.ENV, data: bytes | None = None, timeout: int = 30, cwd: Path | None = None):
            if args[0] == "psql":
                return real_command(*args, begin=begin, env=env, data=data, timeout=timeout, cwd=cwd)
            with begin:
                if args[0] == "journalctl":
                    if "--show-cursor" in args:
                        return f"-- cursor: {len(host['journal'])}\n".encode()
                    after, = (int(a.removeprefix("--after-cursor=")) for a in args if a.startswith("--after-cursor="))
                    return "".join(f"{line}\n" for line in host["journal"][after:]).encode()
                verb = args[1]
                if verb == "show":
                    return (b"ActiveState=active\nUnitFileState=enabled\nJob=\n"
                            if args[-1] == deploy.TIMER and host["timer"] == "enabled"
                            else b"ActiveState=inactive\nUnitFileState=static\nJob=\n")
                if verb == "enable":
                    host["timer"] = "enabled"
                elif verb == "disable":
                    host["timer"] = "disabled"
                elif verb == "start":
                    with contextlib.closing(sqlite3.connect(store_path)) as db:
                        outbox = cast(bytes | None, db.execute("SELECT sql FROM state").fetchone()[0])
                    if outbox and b"mb_pruned.mb_cc0_refresh_state" in outbox and "MB_MIRROR_LAYOUT=compact" not in (host["env"] or ""):
                        raise deploy.Refused("first_cycle_failed")
                    host["journal"].append(json.dumps({"job": "mb-live-replay", "applied": 0}))
            return b""

        def pg_sql(env: dict[str, str], statement: str, *, variables: tuple[str, ...] = (),
                   begin: contextlib.AbstractContextManager[None] = contextlib.nullcontext(), timeout: int = 30):
            result = real_sql(env, statement, variables=variables, begin=begin, timeout=timeout)
            if "mb_import_cursor') THEN" in statement:
                self.assertEqual(result, f"{database}|f")
                return "postgres|t"
            if deploy.CURSORS in statement and f"to_regclass('{deploy.CHECKPOINT}')" in statement:
                present = result.rsplit("|", 1)[-1]
                return f"postgres|{deploy.CURSOR_SHA}|{present}"
            if deploy.CURSORS in statement:
                self.assertTrue(result.startswith(f"{database}|"))
                return f"postgres|{deploy.CURSOR_SHA}"
            return result

        def migrate(env: dict[str, str], remote: str, role: str, read: Callable[[str], bytes]):
            real_sql(env, f"BEGIN;\n{deploy.READERS}\nCOMMIT;",
                     variables=("-v", f"replay_role={role}"), begin=deploy.unstopped("stopped_during_apply"))
            host["migrated"] += 1

        def read(path: str) -> bytes:
            return (migrations.parent / path).read_bytes()

        def connection(_: object, role: str) -> dict[str, str]:
            return coordinator if role == "migrator" else runtime_env

        config = SimpleNamespace(
            lstat=lambda: SimpleNamespace(st_uid=0, st_mode=0o600),
            is_symlink=lambda: False,
            read_bytes=lambda: json.dumps({"api_reader": api}).encode(),
        )
        ref = "a" * 40

        output: list[str] = []
        with (
            patch.multiple(deploy, DEPLOY=deploy_dir, WORK=work, CODE=code, UNITS=units, CONFIG=config,
                           revision=Mock(return_value=read),
                           connection=Mock(side_effect=connection),
                           applier_locks=Mock(side_effect=contextlib.nullcontext),
                           check_credentials=DEFAULT, mirror_entries=Mock(return_value=[]),
                           compact_links=Mock(return_value=deploy.COMPACT_LINKS_SHA),
                           mirror_plan=Mock(return_value={"record": [], "apply": []}),
                           migrate=Mock(side_effect=migrate), sql=Mock(side_effect=pg_sql),
                           command=Mock(side_effect=command), publish=Mock(side_effect=publish)),
            patch.object(deploy.time, "sleep"), patch("builtins.print", side_effect=output.append),
        ):
            marker = lambda: self.sql(f"SELECT to_regclass('{deploy.COMPACT_MARKER}') IS NOT NULL")

            deploy.run(f"plan {ref}")
            deploy.run(f"apply {ref} {output[-1].split()[-1]}")
            self.assertEqual((marker(), host["timer"], host["migrated"]), ("f", "enabled", 1))
            self.assertNotIn("MB_MIRROR_LAYOUT=compact", host["env"])

            deploy.run(f"rollback {ref}")
            deploy.run(f"plan {ref}")
            pre_switch_apply = output[-1].split()[-1]
            deploy.run(f"compact-build {ref}")
            built_plan = printed_plan(output)
            deploy.run(f"compact-activate {ref} {built_plan}")
            active_plan = printed_plan(output)
            self.assertEqual((marker(), host["timer"]), ("t", "disabled"))
            self.assertIn("MB_MIRROR_LAYOUT=compact", host["env"])

            for request in (f"apply {ref} {pre_switch_apply}", f"plan {ref}"):
                with self.assertRaisesRegex(deploy.Refused, r"compact_layout_active.*compact-resume.*compact-undo"):
                    deploy.run(request)
            self.assertEqual((marker(), host["timer"], host["migrated"]), ("t", "disabled", 1))
            self.assertIn("MB_MIRROR_LAYOUT=compact", host["env"])

            deploy.run(f"rollback {ref}")
            with self.assertRaisesRegex(deploy.Refused, r"stale_compact_plan.*compact-status"):
                deploy.run(f"compact-resume {ref} {active_plan}")
            self.assertEqual(host["timer"], "disabled")
            deploy.run(f"compact-status {ref}")
            post_stop_plan = printed_plan(output)
            deploy.run(f"compact-resume {ref} {post_stop_plan}")
            self.assertEqual(host["timer"], "enabled")

            deploy.run(f"compact-pause {ref}")
            self.sql(f"UPDATE {deploy.COMPACT_STATE} SET sequence = 190901, snapshot_sha256 = '{next_digest}'")
            write_store(190901, next_digest,
                        f"BEGIN;\nUPDATE {deploy.COMPACT_STATE} SET sequence=190901;\nCOMMIT;\n".encode())
            for request in (f"apply {ref} {pre_switch_apply}", f"plan {ref}"):
                with self.assertRaisesRegex(deploy.Refused, r"compact_layout_active.*compact-resume.*compact-undo"):
                    deploy.run(request)
            self.assertEqual((marker(), host["timer"], host["migrated"]), ("t", "disabled", 1))
            self.assertIn("MB_MIRROR_LAYOUT=compact", host["env"])

            self.sql(f"UPDATE {deploy.COMPACT_STATE} SET sequence = 190900, snapshot_sha256 = '{'d' * 64}'")
            write_store(190900, "d" * 64)
            deploy.run(f"compact-status {ref}")
            deploy.run(f"compact-activate {ref} {printed_plan(output)}")
            write_store(190900, "d" * 64, titled=True)
            pending_report = deploy.pending_titles(self.remote, coordinator)
            assert pending_report is not None
            for request in (f"apply {ref} {pre_switch_apply}", f"plan {ref}"):
                with self.assertRaisesRegex(deploy.Refused, r"compact_layout_active.*compact-resume.*compact-undo"):
                    deploy.run(request)
            self.assertFalse((code / deploy.GRANT).exists())
            self.assertEqual((marker(), host["timer"], host["migrated"]), ("t", "disabled", 1))
            deploy.run(f"compact-status {ref}")
            deploy.run(f"compact-undo {ref} {printed_plan(output)}")
            undone_plan = printed_plan(output)
            self.assertEqual(marker(), "f")
            self.assertNotIn("MB_MIRROR_LAYOUT=compact", host["env"])
            deploy.run(f"compact-undo {ref} {undone_plan}")
            self.assertEqual(marker(), "f")
            deploy.run(f"plan {ref}")
            self.assertEqual(cast(str, json.loads(output[-2])["title_digest"]),
                             pending_report["title_digest"])
            write_store(190900, "d" * 64)
            deploy.run(f"plan {ref}")
            deploy.run(f"apply {ref} {output[-1].split()[-1]}")
            self.assertEqual((host["timer"], host["migrated"]), ("enabled", 2))

            deploy.run(f"rollback {ref}")
            deploy.run(f"compact-status {ref}")
            deploy.run(f"compact-activate {ref} {printed_plan(output)}")
            self.sql(f"UPDATE {deploy.COMPACT_STATE} SET sequence = 190901, snapshot_sha256 = '{next_digest}'")
            write_store(190901, next_digest)
            deploy.run(f"compact-status {ref}")
            with self.assertRaisesRegex(deploy.Refused, "compact_retire_requires_dependent_migrations"):
                deploy.run(f"compact-retire {ref} {printed_plan(output)}")

            self.sql(f"""GRANT UPDATE ON public.mb_track TO {migrator};
                UPDATE public.mb_track SET title = 'Live';
                UPDATE mb_pruned.mb_track_pages SET titles = array_fill('Live'::text, ARRAY[cardinality(titles)]);
                INSERT INTO mb_pruned.delta_track SELECT *, false FROM mb_pruned.mb_track LIMIT 1;""")
            titles = """SELECT EXISTS (SELECT FROM public.mb_track WHERE title IS NOT NULL),
                EXISTS (SELECT FROM mb_pruned.mb_track_pages WHERE 'Live' = ANY(titles)),
                EXISTS (SELECT FROM mb_pruned.delta_track WHERE title IS NOT NULL)"""
            self.assertEqual(self.sql(titles), "t|t|t")
            self.sql(f"UPDATE {deploy.COMPACT_STATE} SET sequence = 190900, snapshot_sha256 = '{'d' * 64}'")
            write_store(190900, "d" * 64, titled=True)
            deploy.run(f"mirror-plan {ref}")
            proof = printed_plan(output)
            self.sql(f"UPDATE {deploy.COMPACT_STATE} SET sequence = 190901")
            for request in (f"mirror-plan {ref}", f"titles-clear {ref} {proof}"):
                with self.assertRaisesRegex(deploy.Refused, "checkpoints_differ"):
                    deploy.run(request)
            self.assertEqual(self.sql(titles), "t|t|t")
            self.sql(f"UPDATE {deploy.COMPACT_STATE} SET sequence = 190900")
            with patch.multiple(deploy, approved=Mock(return_value=True), free=Mock(return_value=1 << 40)):
                deploy.run(f"mirror-plan {ref}")
                proof = printed_plan(output)
                deploy.run(f"rollback {ref}")
                with self.assertRaisesRegex(deploy.Refused, "stale_plan"):
                    deploy.run(f"titles-clear {ref} {proof}")
                # Force the row update to fail after the packed updates. Both must roll back.
                self.sql("ALTER TABLE public.mb_track ADD CONSTRAINT keep_title CHECK (title IS NOT NULL) NOT VALID")
                deploy.run(f"mirror-plan {ref}")
                with self.assertRaisesRegex(deploy.Refused, "psql_failed"):
                    deploy.run(f"titles-clear {ref} {printed_plan(output)}")
                self.assertEqual(self.sql(titles), "t|t|t")
                self.sql("ALTER TABLE public.mb_track DROP CONSTRAINT keep_title")
                deploy.run(f"mirror-plan {ref}")
                deploy.run(f"titles-clear {ref} {printed_plan(output)}")
            self.assertEqual(self.sql(titles), "f|f|f")
            self.assertEqual(self.sql(f"SELECT count(*) FROM {deploy.COMPACT_ARTIFACT}"), "0")


if __name__ == "__main__":
    unittest.main()
