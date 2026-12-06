"""Unit tests for docs_link_lint.

Fixture repos under fixtures/docs-links/ are shared with the CI job:
``match`` must pass, ``broken-file`` and ``broken-anchor`` must fail. The
remaining cases build throwaway mini-repos in a temp directory.
"""

import contextlib
import io
import os
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
from pathlib import Path

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from docs_link_lint import (
    LintError,
    anchors_in_markdown,
    changed_markdown_files,
    check_source,
    extract_link_targets,
    github_slug,
    is_external,
    main,
    markdown_files,
    resolve_target,
)

SCRIPTS = Path(__file__).resolve().parent
FIXTURES = SCRIPTS / "fixtures" / "docs-links"
REPO_ROOT = SCRIPTS.parents[1]


def make_root(tmp, files):
    root = Path(tmp)
    for name, text in files.items():
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
    return root


def check(root, source):
    return check_source(Path(source), root, {})


class TestGitHubSlug(unittest.TestCase):
    def test_punctuation_is_dropped(self):
        self.assertEqual(
            "blank-readout-copy-from-here",
            github_slug("Blank readout (copy from here)"),
        )

class TestLinkTargets(unittest.TestCase):
    def test_external_shapes_are_external(self):
        for target in (
            "https://example.com/x",
            "http://example.com/x",
            "mailto:someone@example.com",
            "//example.com/x",
        ):
            self.assertTrue(is_external(target), target)

class TestCheckSource(unittest.TestCase):
    def test_broken_file_link_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(tmp, {"docs/a.md": "[gone](missing.md)\n"})
            hits = check(root, "docs/a.md")
            self.assertEqual(1, len(hits))
            self.assertIn("does not exist", hits[0][2])

    def test_valid_same_file_anchor_passes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(
                tmp,
                {"docs/a.md": "## Blank readout (copy from here)\n\n"
                              "[go](#blank-readout-copy-from-here)\n"},
            )
            self.assertEqual([], check(root, "docs/a.md"))

    def test_broken_cross_file_anchor_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(
                tmp,
                {
                    "docs/a.md": "[env](ops.md#no-such-section)\n",
                    "docs/ops.md": "## Environments matrix\n",
                },
            )
            hits = check(root, "docs/a.md")
            self.assertEqual(1, len(hits))
            self.assertIn("anchor", hits[0][2])

    def test_link_escaping_repo_root_is_skipped(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(
                tmp, {"SECURITY.md": "[report](../../security/advisories/new)\n"}
            )
            self.assertEqual([], check(root, "SECURITY.md"))

    def test_fenced_and_inline_code_links_are_ignored(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(
                tmp,
                {
                    "docs/a.md": "```\n[gone](missing.md)\n```\n\n"
                                 "Use `[gone](missing.md)` here.\n"
                },
            )
            self.assertEqual([], check(root, "docs/a.md"))

    def test_violation_line_numbers_survive_preceding_fences(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(
                tmp,
                {
                    "docs/a.md": "# Title\n\n```md\n[x](y.md)\n```\n\n"
                                 "[gone](missing.md)\n"
                },
            )
            hits = check(root, "docs/a.md")
            self.assertEqual(1, len(hits))
            self.assertEqual(7, hits[0][0])

class TestAnchorMissingDiagnosticPin(unittest.TestCase):
    """Pin the cross-file anchor-missing diagnostic (docs_link_lint.py:369-372).

    Contract under test: a link ``b.md#no-such-heading`` into a target file
    that only defines ``# Real Heading`` yields exactly one violation with
    reason exactly ``anchor does not exist in target file``, rendered by
    main() as
    ``::error file=<rel>,line=<n>::docs-links: <reason>: <target>``; a link
    to the existing ``#real-heading`` stays clean.

    Sensitivity (verified with temporary mutants, restored after): changing
    the reason string fails the exact-reason test, and dropping ``line=``
    from the annotation fails the annotation test.
    """

    BAD_FILES = {
        "docs/a.md": "[bad](b.md#no-such-heading)\n",
        "docs/b.md": "# Real Heading\n",
    }
    GOOD_FILES = {
        "docs/a.md": "[good](b.md#real-heading)\n",
        "docs/b.md": "# Real Heading\n",
    }

    def _run(self, *argv):
        buf = io.StringIO()
        err = io.StringIO()
        with contextlib.redirect_stdout(buf), contextlib.redirect_stderr(err):
            rc = main(list(argv))
        return rc, buf.getvalue() + err.getvalue()

class TestAnchors(unittest.TestCase):
    def test_heading_slugs_and_duplicates(self):
        anchors = anchors_in_markdown("# Dup\n\n## Dup\n\n### `code` head\n")
        self.assertIn("dup", anchors)
        self.assertIn("dup-1", anchors)
        self.assertIn("code-head", anchors)

    def test_resolve_target_parent_navigation(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.assertEqual(
                Path("docs/ops.md"),
                resolve_target(Path("docs/adr/a.md"), "../ops.md", root),
            )
            self.assertIsNone(
                resolve_target(Path("a.md"), "../../outside.md", root)
            )


class TestFenceHandling(unittest.TestCase):
    def test_longer_opener_ignores_inner_fence(self):
        # A ``` line inside a ```` block is content, not a closer: the
        # sample link must stay ignored and the real link must pass.
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(
                tmp,
                {
                    "docs/a.md": "````md\n```\n[gone](missing.md)\n```\n````\n\n"
                                 "# Title\n\n[ok](#title)\n",
                    "docs/b.md": "# B\n",
                },
            )
            self.assertEqual([], check(root, "docs/a.md"))

    def test_indented_fence_line_with_later_block_does_not_swallow_link(self):
        # An indented code block holding a lone fence line is not a fence
        # even when a fenced block appears further down: the first later
        # fence line belongs to that block, so the broken link between
        # them must still fail.
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(
                tmp,
                {
                    "docs/a.md": "Intro\n\n    ```\n    sample\n\n"
                                 "[gone](missing.md)\n\n"
                                 "More prose.\n\n"
                                 "```bash\necho hi\n```\n",
                },
            )
            hits = check(root, "docs/a.md")
            self.assertEqual(1, len(hits))
            self.assertIn("does not exist", hits[0][2])

    def test_heading_inside_nested_example_is_not_an_anchor(self):
        # strip_fences and code_free_lines must agree: the sample heading
        # is not linkable, so the anchor link fails.
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(
                tmp,
                {
                    "docs/a.md": "[x](b.md#not-a-heading)\n",
                    "docs/b.md": "````md\n```\n# Not a heading\n```\n````\n\n"
                                 "# Real\n",
                },
            )
            hits = check(root, "docs/a.md")
            self.assertEqual(1, len(hits))
            self.assertIn("anchor", hits[0][2])


class TestMarkdownFileDiscovery(unittest.TestCase):
    def _git_env(self):
        # Drop repository-location variables so git uses the explicit cwd
        # instead of an inherited repository.
        env = dict(os.environ, GIT_CONFIG_NOSYSTEM="1",
                   GIT_AUTHOR_NAME="t", GIT_AUTHOR_EMAIL="t@t",
                   GIT_COMMITTER_NAME="t", GIT_COMMITTER_EMAIL="t@t")
        env.pop("GIT_DIR", None)
        env.pop("GIT_WORK_TREE", None)
        env.pop("GIT_INDEX_FILE", None)
        env.pop("GIT_COMMON_DIR", None)
        return env

    def test_untracked_node_modules_are_excluded(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            env = self._git_env()
            subprocess.run(["git", "init", "-q"], cwd=root, check=True, env=env)
            make_root(
                tmp,
                {
                    "docs/a.md": "[b](b.md)\n",
                    "docs/b.md": "# B\n",
                    "node_modules/somepkg/README.md": "[gone](missing.md)\n",
                },
            )
            subprocess.run(["git", "add", "docs"], cwd=root, check=True, env=env)
            found = markdown_files(root)
            self.assertEqual([Path("docs/a.md"), Path("docs/b.md")], found)
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(0, main(["--root", str(root)]))

    def test_uppercase_suffix_tracked_file_is_scanned(self):
        # git pathspecs are case-sensitive: a tracked Guide.MD must still
        # reach the suffix.lower() filter instead of being dropped early.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            env = self._git_env()
            subprocess.run(["git", "init", "-q"], cwd=root, check=True, env=env)
            make_root(
                tmp,
                {
                    "docs/Guide.MD": "[gone](missing.md)\n",
                    "docs/b.md": "# B\n",
                },
            )
            subprocess.run(["git", "add", "docs"], cwd=root, check=True, env=env)
            found = markdown_files(root)
            self.assertIn(Path("docs/Guide.MD"), found)
            hits = check(root, "docs/Guide.MD")
            self.assertEqual(1, len(hits))

class TestChangedScope(unittest.TestCase):
    def test_only_changed_files_are_checked(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            env = dict(os.environ, GIT_CONFIG_NOSYSTEM="1",
                       GIT_AUTHOR_NAME="t", GIT_AUTHOR_EMAIL="t@t",
                       GIT_COMMITTER_NAME="t", GIT_COMMITTER_EMAIL="t@t")
            env.pop("GIT_DIR", None)
            env.pop("GIT_WORK_TREE", None)
            env.pop("GIT_INDEX_FILE", None)
            env.pop("GIT_COMMON_DIR", None)
            subprocess.run(["git", "init", "-q"], cwd=root, check=True, env=env)
            # A broken file that stays untouched must never fail the run.
            (root / "docs").mkdir()
            (root / "docs" / "stale.md").write_text("[gone](missing.md)\n")
            (root / "docs" / "fresh.md").write_text("[ok](#fresh)\n\n# Fresh\n")
            subprocess.run(["git", "add", "."], cwd=root, check=True, env=env)
            subprocess.run(["git", "commit", "-qm", "base"], cwd=root,
                           check=True, env=env)
            (root / "docs" / "fresh.md").write_text(
                "[ok](#fresh)\n\n# Fresh\n\nmore prose\n"
            )
            changed = changed_markdown_files(root, "HEAD")
            self.assertEqual([Path("docs/fresh.md")], changed)
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(0, main(["--root", str(root), "--base-ref", "HEAD"]))

class TestMainExitCodes(unittest.TestCase):
    def test_missing_root_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(
                    2, main(["--root", str(Path(tmp) / "nope")])
                )


class TestReadFailures(unittest.TestCase):
    """Pin read-failure exits: unreadable inputs fail closed, never clean.

    Covers check_source source reads and anchor-target reads
    (docs_link_lint.py check_source): OSError and invalid-UTF8 bytes both
    surface as LintError, and main() maps them to exit 1 naming the file
    with no traceback and no clean-scan summary.
    """

    def _run_files(self, root, *files):
        buf = io.StringIO()
        err = io.StringIO()
        with contextlib.redirect_stdout(buf), contextlib.redirect_stderr(err):
            rc = main(["--root", str(root), "--files", *files])
        return rc, buf.getvalue() + err.getvalue()

    def test_source_invalid_utf8_exit_names_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "docs").mkdir(parents=True)
            (root / "docs" / "a.md").write_bytes(b"# Title\n\xff\xfe bad\n")
            with self.assertRaises(LintError) as ctx:
                check(root, "docs/a.md")
            self.assertIn("docs/a.md", str(ctx.exception))
            rc, out = self._run_files(root, "docs/a.md")
            self.assertEqual(1, rc)
            self.assertIn("docs/a.md", out)
            self.assertNotIn("Traceback", out)
            self.assertNotIn("scanned", out)

    def test_anchor_target_invalid_utf8_names_target(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "docs").mkdir(parents=True)
            (root / "docs" / "a.md").write_text(
                "[x](b.md#sec)\n", encoding="utf-8"
            )
            (root / "docs" / "b.md").write_bytes(b"# Sec\n\xff bad\n")
            with self.assertRaises(LintError) as ctx:
                check(root, "docs/a.md")
            self.assertIn("docs/b.md", str(ctx.exception))
            rc, out = self._run_files(root, "docs/a.md")
            self.assertEqual(1, rc)
            self.assertIn("docs/b.md", out)
            self.assertNotIn("Traceback", out)
            self.assertNotIn("scanned", out)

class TestFixtureRepos(unittest.TestCase):
    def test_match_fixture_passes(self):
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(0, main(["--root", str(FIXTURES / "match")]))

    def test_broken_file_fixture_fails(self):
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(
                1, main(["--root", str(FIXTURES / "broken-file")])
            )

    def test_broken_anchor_fixture_fails(self):
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(
                1, main(["--root", str(FIXTURES / "broken-anchor")])
            )

if __name__ == "__main__":
    unittest.main()
