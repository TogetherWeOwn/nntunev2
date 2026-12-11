#!/usr/bin/env python3
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from check_dependabot_coverage import (
    check_coverage,
    normalize_directory,
    parse_dependabot_entries,
    unpinned_from_refs,
)

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / ".github" / "scripts" / "check_dependabot_coverage.py"

DEPENDABOT = """\
# Lockfiles: Cargo.lock and workers/repair/Cargo.lock.
version: 2
updates:
  - package-ecosystem: "cargo"
    directory: "/"
  - package-ecosystem: "cargo"
    directory: "/workers/repair"
  - package-ecosystem: "docker"
    directory: "/containers/repair"
  - package-ecosystem: "npm"
    directory: "/e2e"
  - package-ecosystem: "github-actions"
    directory: "/"
"""

ROOT_CARGO = """\
[workspace]
members = []
exclude = ["workers/repair"]
"""


def write(path, content):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")


def make_fixture(extra_updates=""):
    tmp = Path(tempfile.mkdtemp(prefix="dependabot-coverage-"))
    write(tmp / "Cargo.toml", ROOT_CARGO)
    write(tmp / "Cargo.lock", "lock")
    write(tmp / "workers" / "repair" / "Cargo.toml", "[package]\nname = \"x\"\n")
    write(tmp / "workers" / "repair" / "Cargo.lock", "lock")
    write(
        tmp / "containers" / "repair" / "Dockerfile",
        "FROM debian:bookworm-slim@sha256:"
        "7c7b2c966bc9ee8cedfeef67e0e279108992c77681fa595db4a9d65c06ccc587\n",
    )
    write(tmp / "e2e" / "package.json", "{}\n")
    (tmp / ".github" / "workflows").mkdir(parents=True)
    write(tmp / ".github" / "dependabot.yml", DEPENDABOT + extra_updates)
    write(tmp / ".gitignore", "Cargo.lock\n!/Cargo.lock\n!/workers/repair/Cargo.lock\n")
    return tmp


def run_check(root):
    proc = subprocess.run(
        [sys.executable, str(SCRIPT), "--root", str(root)],
        capture_output=True,
        text=True,
        cwd=str(ROOT),
    )
    return proc.returncode, proc.stdout, proc.stderr


class DependabotCoverageTests(unittest.TestCase):
    def test_missing_repair_cargo_entry_fails(self):
        tmp = make_fixture()
        try:
            text = (tmp / ".github" / "dependabot.yml").read_text(encoding="utf-8")
            text = text.replace('directory: "/workers/repair"', 'directory: "/workers/mb"')
            (tmp / ".github" / "dependabot.yml").write_text(text, encoding="utf-8")
            drift, err = check_coverage(tmp)
            self.assertIsNone(err, err)
            self.assertTrue(
                any("/workers/repair" in d for d in drift),
                drift,
            )
            code, out, _ = run_check(tmp)
            self.assertEqual(code, 1, out)
        finally:
            shutil.rmtree(tmp, ignore_errors=True)

    def test_unpinned_from_fails(self):
        tmp = make_fixture()
        try:
            dockerfile = tmp / "containers" / "repair" / "Dockerfile"
            text = dockerfile.read_text(encoding="utf-8")
            dockerfile.write_text(
                text.split("@sha256:")[0] + "\n", encoding="utf-8"
            )
            drift, err = check_coverage(tmp)
            self.assertIsNone(err, err)
            self.assertTrue(
                any("Dockerfile" in d and "FROM" in d for d in drift), drift
            )
            code, out, _ = run_check(tmp)
            self.assertEqual(code, 1, out)
        finally:
            shutil.rmtree(tmp, ignore_errors=True)

    def test_cr_hidden_fake_stage_fails(self):
        tmp = make_fixture()
        try:
            dockerfile = tmp / "containers" / "repair" / "Dockerfile"
            pinned = dockerfile.read_text(encoding="utf-8")
            dockerfile.write_bytes(
                (
                    "# note\r"
                    + pinned.replace("\n", " AS base\n", 1)
                    + "FROM base\n"
                ).encode("utf-8")
            )
            drift, err = check_coverage(tmp)
            self.assertIsNone(err, err)
            self.assertTrue(
                any("Dockerfile" in d and "'base'" in d for d in drift),
                drift,
            )
            code, out, _ = run_check(tmp)
            self.assertEqual(code, 1, out)
        finally:
            shutil.rmtree(tmp, ignore_errors=True)

    def test_unpinned_from_refs_unit(self):
        digest = "0" * 64
        self.assertEqual(
            unpinned_from_refs(f"FROM img:tag@sha256:{digest} AS build\n"), []
        )
        self.assertEqual(
            unpinned_from_refs(
                f"from --platform=linux/amd64 img@sha256:{digest}\n"
            ),
            [(1, f"img@sha256:{digest}")],
        )
        self.assertEqual(
            unpinned_from_refs(f"FROM img@sha256:{digest}\n"),
            [(1, f"img@sha256:{digest}")],
        )
        self.assertEqual(
            unpinned_from_refs("FROM img:tag\n"), [(1, "img:tag")]
        )
        self.assertEqual(
            unpinned_from_refs(f"FROM img:tag@sha256:{'0' * 63}\n"),
            [(1, f"img:tag@sha256:{'0' * 63}")],
        )
        self.assertEqual(
            unpinned_from_refs(
                f"FROM img:tag@sha256:{digest} AS base\nFROM BASE AS rt\n"
            ),
            [],
        )
        self.assertEqual(
            unpinned_from_refs("FROM debian AS debian\n"), [(1, "debian")]
        )
        self.assertEqual(
            unpinned_from_refs("FROM postgres AS postgres\n"),
            [(1, "postgres")],
        )
        self.assertEqual(
            unpinned_from_refs(
                f"FROM registry:5000/org/img@sha256:{digest}\n"
            ),
            [(1, f"registry:5000/org/img@sha256:{digest}")],
        )
        self.assertEqual(
            unpinned_from_refs(
                f"FROM registry:5000/org/img:tag@sha256:{digest}\n"
            ),
            [],
        )
        self.assertEqual(unpinned_from_refs("FROM scratch\n"), [])
        self.assertEqual(unpinned_from_refs("FROM SCRATCH\n"), [])
        self.assertEqual(
            unpinned_from_refs("\ufeffFROM debian\n"), [(1, "debian")]
        )
        self.assertEqual(
            unpinned_from_refs(f"\ufeffFROM img:tag@sha256:{digest}\n"), []
        )
        self.assertEqual(
            unpinned_from_refs("\xa0FROM debian\n"), [(1, "debian")]
        )
        self.assertEqual(unpinned_from_refs("FROM\xa0debian\n"), [])
        self.assertEqual(
            unpinned_from_refs(
                "RUN <<EOF\n"
                f"FROM img:tag@sha256:{digest} AS base\n"
                "EOF\n"
                "FROM base\n"
            ),
            [(4, "base")],
        )
        self.assertEqual(
            unpinned_from_refs(
                "COPY <<EOF /fixture\n"
                f"FROM img:tag@sha256:{digest} AS base\n"
                "EOF\n"
                "FROM base\n"
            ),
            [(4, "base")],
        )
        self.assertEqual(
            unpinned_from_refs(
                "ADD <<EOF /fixture\n"
                f"FROM img:tag@sha256:{digest} AS base\n"
                "EOF\n"
                "FROM base\n"
            ),
            [(4, "base")],
        )
        self.assertEqual(
            unpinned_from_refs(
                "RUN <<-EOF\n"
                f"\tFROM img:tag@sha256:{digest} AS base\n"
                "\tEOF\n"
                "FROM base\n"
            ),
            [(4, "base")],
        )
        self.assertEqual(
            unpinned_from_refs(
                'RUN <<"EOF"\n'
                f"FROM img:tag@sha256:{digest} AS base\n"
                "EOF\n"
                "FROM base\n"
            ),
            [(4, "base")],
        )
        self.assertEqual(
            unpinned_from_refs(
                "RUN cat 2<<EOF\n"
                f"FROM img:tag@sha256:{digest} AS base\n"
                "EOF\n"
                "FROM base\n"
            ),
            [(4, "base")],
        )
        for opener in ["<< EOF", "<<\tEOF", "<<   EOF", '<< "EOF"',
                       "2<< EOF"]:
            with self.subTest(opener=opener):
                self.assertEqual(
                    unpinned_from_refs(
                        f"RUN {opener}\n"
                        f"FROM img:tag@sha256:{digest} AS base\n"
                        "EOF\n"
                        "FROM base\n"
                    ),
                    [(4, "base")],
                )
        self.assertEqual(
            unpinned_from_refs(
                "RUN <<\xa0EOF\n"
                f"FROM img:tag@sha256:{digest} AS base\n"
                "EOF\n"
                "FROM base\n"
            ),
            [],
        )
        self.assertEqual(
            unpinned_from_refs(
                "RUN <<- EOF\n"
                f"FROM img:tag@sha256:{digest} AS base\n"
                "EOF\n"
                "FROM base\n"
            ),
            [],
        )
        self.assertEqual(
            unpinned_from_refs(
                "RUN << <<EOF\n"
                f"FROM img:tag@sha256:{digest} AS base\n"
                "EOF\n"
                "FROM base\n"
            ),
            [],
        )
        self.assertEqual(
            unpinned_from_refs(
                "RUN <<EOF\n"
                f"FROM img:tag@sha256:{digest} AS base\n"
                "EOF \n"
                "EOF\n"
                "FROM base\n"
            ),
            [(5, "base")],
        )
        self.assertEqual(
            unpinned_from_refs(
                "RUN <<A echo hi <<B echo yo\n"
                f"FROM img:tag@sha256:{digest} AS base\n"
                "A\n"
                "echo body\n"
                "B\n"
                "FROM base\n"
            ),
            [(6, "base")],
        )
        self.assertEqual(
            unpinned_from_refs(
                "ONBUILD RUN <<EOF\n"
                f"FROM img:tag@sha256:{digest} AS base\n"
                "EOF\n"
                "FROM base\n"
            ),
            [(4, "base")],
        )
        self.assertEqual(
            unpinned_from_refs(
                f"FROM img:tag@sha256:{digest} AS base\n"
                "RUN <<EOF\n"
                "echo hi\n"
                "EOF\n"
                "FROM base\n"
            ),
            [],
        )
        self.assertEqual(
            unpinned_from_refs('RUN ["echo", "<<EOF"]\nFROM debian\n'),
            [(2, "debian")],
        )
        self.assertEqual(
            unpinned_from_refs("ENV X=<<EOF\nFROM debian\n"),
            [(2, "debian")],
        )
        self.assertEqual(
            unpinned_from_refs("RUN echo '<<EOF'\nFROM debian\n"),
            [(2, "debian")],
        )
        self.assertEqual(
            unpinned_from_refs("# RUN <<EOF\nFROM debian\n"),
            [(2, "debian")],
        )
        self.assertEqual(
            unpinned_from_refs(
                "RUN echo\xa0<<EOF\n"
                f"FROM img:tag@sha256:{digest} AS base\n"
                "EOF\n"
                "FROM base\n"
            ),
            [(4, "base")],
        )
        self.assertEqual(
            unpinned_from_refs(
                "RUN echo foo\\\n"
                "<<EOF\n"
                f"FROM img:tag@sha256:{digest} AS base\n"
                "EOF\n"
                "FROM base\n"
            ),
            [],
        )
        self.assertEqual(
            unpinned_from_refs(
                "RUN echo foo \\\n"
                "  <<EOF\n"
                f"FROM img:tag@sha256:{digest} AS base\n"
                "EOF\n"
                "FROM base\n"
            ),
            [(5, "base")],
        )
        for sep in ["\v", "\f", "\r", "\x1c", "\x85", "\u2028", "\u2029"]:
            with self.subTest(sep=repr(sep)):
                self.assertEqual(
                    unpinned_from_refs(
                        f"# note{sep}FROM img:tag@sha256:{digest} AS debian\n"
                        "FROM debian\n"
                    ),
                    [(2, "debian")],
                )
        for sep in ["\u2028", "\x85", "\v", "\f"]:
            with self.subTest(sep=repr(sep)):
                self.assertEqual(
                    unpinned_from_refs(
                        f"RUN echo{sep}<<EOF\n"
                        f"FROM img:tag@sha256:{digest} AS base\n"
                        "EOF\n"
                        "FROM base\n"
                    ),
                    [(4, "base")],
                )
        for sep in ["\v", "\f", "\r"]:
            with self.subTest(sep=repr(sep)):
                self.assertEqual(
                    unpinned_from_refs(f"FROM{sep}img:tag\n"),
                    [(1, "img:tag")],
                )
        self.assertEqual(
            unpinned_from_refs(
                "RUN\v<<EOF\n"
                f"FROM img:tag@sha256:{digest} AS base\n"
                "EOF\n"
                "FROM base\n"
            ),
            [(4, "base")],
        )

    def test_own_workspace_crate_without_entry_fails(self):
        tmp = make_fixture()
        try:
            write(
                tmp / "workers" / "solo" / "Cargo.toml",
                "[package]\nname = \"solo\"\nversion = \"0.1.0\"\n\n[workspace]\n",
            )
            drift, err = check_coverage(tmp)
            self.assertIsNone(err, err)
            self.assertTrue(any("/workers/solo" in d for d in drift), drift)
            code, out, _ = run_check(tmp)
            self.assertEqual(code, 1, out)
        finally:
            shutil.rmtree(tmp, ignore_errors=True)

if __name__ == "__main__":
    unittest.main(verbosity=2)
