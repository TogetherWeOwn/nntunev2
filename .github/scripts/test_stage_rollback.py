#!/usr/bin/env python3
"""stage_rollback.py against a throwaway git repository holding this tree's real manifest, assets and pins."""
import hashlib
import json
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / ".github/scripts"))
import migrations_gate  # noqa: E402
import stage_rollback  # noqa: E402

COPIED = ["migrations", "scripts/rollback", stage_rollback.ALBUMS, stage_rollback.DEPLOY, stage_rollback.CASES]


def git(root, *args):
    return subprocess.run(["git", "-C", str(root), *args], check=True, capture_output=True, text=True).stdout.strip()


class StageRollbackTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.side = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        self.addCleanup(shutil.rmtree, self.side)
        for rel in COPIED:
            src, dst = ROOT / rel, self.root / rel
            dst.parent.mkdir(parents=True, exist_ok=True)
            (shutil.copytree if src.is_dir() else shutil.copy)(src, dst)
        # Model the plan-aware predecessor independently of the API in the checkout.
        (self.root / "workers/api/src/owner_plans.rs").write_text('const TABLE: &str = "plan_assignments";\n')
        git(self.root, "init", "-q")
        self.candidate = self.commit("candidate")
        self.deploy(self.candidate)

    def commit(self, message):
        git(self.root, "add", "-A")
        git(self.root, "-c", "user.name=t", "-c", "user.email=t@example.test", "commit", "-qm", message)
        return git(self.root, "rev-parse", "HEAD")

    def entries(self):
        return tomllib.loads((self.root / "migrations/manifest.toml").read_text())["migration"]

    def tip(self):
        return max(int(e["file"][:4]) for e in self.entries())

    def file(self, name, text):
        path = self.side / name
        path.write_text(text)
        return path

    def deploy(self, sha, applied=(), held=False):
        """Production after `sha` deployed: its app migrations applied, the mirror through `applied` more."""
        self.deployed = self.file("build.json", json.dumps({"sha": sha}))
        shipped = tomllib.loads(git(self.root, "show", f"{sha}:migrations/manifest.toml"))["migration"]
        rows = lambda target: "".join(f"{e['file']} {e['sha256']}\n" for e in shipped
                                      if e["target"] == target and (target == "app" or int(e["file"][:4]) <= 122
                                                                    or e["file"] in applied))
        self.app = self.file("app.txt", rows("app"))
        self.mirror = self.file("mirror.txt", rows("mirror"))
        self.blockers = self.file("blockers.txt", f"checked {self.app.read_text().split()[-2]}\n" + "held\n" * held)

    def snapshot(self):
        return {p: p.read_bytes() for p in self.root.rglob("*") if p.is_file() and ".git" not in p.parts}

    def stage(self, asset, **kw):
        args = {"app_ledger": self.app, "mirror_ledger": self.mirror, "deployed": self.deployed,
                "blockers": self.blockers} | kw
        return stage_rollback.stage(asset, self.root, args["app_ledger"], args["mirror_ledger"], args["deployed"],
                                    args["blockers"])

    def refused(self, asset, reason, **kw):
        before = self.snapshot()
        with self.assertRaises(stage_rollback.Refused) as err:
            self.stage(asset, **kw)
        self.assertTrue(str(err.exception).startswith(reason), err.exception)
        self.assertEqual(self.snapshot(), before, f"{reason} wrote")

    def revert_api(self):
        """The older API: no owner-managed plans and an album search that does not read the view."""
        (self.root / "workers/api/src/owner_plans.rs").unlink()
        self.revert_search()

    def revert_search(self):
        albums = self.root / stage_rollback.ALBUMS
        albums.write_text(albums.read_text().replace("mb_search_album_pair", "older_search"))

    def pins(self, name):
        code = (self.root / stage_rollback.DEPLOY).read_text()
        return [re.search(rf'^    "{re.escape(name)}": "([0-9a-f]{{64}})",$', block, re.M).group(1)
                for block in (re.search(rf"^{t} = \{{\n(.*?)\n\}}\n", code, re.S | re.M).group(1)
                              for t in ("MIRROR_SCHEMA", "MIRROR_OBJECTS"))]

    def test_histories_that_cannot_vouch_for_production_are_refused_without_writing(self):
        app, mirror = self.app.read_text().splitlines(), self.mirror.read_text().splitlines()
        lines = lambda rows: "".join(f"{r}\n" for r in rows)
        cases = [
            ("ledger_empty", {"app_ledger": self.file("blank-app", ""), "mirror_ledger": self.file("blank-mirror", "")}),
            ("ledger_empty", {"mirror_ledger": self.file("blank-mirror", "\n")}),
            ("ledger_missing", {"app_ledger": self.side / "never-exported.txt"}),
            ("ledger_malformed", {"app_ledger": self.file("bad.txt", app[0].replace(" ", ","))}),
            ("ledger_swapped", {"app_ledger": self.mirror, "mirror_ledger": self.app}),
            ("ledger_duplicate", {"app_ledger": self.file("twice.txt", lines(app + app[-1:]))}),
            ("ledger_unknown", {"app_ledger": self.file("other.txt", lines(app + [f"0199_elsewhere.sql {'f' * 64}"]))}),
            # A receipt missing before the last one: the export or the database skipped a prerequisite.
            ("ledger_incomplete", {"app_ledger": self.file("gap.txt", lines(app[:3] + app[4:]))}),
            ("ledger_incomplete", {"mirror_ledger": self.file("gap-m.txt", lines(mirror[1:]))}),
            # A ledger read before the deployed build's own migrations ran.
            ("deployed_mismatch", {"app_ledger": self.file("stale.txt", lines(app[:-1]))}),
            ("deployed_unknown", {"deployed": self.file("unknown.json", '{"sha": "unknown"}')}),
            ("deployed_unknown", {"deployed": self.file("extra.json", json.dumps({"sha": self.candidate, "ok": 1}))}),
            ("deployed_unknown", {"deployed": self.file("absent.json", json.dumps({"sha": "0" * 40}))}),
            ("deployed_unknown", {"deployed": self.side / "never-fetched.json"}),
            ("blockers_missing", {"blockers": None}),
            ("blockers_missing", {"blockers": self.file("no-blockers.txt", "")}),
            ("blockers_stale", {"blockers": self.file("old-blockers.txt", f"checked {app[0].split()[0]}\n")}),
            ("hold_blocked", {"blockers": self.file("blocked.txt", self.blockers.read_text()
                                                    + "assigned_terms tester 2\npaid_hidden_plan patron\n")}),
        ]
        for reason, kw in cases:
            with self.subTest(reason=reason, args=sorted(kw)):
                self.refused("hold_hidden_plans", reason, **kw)

        release = next(row for row in app if row.startswith("0110_track_request_release.sql "))
        unverified = release.replace("0110_", "0105_")
        for history in (lines(app).replace(release, unverified), lines(app + [unverified])):
            self.refused("hold_hidden_plans", "ledger_unknown", app_ledger=self.file("unknown-name.txt", history))

        aliases = [(e, old) for e in self.entries() if e["target"] == "app" for old in e.get("renamed_from", [])]
        self.assertTrue(aliases)
        for entry, old in aliases:
            canonical = f"{entry['file']} {entry['sha256']}"
            alias = f"{old['file']} {old['sha256']}"
            with self.subTest(alias=old["file"]):
                self.assertIn(canonical, app)
                former = lines(app).replace(canonical, alias)
                self.refused("hold_hidden_plans", "hold_blocked", app_ledger=self.file("former.txt", former),
                             blockers=self.file("term.txt", self.blockers.read_text() + "assigned_terms tester 1\n"))
                bad = f"{old['file']} {'0' * 64}"
                self.refused("hold_hidden_plans", "ledger_unknown",
                             app_ledger=self.file("wrong.txt", lines(app + [bad])))
            # Keep the canonical receipt even when this migration is the app tip.
            incomplete = app[:-2] + app[-1:] if app[-1] == canonical else app[:-1]
            for history in (app, incomplete):
                for rows in ([alias, *history], [*history, alias]):
                    with self.subTest(alias=old["file"], size=len(history), first=rows[0] == alias):
                        ledger = self.file("both.txt", lines(rows))
                        self.refused("hold_hidden_plans", "ledger_duplicate", app_ledger=ledger)

    def test_the_undone_migration_must_be_applied_and_the_tree_must_extend_the_deployed_build(self):
        manifest = self.root / "migrations/manifest.toml"
        text = manifest.read_text()
        manifest.write_text(text[:text.index('[[migration]]\nfile = "0109_owner_plans.sql"')])
        before_plans = self.commit("before owner-managed plans")
        manifest.write_text(text)
        self.commit("candidate again")
        self.deploy(before_plans)
        self.refused("hold_hidden_plans", "subject_not_applied")
        # Production deployed a mirror migration this branch never saw.
        later = self.root / f"migrations/{self.tip() + 1:04d}_mb_elsewhere.sql"
        later.write_text("SELECT 1;\n")
        sha = hashlib.sha256(later.read_bytes()).hexdigest()
        manifest.write_text(text + f'\n[[migration]]\nfile = "{later.name}"\ntarget = "mirror"\nsha256 = "{sha}"\n')
        self.deploy(self.commit("elsewhere"))
        later.unlink()
        manifest.write_text(text)
        self.refused("hold_hidden_plans", "tree_not_on_deployed")

    def test_plans_are_held_and_restored_only_under_the_api_that_hides_them(self):
        """Hold (own PR), revert, the candidate API again, restore (own PR): the older API never sees a hidden row."""
        tip = self.tip()
        self.refused("restore_hidden_plans", "nothing_held")
        self.refused(stage_rollback.REVERT, "api_still_has_owner_plans")
        owner_plans = (self.root / "workers/api/src/owner_plans.rs").read_bytes()
        self.revert_api()
        self.refused(stage_rollback.REVERT, "not_held")
        self.refused("hold_hidden_plans", "api_lacks_owner_plans")
        (self.root / "workers/api/src/owner_plans.rs").write_bytes(owner_plans)
        hold, wrote = self.stage("hold_hidden_plans")
        self.assertEqual((hold, wrote), (f"{tip + 1:04d}_hold_hidden_plans.sql", True))
        # The hold's PR passes the gate while its held tables outlive it.
        self.assertEqual(migrations_gate.check_runtime_grants(self.root), 0)
        before = self.snapshot()
        self.assertEqual(self.stage("hold_hidden_plans"), (hold, False), "a rerun while pending is a no-op")
        self.assertEqual(self.snapshot(), before)
        self.deploy(self.commit("hold hidden plans"), held=True)
        self.refused("hold_hidden_plans", "already_held")
        self.revert_api()
        self.refused(stage_rollback.REVERT, "hold_blocked",
                     blockers=self.file("late.txt", self.blockers.read_text() + "disabled_plan retired\n"))
        before = self.snapshot()
        self.assertEqual(self.stage(stage_rollback.REVERT), (None, False))
        self.assertEqual(self.snapshot(), before, "the revert check writes nothing")
        self.deploy(self.commit("revert the API"), held=True)
        # Back under the candidate's tree, but production still serves the older API, which would list every row.
        (self.root / "workers/api/src/owner_plans.rs").write_bytes(owner_plans)
        self.refused("restore_hidden_plans", "deployed_lacks_owner_plans")
        self.deploy(self.commit("ship the candidate API again"), held=True)
        back, wrote = self.stage("restore_hidden_plans")
        self.assertEqual((back, wrote), (f"{tip + 2:04d}_restore_hidden_plans.sql", True))
        self.refused("hold_hidden_plans", "pair_pending")
        entries = self.entries()
        self.assertEqual([e["file"] for e in entries[-2:]], [hold, back])
        for e in entries[-2:]:
            data = (self.root / "migrations" / e["file"]).read_bytes()
            self.assertEqual(hashlib.sha256(data).hexdigest(), e["sha256"])
            self.assertEqual(data, (self.root / "scripts/rollback" / f"{e['file'][5:]}").read_bytes())

    def test_search_alone_reverts_and_restores_the_view_with_plans_intact(self):
        tip = self.tip()
        self.revert_search()
        # Plan handling stays, so this is no revert of owner-managed plans.
        self.refused(stage_rollback.REVERT, "api_still_has_owner_plans")
        # Production still serves the candidate's API, which reads the view.
        self.refused("drop_mb_search_album_pair", "deployed_reads_view")
        searched = self.commit("revert album search alone")
        self.deploy(searched)
        before_search = self.mirror.read_text().split("0122_mb_search_edition.sql")[0]
        self.refused("drop_mb_search_album_pair", "subject_not_applied",
                     mirror_ledger=self.file("before-search.txt", before_search))
        drop, _ = self.stage("drop_mb_search_album_pair")
        self.assertEqual(drop, f"{tip + 1:04d}_drop_mb_search_album_pair.sql")
        self.assertEqual(self.pins(drop), list(stage_rollback.WITHOUT_SEARCH_VIEW.values()))
        self.assertEqual(self.stage("drop_mb_search_album_pair"), (drop, False))
        dropped = self.commit("drop the view")
        self.refused("restore_mb_search_album_pair", "pair_pending")
        self.deploy(dropped, applied=[drop])
        self.refused("drop_mb_search_album_pair", "out_of_turn")
        restore, _ = self.stage("restore_mb_search_album_pair")
        self.assertEqual(restore, f"{tip + 2:04d}_restore_mb_search_album_pair.sql")
        self.assertEqual(self.pins(restore), self.pins("0122_mb_search_edition.sql"))
        cases = (self.root / stage_rollback.CASES).read_text()
        for e in self.entries()[-2:]:
            self.assertIn(f'("{e["file"]}", "{e["sha256"]}"),', cases)

    def test_the_mirror_must_not_have_moved_since_0121(self):
        self.revert_search()
        manifest = self.root / "migrations/manifest.toml"
        later = f"{self.tip() + 1:04d}_mb_later.sql"
        (self.root / "migrations" / later).write_text("SELECT 1;\n")
        sha = hashlib.sha256(b"SELECT 1;\n").hexdigest()
        manifest.write_text(manifest.read_text() + f'\n[[migration]]\nfile = "{later}"\ntarget = "mirror"\n'
                                                   f'sha256 = "{sha}"\n')
        self.deploy(self.commit("a later mirror migration"), applied=[later])
        self.refused("drop_mb_search_album_pair", "mirror_moved")

    def test_the_hold_holds_nothing_on_the_blockers_it_was_staged_without(self):
        """The deploy runs the guard; hold_blockers.sql prints the same rows the guard holds nothing on."""
        marked = lambda name: re.search(r"-- blockers:begin\n(.*?)-- blockers:end",
                                        (ROOT / "scripts/rollback" / name).read_text(), re.S).group(1)
        self.assertEqual(marked("hold_hidden_plans.sql"), marked("hold_blockers.sql"))


if __name__ == "__main__":
    unittest.main()
