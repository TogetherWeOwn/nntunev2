#!/usr/bin/env python3
"""Fail a PR or commit whose new or changed migration cannot be rolled back: the live version keeps reading the old schema."""

import argparse
from collections.abc import Iterable, Iterator
import re
import subprocess
import sys
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))
from sql_lex import DOLLAR_TAG_RE, mask_quoted_sql, split_top_level_statements, tokens  # noqa: E402

CODE_PATHS = ("workers", "crates", "apps/web/src", "containers")
# These files define test schemas. A definition there is not a production read.
NON_RUNTIME_SCHEMA_PATHS = frozenset({
    "workers/api/src/ingest_session_schema.sql",
    "workers/api/src/ingest_session_completion_schema.sql",
    "workers/api/src/ingest_session_part_schema.sql",
    "workers/api/src/private_library_schema.sql",
})
NOT_A_COLUMN = {"constraint", "default", "not", "identity", "expression"}
NAME = r'(?:if\s+(?:not\s+)?exists\s+)?(?:only\s+)?(?:(?:"?\w+"?\.)?)"?(\w+)"?'
QUALIFIED_NAME = r'(?:(?:"?\w+"?\.)?)"?(\w+)"?'
GIT_TIMEOUT_SECONDS = 30


DO_START = re.compile(r"DO\b", re.I)
DO_PREFIX = re.compile(r"DO(?:\s+LANGUAGE\s+\w+)?\s*$", re.I)
FUNCTION_START = re.compile(r"CREATE\s+(?:OR\s+REPLACE\s+)?(?:FUNCTION|PROCEDURE)\b", re.I)
SQL_FUNCTION_LANGUAGE = re.compile(r'\bLANGUAGE\s+(?:"(?:sql|plpgsql)"|(?:sql|plpgsql)\b)', re.I)
EXECUTE_PREFIX = re.compile(r"\bEXECUTE\s*$", re.I)
DDL_START = re.compile(r"\b(?:drop|alter)\s+(?:table|materialized\s+view|view|function|procedure|type)\b", re.I)
ENUM_RENAME = re.compile(rf"alter\s+type\s+{QUALIFIED_NAME}\s+rename\s+value\s+'((?:[^']|'')+)'\s+to\b")


def executable_body(statement: str, *, in_body: bool) -> str | None:
    """Open quoted code in DO, CREATE FUNCTION/PROCEDURE, and literal EXECUTE statements."""
    is_do = DO_START.match(statement) is not None
    is_function = (
        FUNCTION_START.match(statement) is not None
        and SQL_FUNCTION_LANGUAGE.search(mask_quoted_sql(statement)) is not None
    )
    if not (is_do or is_function or in_body):
        return None
    for kind, start, end in tokens(statement):
        if kind not in ("string", "dollar"):
            continue
        prefix = mask_quoted_sql(statement[:start], identifiers=True)
        if not ((is_do and DO_PREFIX.fullmatch(prefix))
                or (is_function and re.search(r"\bAS\s*$", prefix, re.I))
                or (in_body and EXECUTE_PREFIX.search(prefix) and not statement[end:].strip())):
            continue
        literal = statement[start:end]
        if tag := DOLLAR_TAG_RE.match(literal):
            return literal[tag.end():-tag.end()]
        return literal[literal.index("'") + 1:-1].replace("''", "'")
    return None


def ddl_statements(sql: str, *, in_body: bool = False) -> Iterator[tuple[str, str]]:
    """Yield the code and original text of each candidate destructive statement."""
    for statement in split_top_level_statements(sql):
        if (body := executable_body(statement, in_body=in_body)) is not None:
            yield from ddl_statements(body, in_body=True)
            continue
        scan = mask_quoted_sql(statement, identifiers=True)
        ddl = DDL_START.search(scan) if in_body else DDL_START.match(scan)
        if ddl is not None:
            raw = statement[ddl.start():]
            yield " ".join(mask_quoted_sql(raw).lower().split()), " ".join(raw.lower().split())


def alter_clauses(statement: str) -> list[str]:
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


def violations(sql: str) -> list[tuple[str, str | None]]:
    found: list[tuple[str, str | None]] = []
    for statement, raw in ddl_statements(sql):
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
            rf"alter\s+type\s+{QUALIFIED_NAME}\s+rename\s+(?:value\s+\?+\s+to\b|to\b)",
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
            enum_rename = ENUM_RENAME.match(raw)
            name = enum_rename.group(2).replace("''", "'") if enum_rename else alter_type_rename.group(1)
            found.append(("ALTER TYPE ... RENAME", name))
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


def git(root: Path | str, *args: str) -> str:
    return subprocess.run(
        ["git", "-C", str(root), *args], check=True, capture_output=True, text=True, timeout=GIT_TIMEOUT_SECONDS,
    ).stdout


def used_at_base(root: Path | str, base_ref: str, name: str) -> bool:
    exclusions = [f":(exclude,literal){path}" for path in sorted(NON_RUNTIME_SCHEMA_PATHS)]
    result = subprocess.run(
        ["git", "-C", str(root), "grep", "-wiq", "-e", name, base_ref, "--", *CODE_PATHS, *exclusions],
        check=False, capture_output=True, timeout=GIT_TIMEOUT_SECONDS,
    )
    if result.returncode not in (0, 1):  # 1 is "not found"; anything else is a search that did not run.
        result.check_returncode()
    return result.returncode == 0


def check_files(
    git_root: Path | str, base_ref: str, paths: Iterable[str], *, file_root: Path | None = None,
) -> list[str]:
    base_dir = Path(git_root) if file_root is None else file_root
    problems: list[str] = []
    for path in paths:
        for reason, name in violations((base_dir / path).read_text(encoding="utf-8")):
            if name is not None and not used_at_base(git_root, base_ref, name):
                continue
            detail = f" ({name} is still used by the code now in production)" if name else ""
            problems.append(f"{path}: {reason}{detail}")
    return problems


def check(root: Path | str, base_ref: str, only: set[str] | None = None) -> list[str]:
    changed = git(root, "diff", "--name-only", "--diff-filter=AMR", f"{base_ref}...HEAD", "--", "migrations/*.sql").split()
    return check_files(root, base_ref, (path for path in changed if only is None or path in only))


def main(argv: list[str] | None = None) -> None:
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
