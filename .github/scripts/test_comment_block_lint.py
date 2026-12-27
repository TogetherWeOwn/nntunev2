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

    def move(self, old, new, text):
        self.git("mv", old, new)
        self.commit(new, text)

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

    def test_unusual_names_and_diff_settings_do_not_hide_a_long_block(self):
        for name in ("two words.ts", "z\u00e9.ts", 'quote".ts'):
            self.commit(name, "// a\n// b\n// c\n// d\n// e\n")
        for key, value in (("noprefix", "true"), ("mnemonicPrefix", "true"), ("interHunkContext", "9")):
            with self.subTest(setting=key):
                self.git("config", f"diff.{key}", value)
                result = self.lint()
                self.assertEqual(1, result.returncode, result.stdout)
                for name in ("two words.ts", "z\u00e9.ts", 'quote".ts'):
                    self.assertIn(f"::error file={name},line=1::", result.stdout)
                self.assertNotIn("old.rs", result.stdout)

    def test_a_new_file_is_not_attributed_to_the_file_before_it(self):
        block = "// a\n// b\n// c\n// d\n// e\n"
        self.commit("handlers.rs", "fn a() {}\n" * 300 + block + "fn b() {}\n")
        self.base = self.git("rev-parse", "HEAD").strip()
        self.commit("handlers.rs", "fn a() {}\n" * 300 + block + "fn b() {}\nfn c() {}\n")
        self.commit("z\u00e9.txt", "".join(f"{n}\n" for n in range(700)))
        result = self.lint()
        self.assertEqual(0, result.returncode, result.stdout)

    def test_only_a_rename_that_adds_to_a_long_block_fails(self):
        block = "// a\n// b\n// c\n// d\n// e\n"
        code = "".join(f"fn f{n}() {{}}\n" for n in range(20))
        self.commit("old.rs", block + code)
        self.base = self.git("rev-parse", "HEAD").strip()
        self.move("old.rs", "pure move.rs", block + code)
        for renames in ("true", "false", "copies"):
            self.git("config", "diff.renames", renames)
            result = self.lint()
            self.assertEqual(0, result.returncode, result.stdout)
        self.commit("pure move.rs", block + code + "fn beside() {}\n")
        result = self.lint()
        self.assertEqual(0, result.returncode, result.stdout)
        self.commit("pure move.rs", block + "// f\n" + code)
        result = self.lint()
        self.assertEqual(1, result.returncode, result.stdout)
        self.assertIn("::error file=pure move.rs,line=1::comment block of 6 lines", result.stdout)

    def test_line_numbers_follow_git_past_a_form_feed(self):
        self.commit("feed.py", "x = 1\n" + "\f\n" * 5 + "# a\n# b\n# c\n# d\n# e\n")
        result = self.lint()
        self.assertEqual(1, result.returncode, result.stdout)
        self.assertIn("::error file=feed.py,line=7::", result.stdout)


if __name__ == "__main__":
    unittest.main()
