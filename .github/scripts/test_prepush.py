"""Exercise Git's hook dispatch in a disposable repository."""

import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class PrePushTests(unittest.TestCase):
    def test_tracked_executables_and_dispatch(self):
        for file in (".githooks/install", ".githooks/pre-push", "scripts/prepush", "scripts/setup"):
            mode = subprocess.check_output(["git", "ls-files", "-s", "--", file], cwd=ROOT)
            self.assertEqual(mode.split()[:1], [b"100755"], file)

        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}

            def git(*args, check=True):
                return subprocess.run(["git", *args], cwd=repo, env=env, check=check,
                                      capture_output=True, text=True, timeout=5)

            git("init", "--quiet", "-b", "topic")
            git("init", "--quiet", "--bare", "remote.git")
            for name in (".githooks", "installed", "prior", "scripts"):
                (repo / name).mkdir()
            for name in (".githooks", "installed"):
                shutil.copy2(ROOT / ".githooks/pre-push", repo / name / "pre-push")
            entry = repo / "scripts/prepush"
            entry.write_text('#!/bin/sh\n[ "$1" = --hook ] && cat\n')
            entry.chmod(0o755)
            prior = repo / "prior/pre-push"
            prior.write_text('#!/bin/sh\necho prior\nexec .githooks/pre-push "$@"\n')
            prior.chmod(0o755)
            git("config", "nntune.previousHooksPath", "prior")
            git("config", "core.hooksPath", "installed")
            git("-c", "user.name=Hook Test", "-c", "user.email=hook@example.com",
                "commit", "--quiet", "--allow-empty", "-m", "fixture")
            oid = git("rev-parse", "HEAD").stdout.strip()
            ref = f"refs/heads/topic {oid} refs/heads/topic {'0' * len(oid)}\n"
            self.assertIn(ref + "prior\n", git("push", "./remote.git", "topic").stdout)
            entry.write_text("#!/bin/sh\nexit 42\n")
            self.assertNotEqual(git("push", "./remote.git", "topic:blocked", check=False).returncode, 0)
            self.assertEqual(git("--git-dir=remote.git", "for-each-ref", "--format=%(refname)").stdout,
                             "refs/heads/topic\n")


class OfflineCheckTests(unittest.TestCase):
    """Workflow, script, lockfile and doc changes run the offline CI checks they can break."""

    @classmethod
    def setUpClass(cls):
        cls.cwd = os.getcwd()
        os.chdir(ROOT)
        cls.hook = runpy.run_path(str(ROOT / "scripts/prepush"), run_name="prepush")
        cls.ci = (ROOT / ".github/workflows/ci.yml").read_text()
        cls.pins = runpy.run_path(str(ROOT / ".github/scripts/check_wrangler_pins.py"))

    @classmethod
    def tearDownClass(cls):
        os.chdir(cls.cwd)

    def checks(self, *paths, e2e_installed=True):
        return self.hook["offline_checks"](list(paths), self.ci, e2e_installed)

    def test_public_text_tests_follow_ci(self):
        tests = self.hook["public_text_tests"](self.ci)
        self.assertIn(("python3", ".github/scripts/test_workflow_policy_hardening.py"), tests)
        self.assertIn(("python3", "-I", ".github/scripts/test_subsonic_staging_off_drain.py"), tests)
        self.assertNotIn(("python3", "scripts/check-subsonic-fixtures.py"), tests)
        job = self.ci.split("\n  public-text:\n", 1)[1].split("\n  e2e-lint:\n", 1)[0]
        self.assertIn("run: python3 .github/scripts/check_wrangler_pins.py", job)
        with self.assertRaisesRegex(ValueError, "no public-text tests"):
            self.hook["public_text_tests"]("jobs:\n  other:\n    steps: []\n")

    def test_workflow_change_runs_zizmor_public_text_and_e2e_contracts(self):
        checks = self.checks(".github/workflows/ci.yml", ".github/workflows/removed.yml")
        self.assertIn((*self.hook["ZIZMOR"], ".github/workflows/ci.yml"), checks)
        self.assertIn(("python3", ".github/scripts/test_workflow_policy_hardening.py"), checks)
        self.assertEqual(checks[-1], ("npm", "--prefix", "e2e", "run", "test:unit"))
        install = ("npm", "--prefix", "e2e", "ci", "--offline", "--ignore-scripts")
        self.assertNotIn(install, checks)
        self.assertIn(install, self.checks("ci/x.py", e2e_installed=False))
        bumped = self.checks("ci/x.py", "e2e/package-lock.json")
        self.assertLess(bumped.index(install), bumped.index(checks[-1]))

    def test_api_lock_change_runs_the_lock_identity_test(self):
        check = ("python3", "-I", ".github/scripts/test_worker_rust_provenance.py",
                 "RustPin.test_api_lock_identity_is_pinned")
        self.assertIn(check, self.checks("workers/api/Cargo.lock"))
        self.assertNotIn(check, self.checks("workers/mb/Cargo.lock"))
        subprocess.run(check, cwd=ROOT, check=True, capture_output=True, timeout=60)

    def test_doc_changes_run_the_citation_self_tests(self):
        self_test = ("python3", ".github/scripts/test_docs_citation_lint.py")
        self.assertIn(self_test, self.checks("AGENTS.md"))
        self.assertIn(self_test, self.checks("docs/ops.md"))
        always = self.checks("apps/web/src/app.html")
        self.assertNotIn(self_test, always)
        self.assertIn(("python3", ".github/scripts/docs_citation_lint.py", "--root", "."), always)
        self.assertIn(("python3", ".github/scripts/check_wrangler_pins.py"), always)
        self.assertIn(("python3", ".github/scripts/docs_link_lint.py", "--root", "."), always)
        self.assertFalse(any(c[0] in {"zizmor", "npm"} for c in always))

    def test_stale_wrangler_pin_fails(self):
        self.assertEqual(self.pins["stale_pins"](ROOT), [])
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            files = {".github/worker-toolchain.json": json.dumps({"runtime": {"wrangler": "4.2.0"}}),
                     "apps/web/package.json": '{\n  "wrangler": "4.3.0"\n}\n',
                     "workers/api/tests/worker_routing_postgres_smoke.py": 'WRANGLER_VERSION = "4.2.0"\n',
                     "e2e/tests/deploy-production.spec.ts": "x('WRANGLER_VERSION: 4.2.0');\n",
                     ".github/workflows/deploy.yml": "  run: npx --yes wrangler@4.1.0 deploy\n",
                     ".github/workflows/w.yml": "  wranglerVersion: '4.0.1'\n"}
            for name, text in files.items():
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                (root / name).write_text(text)
            self.assertEqual(self.pins["stale_pins"](root), [
                "apps/web/package.json: wrangler 4.3.0, want 4.2.0",
                ".github/workflows/deploy.yml: wrangler 4.1.0, want 4.2.0",
                ".github/workflows/w.yml: wrangler 4.0.1, want 4.2.0"])
            (root / "e2e/tests/deploy-production.spec.ts").write_text("")
            self.assertIn("e2e/tests/deploy-production.spec.ts: wrangler missing, want 4.2.0",
                          self.pins["stale_pins"](root))

    def test_zizmor_must_be_the_pinned_version(self):
        scan = [(*self.hook["ZIZMOR"], ".github/workflows/ci.yml")]
        with tempfile.TemporaryDirectory() as tmp:
            fake = Path(tmp) / "zizmor"
            path = os.environ["PATH"]
            try:
                os.environ["PATH"] = tmp
                with self.assertRaisesRegex(ValueError, "install zizmor 1.32.0"):
                    self.hook["require_zizmor"](scan)
                for version, ok in (("1.31.0", False), ("1.32.0", True)):
                    fake.write_text(f"#!/bin/sh\necho zizmor {version}\n")
                    fake.chmod(0o755)
                    if ok:
                        self.hook["require_zizmor"](scan)
                    else:
                        with self.assertRaisesRegex(ValueError, "install zizmor 1.32.0"):
                            self.hook["require_zizmor"](scan)
                self.hook["require_zizmor"]([("python3", "x.py")])
            finally:
                os.environ["PATH"] = path

    def test_main_gates_and_runs_the_offline_checks(self):
        scope = self.hook["main"].__globals__
        with tempfile.TemporaryDirectory() as tmp:
            root, bin_dir = Path(tmp) / "repo", Path(tmp) / "bin"
            (root / ".github/workflows").mkdir(parents=True)
            (root / ".github/workflows/ci.yml").write_text(self.ci)
            (root / "hooks").mkdir()
            (root / "hooks/setup.lock").touch()
            bin_dir.mkdir()
            replies = {"--show-toplevel": root, "--git-path": root / "hooks"}

            def git(*args):
                if args[0] == "diff":
                    return b".github/workflows/ci.yml\0"
                return b"" if args[0] == "status" else (
                    f"{next((v for k, v in replies.items() if k in args), 'abc')}\n".encode())
            calls = []
            stubs = {"git": git, "run": lambda *a, **_: calls.append(a),
                     **{name: lambda *_: None for name in ("check_size", "scan_secrets",
                        "check_migrations", "check_rust", "check_javascript")}}
            saved = {k: scope[k] for k in stubs}
            argv, path = sys.argv, os.environ["PATH"]
            try:
                scope.update(stubs)
                sys.argv, os.environ["PATH"] = ["prepush"], f"{bin_dir}:{path}"
                for version in ("1.31.0", "1.32.0"):
                    calls.clear()
                    (bin_dir / "zizmor").write_text(f"#!/bin/sh\necho zizmor {version}\n")
                    (bin_dir / "zizmor").chmod(0o755)
                    if version == "1.31.0":
                        with self.assertRaisesRegex(ValueError, "install zizmor 1.32.0"):
                            scope["main"]()
                        self.assertFalse(any(c[0] in {"zizmor", "npm"} for c in calls))
                    else:
                        scope["main"]()
                self.assertIn((*self.hook["ZIZMOR"], ".github/workflows/ci.yml"), calls)
                self.assertIn(("npm", "--prefix", "e2e", "ci", "--offline", "--ignore-scripts"), calls)
                self.assertEqual(calls[-1], ("npm", "--prefix", "e2e", "run", "test:unit"))
            finally:
                scope.update(saved)
                sys.argv, os.environ["PATH"] = argv, path
                os.chdir(ROOT)

    @unittest.skipUnless(shutil.which("zizmor"), "install zizmor 1.32.0 (README prerequisites)")
    def test_zizmor_refuses_undocumented_permissions(self):
        with tempfile.TemporaryDirectory() as tmp:
            workflow = Path(tmp) / ".github/workflows/w.yml"
            workflow.parent.mkdir(parents=True)
            text = ("name: w\non: push\npermissions: {}\nconcurrency:\n  group: w\n"
                    "  cancel-in-progress: true\njobs:\n  a:\n    name: a\n    runs-on: ubuntu-24.04\n"
                    "    permissions:\n      contents: write\n    steps:\n      - run: echo\n")

            def scan(text):
                workflow.write_text(text)
                return subprocess.run([*self.hook["ZIZMOR"], ".github/workflows/w.yml"], cwd=tmp,
                                      capture_output=True, text=True, timeout=60)
            refused = scan(text)
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn("undocumented-permissions", refused.stdout)
            self.assertEqual(scan(text.replace("write\n", "write # Pushes the tag.\n")).returncode, 0)


if __name__ == "__main__":
    unittest.main()
