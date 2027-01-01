import os
import pathlib
import re
import shutil
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
SETUPS = (["make", "setup"], ["bash", "scripts/setup-worktree.sh"])
SENTINEL = "#!/bin/sh\necho sentinel >&2\nexit 1\n"
LONG = "// a\n// b\n// c\n// d\n// e\n"
CODE = "".join(f"const v{n} = {n};\n" for n in range(20))


def executable(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    path.chmod(0o755)


class SetupHooksTests(unittest.TestCase):
    def new_repo(self, name="it's a repo"):
        temp_dir = tempfile.TemporaryDirectory()
        self.addCleanup(temp_dir.cleanup)
        temp = pathlib.Path(temp_dir.name).resolve()
        for tool in ("cargo", "pnpm"):
            executable(temp / "bin" / tool, f"#!/bin/sh\necho {tool} >>\"$HOME/installed\"\n")
        self.env = {
            "PATH": f"{temp / 'bin'}:{os.environ['PATH']}",
            "HOME": str(temp),
            "GIT_CONFIG_NOSYSTEM": "1",
            "T3CODE_PROJECT_ROOT": str(temp),
        }
        self.git("config", "--global", "user.email", "setup-hooks-test@example.invalid", cwd=temp)
        self.git("config", "--global", "user.name", "Setup Hooks Test", cwd=temp)
        self.temp = temp
        self.repo = temp / name
        self.git("init", "-q", "-b", "main", str(self.repo), cwd=temp)
        hook_scripts = ("comment_block_lint.py", "migration_sql_lint.py", "migration_rollback_safe.py", "json_boundary.py", "sql_lex.py")
        for name in ("Makefile", ".githooks", "scripts", *(f".github/scripts/{script}" for script in hook_scripts)):
            source, target = ROOT / name, self.repo / name
            target.parent.mkdir(parents=True, exist_ok=True)
            if source.is_dir():
                shutil.copytree(source, target, ignore=shutil.ignore_patterns("__pycache__"))
            else:
                shutil.copy(source, target)
        (self.repo / "old.ts").write_text(LONG + CODE)
        self.git("add", ".")
        self.git("commit", "-qm", "start")
        self.git("init", "-q", "--bare", str(temp / "remote.git"))
        self.git("remote", "add", "origin", str(temp / "remote.git"))

    def run_in(self, *command, cwd=None):
        return subprocess.run(command, cwd=cwd or self.repo, env=self.env, capture_output=True, text=True)

    def git(self, *args, cwd=None):
        result = self.run_in("git", *args, cwd=cwd)
        self.assertEqual(0, result.returncode, result.stderr)
        return result.stdout

    def setup_hooks(self, command):
        result = self.run_in(*command)
        output = result.stdout + result.stderr
        self.assertEqual(0, result.returncode, output)
        return output

    def follow_advice(self, output, folder):
        self.assertIn("NOT active", output)
        line = re.search(r"^ +(if .*; fi)$", output, re.M).group(1)
        hook = folder / "pre-commit"
        self.assertIn(str(hook), output)
        first, *rest = hook.read_text().splitlines() if hook.exists() else ["#!/bin/sh"]
        executable(hook, "\n".join([first, line, *rest]) + "\n")

    def assert_check_active(self):
        (self.repo / "two words.ts").write_text(LONG)
        self.git("add", ".")
        result = self.run_in("git", "commit", "-qm", "long comment")
        self.assertNotEqual(0, result.returncode, "a five-line comment was committed")
        self.assertIn("::error file=two words.ts,line=1::", result.stdout + result.stderr)
        self.git("rm", "-qf", "two words.ts")

    def assert_push_refused(self):
        result = self.run_in("git", "push", "origin", "main")
        self.assertNotEqual(0, result.returncode)
        self.assertIn("sentinel", result.stderr)
        self.assertEqual("", self.git("ls-remote", "origin"))

    def test_a_clean_clone_gets_the_check(self):
        for command in SETUPS:
            with self.subTest(setup=command[-1]):
                self.new_repo()
                for _ in range(2):
                    self.assertNotIn("NOT active", self.setup_hooks(command))
                    self.assert_check_active()

    def test_commits_judge_only_staged_additions(self):
        self.new_repo()
        self.setup_hooks(SETUPS[0])
        file = self.repo / "old.ts"
        file.write_text(LONG + CODE + "const staged = 1;\n")
        self.git("add", "old.ts")
        file.write_text(LONG + "// f\n" + CODE)
        self.git("commit", "-qm", "clean index, long comment only in the working file")
        self.git("add", "old.ts")
        file.write_text(CODE)
        self.assertNotEqual(0, self.run_in("git", "commit", "-qm", "hidden").returncode)
        self.git("reset", "-q", "--hard")
        self.git("mv", "old.ts", "moved.ts")
        self.git("commit", "-qm", "pure move")
        self.git("mv", "moved.ts", "again.ts")
        (self.repo / "again.ts").write_text(LONG + "// f\n" + CODE)
        self.git("add", "again.ts")
        self.assertNotEqual(0, self.run_in("git", "commit", "-qm", "move and add").returncode)

    def test_existing_hooks_keep_running_and_the_advice_adds_the_check(self):
        for scope in ("default", "local", "global"):
            for command in SETUPS:
                with self.subTest(scope=scope, setup=command[-1]):
                    self.new_repo()
                    folder = self.repo / ".git/hooks" if scope == "default" else self.temp / "my hooks"
                    executable(folder / "pre-push", SENTINEL)
                    if scope != "default":
                        executable(folder / "pre-commit", "#!/bin/sh\necho mine >&2\n")
                        self.git("config", f"--{scope}", "core.hooksPath", str(folder))
                    config = self.git("config", "--list", "--show-origin")
                    output = self.setup_hooks(command)
                    self.assert_push_refused()
                    self.assertEqual(config, self.git("config", "--list", "--show-origin"))
                    self.follow_advice(output, folder)
                    self.assert_check_active()
                    self.assertNotIn("NOT active", self.setup_hooks(command))
                    self.assert_push_refused()
                    if scope != "default":
                        result = self.run_in("git", "commit", "--allow-empty", "-m", "clean")
                        self.assertIn("mine", result.stderr)
                    if scope == "global":
                        other = self.temp / "other"
                        self.git("init", "-q", str(other), cwd=self.temp)
                        executable(other / ".githooks/pre-commit", SENTINEL)
                        self.git("commit", "--allow-empty", "-qm", "other repository", cwd=other)

    def test_a_missing_hook_folder_is_kept_and_reported(self):
        for scope in ("local", "global"):
            for command in SETUPS:
                with self.subTest(scope=scope, setup=command[-1]):
                    self.new_repo()
                    missing = str(self.temp / "gone") if scope == "local" else ""
                    self.git("config", f"--{scope}", "core.hooksPath", missing)
                    output = self.setup_hooks(command)
                    self.assertIn("NOT active", output)
                    self.assertEqual(missing, self.git("config", "core.hooksPath").strip())
                    advice = re.search(r"^ +(git config .*)$", output, re.M).group(1)
                    self.assertEqual(0, self.run_in("bash", "-c", advice).returncode)
                    self.assertNotIn("NOT active", self.setup_hooks(command))
                    self.assert_check_active()

    def test_a_linked_worktree_does_not_break_or_replace_relative_hooks(self):
        for command in SETUPS:
            with self.subTest(setup=command[-1]):
                self.new_repo()
                main, folder = self.repo, self.repo / ".git/hooks"
                executable(folder / "pre-push", SENTINEL)
                self.git("config", "core.hooksPath", ".git/hooks")
                self.repo = self.temp / "linked"
                self.git("worktree", "add", "-q", "-b", "linked", str(self.repo), cwd=main)
                config = self.git("config", "--list", "--show-origin", cwd=main)
                output = self.setup_hooks(command)
                self.assertIn("cargo", (self.temp / "installed").read_text())
                self.assertIn("NOT active", output)
                self.assertNotIn("core.hooksPath .githooks", output)
                self.assertEqual(config, self.git("config", "--list", "--show-origin", cwd=main))
                self.assertEqual(SENTINEL, (folder / "pre-push").read_text())
                self.assertFalse((folder / "pre-commit").exists())
                advice = re.search(r"^ +(git config .*)$", output, re.M).group(1)
                self.assertEqual(0, self.run_in("bash", "-c", advice).returncode)
                self.follow_advice(self.setup_hooks(command), folder)
                self.assertNotIn("NOT active", self.setup_hooks(command))
                self.assert_check_active()
                self.assert_push_refused()
                self.repo = main
                self.assert_check_active()
                self.assert_push_refused()

    def test_a_relative_folder_that_another_worktree_may_use_is_flagged(self):
        for command in SETUPS:
            with self.subTest(setup=command[-1]):
                self.new_repo()
                self.git("config", "core.hooksPath", "my hooks")
                output = self.setup_hooks(command)
                self.assertIn("NOT active", output)
                self.assertIn("another worktree", output)
                self.assertEqual("my hooks", self.git("config", "core.hooksPath").strip())

    def test_the_advice_works_for_unusual_clone_paths(self):
        for name in ("a\ttab", "z\u00e9", "it's", "two\nlines", "$(x) `y` \"z\""):
            for command in SETUPS:
                with self.subTest(name=name, setup=command[-1]):
                    self.new_repo(name)
                    self.env["LC_ALL"] = "C"
                    folder = self.repo / ".git/hooks"
                    executable(folder / "pre-push", SENTINEL)
                    self.follow_advice(self.setup_hooks(command), folder)
                    self.assertNotIn("NOT active", self.setup_hooks(command))
                    self.assert_check_active()
                    self.assert_push_refused()


if __name__ == "__main__":
    unittest.main()
