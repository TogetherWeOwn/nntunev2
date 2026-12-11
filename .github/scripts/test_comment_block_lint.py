import pathlib
import subprocess
import tempfile
import unittest

LINT = pathlib.Path(__file__).resolve().with_name("comment_block_lint.py")


class CommentBlockLintTests(unittest.TestCase):
    def setUp(self):
        self.temp_dir = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.temp_dir.name)
        self.git("init", "-q")
        self.git("config", "user.email", "comment-lint-test@example.invalid")
        self.git("config", "user.name", "Comment Lint Test")
        self.commit("old.rs", "// a\n// b\n// c\n// d\n// e\nfn old() {}\n")
        self.base = self.git("rev-parse", "HEAD").strip()

    def tearDown(self):
        self.temp_dir.cleanup()

    def git(self, *args):
        return subprocess.run(["git", *args], cwd=self.root, check=True, capture_output=True, text=True).stdout

    def commit(self, name, text):
        (self.root / name).write_text(text, encoding="utf-8")
        self.git("add", name)
        self.git("commit", "-qm", name)

    def lint(self):
        return subprocess.run(
            ["python3", str(LINT), "--base", self.base], cwd=self.root, capture_output=True, text=True
        )

    def test_four_lines_pass_and_an_untouched_long_block_is_left_alone(self):
        self.commit("new.py", "# a\n# b\n# c\n# d\nx = 1\n")
        result = self.lint()
        self.assertEqual(0, result.returncode, result.stdout)

    def test_a_change_inside_a_five_line_block_fails(self):
        self.commit("new.py", "# a\n# b\n# c\n# d\n# e\nx = 1\n")
        self.commit("old.rs", "// a\n// b\n// changed\n// d\n// e\nfn old() {}\n")
        result = self.lint()
        self.assertEqual(1, result.returncode, result.stdout)
        self.assertIn("::error file=new.py,line=1::comment block of 5 lines", result.stdout)
        self.assertIn("::error file=old.rs,line=1::comment block of 5 lines", result.stdout)


if __name__ == "__main__":
    unittest.main()
