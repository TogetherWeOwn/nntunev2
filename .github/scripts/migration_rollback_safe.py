#!/usr/bin/env python3
"""Fail a PR whose new migration cannot be rolled back, because main deploys production on merge."""

import argparse
import re
import subprocess
import sys
from pathlib import Path

CODE_PATHS = ("workers", "crates", "apps/web/src")
# `ALTER TABLE t DROP <word>` is a column drop unless the word names something else.
NOT_A_COLUMN = {"constraint", "default", "not", "identity", "expression"}
NAME = r'(?:if\s+(?:not\s+)?exists\s+)?(?:only\s+)?(?:(?:"?\w+"?\.)?)"?(\w+)"?'


def strip_comments(sql):
    sql = re.sub(r"/\*.*?\*/", " ", sql, flags=re.S)
    return re.sub(r"--[^\n]*", " ", sql)


def statements(sql):
    return [" ".join(s.lower().split()) for s in strip_comments(sql).split(";") if s.strip()]


def alter_clauses(statement):
    depth, clauses, current = 0, [], ""
    for char in statement:
        depth += char == "("
        depth -= char == ")"
        if char == "," and depth == 0:
            clauses.append(current.strip())
            current = ""
        else:
            current += char
    clauses.append(current.strip())
    return clauses


def ddl_start(statement):
    """Cut a statement down to its first DROP/ALTER TABLE, so DDL inside a DO block or function body still counts."""
    found = re.search(r"\b(?:drop|alter) table\b", statement)
    return statement[found.start():] if found else statement


def violations(sql):
    found = []
    for statement in map(ddl_start, statements(sql)):
        table = re.match(rf"alter table {NAME}\s+(.*)", statement)
        drop_tables = re.match(r"drop table\s+(.*)", statement)
        if drop_tables:
            for item in drop_tables.group(1).split(","):
                named = re.match(NAME, item.strip())
                if named:
                    found.append(("DROP TABLE", named.group(1)))
        elif table:
            for clause in alter_clauses(table.group(2)):
                if re.match(r"rename\b(?!\s+constraint)", clause):
                    found.append(("ALTER TABLE ... RENAME", None))
                drop = re.match(rf"drop\s+(?:column\s+)?{NAME}", clause)
                if drop and not re.match(rf"drop\s+(?:{'|'.join(NOT_A_COLUMN)})\b", clause):
                    found.append(("DROP COLUMN", drop.group(1)))
                if re.match(r"alter\s+(?:column\s+)?\"?\w+\"?\s+set\s+not\s+null", clause):
                    found.append(("SET NOT NULL", None))
                if re.match(r"add\s+(?:column\s+)?", clause) and re.search(r"\bnot\s+null\b", clause) \
                        and not re.search(r"\bdefault\b|\bgenerated\b", clause) \
                        and not re.match(r"add\s+(?:constraint|primary|unique|foreign|check|exclude)\b", clause):
                    found.append(("ADD COLUMN NOT NULL without DEFAULT", None))
    return found


def git(root, *args):
    return subprocess.run(["git", "-C", str(root), *args], check=True, capture_output=True, text=True).stdout


def used_at_base(root, base_ref, name):
    result = subprocess.run(
        ["git", "-C", str(root), "grep", "-wiq", "-e", name, base_ref, "--", *CODE_PATHS],
        check=False,
        capture_output=True,
    )
    if result.returncode == 0:
        return True
    if result.returncode == 1:
        return False
    stderr = result.stderr.decode("utf-8", "replace").strip() if isinstance(result.stderr, bytes) else result.stderr.strip()
    raise RuntimeError(f"git grep failed for {name!r} at {base_ref}: {stderr or f'exit {result.returncode}'}")


def check(root, base_ref):
    added = git(root, "diff", "--name-only", "--diff-filter=A", f"{base_ref}...HEAD", "--", "migrations/*.sql").split()
    problems = []
    for path in added:
        for reason, name in violations((Path(root) / path).read_text(encoding="utf-8")):
            if name is not None and not used_at_base(root, base_ref, name):
                continue
            detail = f" ({name} is still used by the code now in production)" if name else ""
            problems.append(f"{path}: {reason}{detail}")
    return problems


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", default=".")
    parser.add_argument("--base-ref", required=True)
    args = parser.parse_args(argv)
    problems = check(args.root, args.base_ref)
    for problem in problems:
        print(f"::error::{problem}")
    if problems:
        sys.exit(
            "A migration must be rollback-safe: add first (expand), and drop or rename only after the code "
            "no longer uses the old name (contract). See docs/ops.md, Production deploys.")
    print("Migrations are rollback-safe.")


if __name__ == "__main__":
    main()
