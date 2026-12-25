#!/usr/bin/env python3
"""Fail a PR or commit whose new/changed migration cannot be rolled back."""

import argparse
import re
import subprocess
import sys
from pathlib import Path

CODE_PATHS = ("workers", "crates", "apps/web/src", "containers")
NOT_A_COLUMN = {"constraint", "default", "not", "identity", "expression"}
NAME = r'(?:if\s+(?:not\s+)?exists\s+)?(?:only\s+)?(?:(?:"?\w+"?\.)?)"?(\w+)"?'
QUALIFIED_NAME = r'(?:(?:"?\w+"?\.)?)"?(\w+)"?'
GIT_TIMEOUT_SECONDS = 30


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
    """Cut a statement down to its first destructive DDL verb, including inside DO blocks."""
    found = re.search(
        r"\b(?:drop|alter)\s+(?:table|materialized\s+view|view|function|procedure|type)\b",
        statement,
    )
    return statement[found.start():] if found else statement


def violations(sql):
    found = []
    for statement in map(ddl_start, statements(sql)):
        table = re.match(rf"alter table {NAME}\s+(.*)", statement)
        drop_tables = re.match(r"drop table\s+(.*)", statement)
        drop_views = re.match(r"drop\s+(?:materialized\s+)?view\s+(.*)", statement)
        drop_funcs = re.match(r"drop\s+(?:function|procedure)\s+(?:if\s+exists\s+)?(.*)", statement)
        drop_types = re.match(r"drop\s+type\s+(.*)", statement)
        alter_view_rename = re.match(
            rf"alter\s+(?:materialized\s+)?view\s+(?:if\s+exists\s+)?{QUALIFIED_NAME}\s+rename\s+"
            rf"(?:column\s+\"?(\w+)\"?\s+to\b|to\b)",
            statement,
        )
        alter_func_rename = re.match(
            rf"alter\s+(?:function|procedure)\s+{QUALIFIED_NAME}(?:\s*\([^)]*\))?\s+rename\s+to\b",
            statement,
        )
        alter_type_rename = re.match(
            rf"alter\s+type\s+{QUALIFIED_NAME}\s+rename\s+(?:value\s+'([^']+)'\s+to\b|to\b)",
            statement,
        )

        if drop_tables:
            for item in drop_tables.group(1).split(","):
                named = re.match(NAME, item.strip())
                if named:
                    found.append(("DROP TABLE", named.group(1)))
        elif drop_views:
            for item in drop_views.group(1).split(","):
                named = re.match(NAME, item.strip())
                if named:
                    found.append(("DROP VIEW", named.group(1)))
        elif drop_funcs:
            for item in alter_clauses(drop_funcs.group(1)):
                named = re.match(QUALIFIED_NAME, item.strip())
                if named:
                    found.append(("DROP FUNCTION", named.group(1)))
        elif drop_types:
            for item in drop_types.group(1).split(","):
                named = re.match(NAME, item.strip())
                if named:
                    found.append(("DROP TYPE", named.group(1)))
        elif alter_view_rename:
            found.append(("ALTER VIEW ... RENAME", alter_view_rename.group(2) or alter_view_rename.group(1)))
        elif alter_func_rename:
            found.append(("ALTER FUNCTION ... RENAME", alter_func_rename.group(1)))
        elif alter_type_rename:
            found.append(("ALTER TYPE ... RENAME", alter_type_rename.group(2) or alter_type_rename.group(1)))
        elif table:
            for clause in alter_clauses(table.group(2)):
                if re.match(r"rename\b(?!\s+constraint)", clause):
                    found.append(("ALTER TABLE ... RENAME", None))
                drop = re.match(rf"drop\s+(?:column\s+)?{NAME}", clause)
                if drop and not re.match(rf"drop\s+(?:{'|'.join(NOT_A_COLUMN)})\b", clause):
                    found.append(("DROP COLUMN", drop.group(1)))
                if re.match(r"alter\s+(?:column\s+)?\"?\w+\"?\s+set\s+not\s+null", clause):
                    found.append(("SET NOT NULL", None))
                col_type = re.match(r"alter\s+(?:column\s+)?\"?(\w+)\"?\s+(?:set\s+data\s+)?type\b", clause)
                if col_type:
                    found.append(("ALTER COLUMN TYPE", col_type.group(1)))
                if re.match(r"add\s+(?:column\s+)?", clause) and re.search(r"\bnot\s+null\b", clause) \
                        and not re.search(r"\bdefault\b|\bgenerated\b|\bidentity\b", clause) \
                        and not re.match(r"add\s+(?:column\s+)?(?:if\s+not\s+exists\s+)?\"?\w+\"?\s+(?:big|small)?serial\b", clause) \
                        and not re.match(r"add\s+(?:constraint|primary|unique|foreign|check|exclude)\b", clause):
                    found.append(("ADD COLUMN NOT NULL without DEFAULT", None))
    return found


def git(root, *args, ok=(0,)):
    result = subprocess.run(
        ["git", "-C", str(root), *args],
        capture_output=True,
        text=True,
        timeout=GIT_TIMEOUT_SECONDS,
    )
    if result.returncode not in ok:
        raise RuntimeError(f"git {' '.join(args)} failed ({result.returncode}): {result.stderr.strip()}")
    return result


def _existing_code_paths(root, base_ref):
    out = git(root, "ls-tree", "--name-only", base_ref, "--", *CODE_PATHS).stdout
    found_roots = {line.strip() for line in out.splitlines() if line.strip()}
    present = [
        path for path in CODE_PATHS
        if path in found_roots or any(p == path or p.startswith(path + "/") for p in found_roots)
    ]
    return present or list(CODE_PATHS)


def used_at_base(root, base_ref, name, *, code_paths=None):
    paths = code_paths if code_paths is not None else _existing_code_paths(root, base_ref)
    return git(root, "grep", "-wiq", "-e", name, base_ref, "--", *paths, ok=(0, 1)).returncode == 0


def check_files(git_root, base_ref, paths, *, file_root=None):
    base_dir = Path(file_root) if file_root is not None else Path(git_root)
    code_paths = _existing_code_paths(git_root, base_ref)
    problems = []
    for path in paths:
        sql = (base_dir / path).read_text(encoding="utf-8")
        for reason, name in violations(sql):
            if name is not None and not used_at_base(git_root, base_ref, name, code_paths=code_paths):
                continue
            detail = f" ({name} is still used by the code now in production)" if name else ""
            problems.append(f"{path}: {reason}{detail}")
    return problems


def check(root, base_ref):
    changed = git(
        root, "diff", "--name-only", "--diff-filter=AM", f"{base_ref}...HEAD", "--", "migrations/*.sql"
    ).stdout.split()
    return check_files(root, base_ref, changed)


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
