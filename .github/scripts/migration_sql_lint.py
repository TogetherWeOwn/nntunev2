#!/usr/bin/env python3
"""Lint new and changed SQL migrations and non-migration schema SQL files.

Runs pinned squawk (.squawk.toml) plus repo-specific checks:
1. Changed or deleted schema SQL files whose actual changes no migration applies.
2. Non-concurrent CREATE INDEX on existing large app tables.
3. Volatile defaults and stored generated columns that rewrite existing large tables.
4. Changes that the live release cannot read (at commit via migration_rollback_safe).
"""

import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
from typing import NamedTuple

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))
import migration_rollback_safe as rollback_safe  # noqa: E402

REPO_ROOT = SCRIPT_DIR.parents[1]
SQUAWK_VERSION = "2.69.0"
SQUAWK_RELEASES = {
    ("linux", "x86_64"): (
        "squawk-linux-x64",
        "9af8b2b54135ab236389122bce6c9edc40a8db4347e77d19079f19dcceddc737",
    ),
    ("linux", "aarch64"): (
        "squawk-linux-arm64",
        "62ff9bc40a77a10b0a5b3784e81dbeca6b1c4225acf707791006a1d1feb59183",
    ),
    ("darwin", "x86_64"): (
        "squawk-darwin-x64",
        "69de36b42e05363cab5933b98bfb7e3a59038b6a3677c97e2abe10d82928d444",
    ),
    ("darwin", "arm64"): (
        "squawk-darwin-arm64",
        "209158e42765fb6b2aeb5afff7ddd012f7a03d6bca06f0339204af87c45b5a52",
    ),
}

GIT_TIMEOUT_SECONDS = 30
SQUAWK_TIMEOUT_SECONDS = 30
DOWNLOAD_TIMEOUT_SECONDS = 75

MIGRATION_PATH = re.compile(r"^migrations/([0-9]{4})_[A-Za-z0-9_]+\.sql$")

# Live write-busy app tables where a blocking index build or rewrite stalls writes.
LARGE_APP_TABLES = frozenset({
    "audit_log",
    "auth_challenges",
    "billing_operations",
    "billing_webhook_events",
    "cache_objects",
    "catalogue_s3_sources",
    "ingest_jobs",
    "library",
    "listen_events",
    "member_library_items",
    "member_playlist_tracks",
    "member_playlists",
    "play_signals",
    "playback_lease_slots",
    "playback_leases",
    "sessions",
    "storage_digest_reservations",
    "storage_validated_digest_references",
    "storage_validated_digest_winners",
    "stream_play_ledger",
    "track_lyrics",
    "track_lyrics_index",
    "track_media",
    "track_requests",
    "track_sources",
    "tracks",
    "usage_ledger",
    "users",
})

# Small mirror tables matching check_mirror_statements.py (#3332) plus import metadata.
SMALL_MIRROR_TABLES = frozenset({
    "mb_cc0_refresh_state",
    "mb_extras_load",
    "mb_genre",
    "mb_import_cursor",
    "mb_import_dlq",
    "mb_import_state",
    "mb_label",
    "mb_link_type",
    "mb_recording_display_title",
    "mb_replication_packet",
})

# Non-migration schema SQL files never applied to production by deploys.
WATCHED_SCHEMA_SQL = frozenset({
    "workers/api/src/ingest_session_schema.sql",
    "workers/api/src/ingest_session_completion_schema.sql",
    "workers/api/src/ingest_session_part_schema.sql",
    "workers/api/src/private_library_schema.sql",
})

# Scripts applied by deploy-production.yml, mb-import, or staging bootstrap.
EXEMPT_SQL_FILES = frozenset({
    "containers/mb-import/mirror-size.sql",
    "containers/mb-import/prune-mirror.sql",
    "ops/staging-trial-pg/bootstrap.sql",
    "scripts/private_trial_publication_locks.sql",
    "scripts/programmatic_ingest_grants.sql",
    "scripts/request_fulfilment_grants.sql",
})

EXEMPT_SQL_PREFIXES = (
    "migrations/",
    ".github/",
    "docs/",
    "ops/",
    "tests/",
    "workers/mb/seed/",
)

IDENT = r'(?:"[^"]+"|[A-Za-z_][A-Za-z0-9_$]*)'
QUALIFIED = rf"{IDENT}(?:\s*\.\s*{IDENT})*"

CREATE_TABLE_RE = re.compile(
    rf"\bCREATE\s+(?:UNLOGGED\s+|TEMP(?:ORARY)?\s+)?TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?({QUALIFIED})(?=\s|\(|$)",
    re.I,
)
CREATE_INDEX_PREFIX_RE = re.compile(
    rf"\bCREATE\s+(UNIQUE\s+)?INDEX\s+(CONCURRENTLY\s+)?(?:IF\s+NOT\s+EXISTS\s+)?"
    rf"(?:(?!ON\b)({IDENT})\s+)?ON\s+(?:ONLY\s+)?({QUALIFIED})"
    rf"(?:\s+USING\s+({IDENT}))?\s*\(",
    re.I,
)
CREATE_INDEX_RE = re.compile(
    rf"\bCREATE\s+(?:UNIQUE\s+)?INDEX\s+(CONCURRENTLY\s+)?(IF\s+NOT\s+EXISTS\s+)?(?:(?!ON\b)({IDENT})\s+)?ON\s+(?:ONLY\s+)?({QUALIFIED})(?=\s|\(|$)",
    re.I,
)
DROP_INDEX_RE = re.compile(
    rf"\bDROP\s+INDEX\s+(?:CONCURRENTLY\s+)?(?:IF\s+EXISTS\s+)?({QUALIFIED}(?:\s*,\s*{QUALIFIED})*)",
    re.I,
)
CONCURRENT_DDL_RE = re.compile(
    r"\b(?:CREATE\s+(?:UNIQUE\s+)?INDEX|DROP\s+INDEX|REINDEX\s+(?:INDEX|TABLE|SCHEMA|DATABASE|SYSTEM))\s+CONCURRENTLY\b",
    re.I,
)
PREBUILT_INDEX_ACK = re.compile(r"--\s*concurrent-index-prebuilt:\s*([A-Za-z0-9_\"$.]+)", re.I)
DDL_CREATE_OBJECT_RE = re.compile(
    rf"\bCREATE\s+(?:OR\s+REPLACE\s+)?(?:(?:UNLOGGED|TEMP(?:ORARY)?)\s+)?"
    rf"(MATERIALIZED\s+VIEW|VIEW|TABLE|FUNCTION|PROCEDURE|TRIGGER|TYPE)\s+"
    rf"(?:IF\s+NOT\s+EXISTS\s+)?({QUALIFIED})(?=\s|\(|$|;)",
    re.I,
)
ALTER_OBJECT_RE = re.compile(
    rf"\bALTER\s+(MATERIALIZED\s+VIEW|VIEW|TABLE|FUNCTION|PROCEDURE|TRIGGER|TYPE|INDEX)\s+"
    rf"(?:IF\s+EXISTS\s+)?(?:ONLY\s+)?({QUALIFIED})(?=\s|\(|$|;|,)",
    re.I,
)
DROP_OBJECT_RE = re.compile(
    rf"\bDROP\s+(MATERIALIZED\s+VIEW|VIEW|TABLE|FUNCTION|PROCEDURE|TRIGGER|TYPE|INDEX)\s+"
    rf"(?:CONCURRENTLY\s+)?(?:IF\s+EXISTS\s+)?(.*)",
    re.I | re.S,
)
ALTER_TABLE_STMT_RE = re.compile(
    rf"\bALTER\s+TABLE\s+(?:IF\s+EXISTS\s+)?(?:ONLY\s+)?({QUALIFIED})\s+(.*)",
    re.I | re.S,
)
ADD_COLUMN_CLAUSE_RE = re.compile(
    rf"^\s*ADD\s+(?:COLUMN\s+)?(?:IF\s+NOT\s+EXISTS\s+)?(?!(?:CONSTRAINT|PRIMARY|UNIQUE|FOREIGN|CHECK|EXCLUDE)\b)({IDENT})\s+(.*)",
    re.I | re.S,
)
VOLATILE_DEFAULT_RE = re.compile(
    r"\bDEFAULT\b[^,;]*?\b(?:pg_catalog\s*\.\s*)?"
    r"(?:gen_random_uuid|uuidv[47]|uuid_generate_v[14](?:mc)?|random|clock_timestamp|timeofday|nextval|setval|txid_current|pg_current_xact_id)\s*\(",
    re.I | re.S,
)
GENERATED_STORED_RE = re.compile(
    r"\bGENERATED\s+(?:ALWAYS\s+AS\s*\(.*?\)\s*STORED|(?:ALWAYS|BY\s+DEFAULT)\s+AS\s+IDENTITY)\b",
    re.I | re.S,
)
SERIAL_TYPE_RE = re.compile(r"^\s*(?:SMALLSERIAL|SERIAL|BIGSERIAL|SERIAL[248])\b", re.I)
SEARCH_PATH_RE = re.compile(r"\bSET\s+(?:LOCAL\s+)?search_path\s*(?:=|TO)\s*([^;]+)", re.I)
ACL_STMT_RE = re.compile(
    rf"\b(GRANT|REVOKE)\b[^;]*?\bON\s+(?:TABLE\s+|ALL\s+TABLES\s+IN\s+SCHEMA\s+|FUNCTION\s+|SCHEMA\s+)?({QUALIFIED}(?:\s*,\s*{QUALIFIED})*)",
    re.I | re.S,
)
DO_BLOCK_RE = re.compile(r"\bDO\s+(?:LANGUAGE\s+\w+\s+)?(\$(?:[A-Za-z_][A-Za-z0-9_]*)?\$)(.*?)\1", re.I | re.S)
EXECUTE_LITERAL_RE = re.compile(
    r"\bEXECUTE\s+(?:'((?:[^']|'')*)'|(\$(?:[A-Za-z_][A-Za-z0-9_]*)?\$)(.*?)\2)",
    re.I | re.S,
)
DOLLAR_TAG_RE = re.compile(r"\$(?:[A-Za-z_][A-Za-z0-9_]*)?\$")


class LintError(RuntimeError):
    pass


class IndexSpec(NamedTuple):
    unique: bool
    name: str
    schema: str
    table: str
    method: str
    key_expr: str
    include_expr: str
    where_expr: str

    def signature(self):
        return (self.unique, self.schema, self.table, self.method, self.key_expr, self.include_expr, self.where_expr)

    def label(self):
        prefix = "UNIQUE " if self.unique else ""
        named = f"{self.name} " if self.name else ""
        qual = f"{self.schema}.{self.table}" if self.schema else self.table
        return f"{prefix}INDEX {named}ON {qual} ({self.key_expr})"


def split_qualified(identifier):
    parts = [p.strip().strip('"').lower() for p in identifier.split(".") if p.strip()]
    if len(parts) >= 2:
        return parts[-2], parts[-1]
    return "", parts[0] if parts else ""


def bare_name(identifier):
    return split_qualified(identifier)[1]


def is_large_rewrite_table(table):
    if table in LARGE_APP_TABLES:
        return True
    return table.startswith("mb_") and table not in SMALL_MIRROR_TABLES


def git_blob_sha1(data):
    header = f"blob {len(data)}\0".encode("ascii")
    return hashlib.sha1(header + data).hexdigest()


def strip_sql_comments(sql):
    """Strip -- and /* ... */ comments while preserving quotes and dollar-quoted bodies."""
    out = []
    i = 0
    n = len(sql)
    while i < n:
        ch = sql[i]
        if ch == "-" and i + 1 < n and sql[i + 1] == "-":
            newline = sql.find("\n", i + 2)
            if newline == -1:
                break
            out.append("\n")
            i = newline + 1
        elif ch == "/" and i + 1 < n and sql[i + 1] == "*":
            depth = 1
            i += 2
            while i < n and depth > 0:
                if sql[i] == "/" and i + 1 < n and sql[i + 1] == "*":
                    depth += 1
                    i += 2
                elif sql[i] == "*" and i + 1 < n and sql[i + 1] == "/":
                    depth -= 1
                    i += 2
                else:
                    if sql[i] == "\n":
                        out.append("\n")
                    i += 1
            out.append(" ")
        elif ch in ("'", '"'):
            quote = ch
            out.append(ch)
            i += 1
            while i < n:
                out.append(sql[i])
                if sql[i] == quote:
                    if i + 1 < n and sql[i + 1] == quote:
                        out.append(sql[i + 1])
                        i += 2
                        continue
                    i += 1
                    break
                i += 1
        elif ch == "$":
            tag_match = DOLLAR_TAG_RE.match(sql, i)
            if tag_match:
                tag = tag_match.group(0)
                end = sql.find(tag, i + len(tag))
                if end == -1:
                    out.append(sql[i:])
                    break
                out.append(sql[i : end + len(tag)])
                i = end + len(tag)
            else:
                out.append(ch)
                i += 1
        else:
            out.append(ch)
            i += 1
    return "".join(out)


def normalize_sql(sql, *, lowercase_outside=False):
    """Collapse whitespace only outside SQL string literals, dollar-quotes, and quoted identifiers."""
    out = []
    i = 0
    n = len(sql)
    pending_space = False
    while i < n:
        ch = sql[i]
        if ch in ("'", '"'):
            if pending_space and out:
                out.append(" ")
            pending_space = False
            quote = ch
            out.append(ch)
            i += 1
            while i < n:
                out.append(sql[i])
                if sql[i] == quote:
                    if i + 1 < n and sql[i + 1] == quote:
                        out.append(sql[i + 1])
                        i += 2
                        continue
                    i += 1
                    break
                i += 1
        elif ch == "$":
            tag_match = DOLLAR_TAG_RE.match(sql, i)
            if tag_match:
                if pending_space and out:
                    out.append(" ")
                pending_space = False
                tag = tag_match.group(0)
                end = sql.find(tag, i + len(tag))
                if end == -1:
                    out.append(sql[i:])
                    break
                out.append(sql[i : end + len(tag)])
                i = end + len(tag)
            else:
                if pending_space and out:
                    out.append(" ")
                pending_space = False
                out.append(ch)
                i += 1
        elif ch.isspace():
            pending_space = True
            i += 1
        else:
            if pending_space and out:
                out.append(" ")
            pending_space = False
            out.append(ch.lower() if lowercase_outside else ch)
            i += 1
    return "".join(out)


def normalize_expr(expr):
    """Normalize SQL index/predicate expression while preserving literal contents."""
    norm = normalize_sql(expr, lowercase_outside=True)
    out = []
    i = 0
    n = len(norm)
    while i < n:
        ch = norm[i]
        if ch in ("'", '"'):
            quote = ch
            out.append(ch)
            i += 1
            while i < n:
                out.append(norm[i])
                if norm[i] == quote:
                    if i + 1 < n and norm[i + 1] == quote:
                        out.append(norm[i + 1])
                        i += 2
                        continue
                    i += 1
                    break
                i += 1
        elif ch == " " and i + 1 < n and norm[i + 1] in (",", ")"):
            i += 1
        elif ch == " " and out and out[-1] in ("(",):
            i += 1
        else:
            out.append(ch)
            i += 1
    return "".join(out).strip()


def split_top_level_statements(sql):
    """Split comment-stripped SQL on semicolons outside quotes and dollar-quoted strings."""
    cleaned = strip_sql_comments(sql)
    statements = []
    buf = []
    i = 0
    n = len(cleaned)
    while i < n:
        ch = cleaned[i]
        if ch in ("'", '"'):
            quote = ch
            buf.append(ch)
            i += 1
            while i < n:
                buf.append(cleaned[i])
                if cleaned[i] == quote:
                    if i + 1 < n and cleaned[i + 1] == quote:
                        buf.append(cleaned[i + 1])
                        i += 2
                        continue
                    i += 1
                    break
                i += 1
        elif ch == "$":
            tag_match = DOLLAR_TAG_RE.match(cleaned, i)
            if tag_match:
                tag = tag_match.group(0)
                end = cleaned.find(tag, i + len(tag))
                if end == -1:
                    buf.append(cleaned[i:])
                    break
                buf.append(cleaned[i : end + len(tag)])
                i = end + len(tag)
            else:
                buf.append(ch)
                i += 1
        elif ch == ";":
            stmt = "".join(buf).strip()
            if stmt:
                statements.append(stmt)
            buf = []
            i += 1
        else:
            buf.append(ch)
            i += 1
    tail = "".join(buf).strip()
    if tail:
        statements.append(tail)
    return statements


def split_top_level_commas(text):
    parts = []
    buf = []
    depth = 0
    i = 0
    n = len(text)
    while i < n:
        ch = text[i]
        if ch in ("'", '"'):
            quote = ch
            buf.append(ch)
            i += 1
            while i < n:
                buf.append(text[i])
                if text[i] == quote:
                    if i + 1 < n and text[i + 1] == quote:
                        buf.append(text[i + 1])
                        i += 2
                        continue
                    i += 1
                    break
                i += 1
        elif ch == "$":
            tag_match = DOLLAR_TAG_RE.match(text, i)
            if tag_match:
                tag = tag_match.group(0)
                end = text.find(tag, i + len(tag))
                if end == -1:
                    buf.append(text[i:])
                    break
                buf.append(text[i : end + len(tag)])
                i = end + len(tag)
            else:
                buf.append(ch)
                i += 1
        elif ch == "(":
            depth += 1
            buf.append(ch)
            i += 1
        elif ch == ")":
            depth = max(0, depth - 1)
            buf.append(ch)
            i += 1
        elif ch == "," and depth == 0:
            parts.append("".join(buf).strip())
            buf = []
            i += 1
        else:
            buf.append(ch)
            i += 1
    parts.append("".join(buf).strip())
    return [p for p in parts if p]


def extract_balanced_parens(text, open_idx):
    """Given index of '(' in text, return (inner_text, index_after_close_paren)."""
    depth = 0
    i = open_idx
    n = len(text)
    while i < n:
        ch = text[i]
        if ch in ("'", '"'):
            quote = ch
            i += 1
            while i < n:
                if text[i] == quote:
                    if i + 1 < n and text[i + 1] == quote:
                        i += 2
                        continue
                    i += 1
                    break
                i += 1
        elif ch == "$":
            tag_match = DOLLAR_TAG_RE.match(text, i)
            if tag_match:
                tag = tag_match.group(0)
                end = text.find(tag, i + len(tag))
                if end == -1:
                    return text[open_idx + 1 :], n
                i = end + len(tag)
            else:
                i += 1
        elif ch == "(":
            depth += 1
            i += 1
        elif ch == ")":
            depth -= 1
            if depth == 0:
                return text[open_idx + 1 : i], i + 1
            i += 1
        else:
            i += 1
    return text[open_idx + 1 :], n


def parse_create_index(stmt):
    match = CREATE_INDEX_PREFIX_RE.search(stmt)
    if not match:
        return None
    unique = bool(match.group(1))
    idx_name = bare_name(match.group(3)) if match.group(3) else ""
    schema, table = split_qualified(match.group(4))
    method = bare_name(match.group(5)) if match.group(5) else "btree"
    key_raw, pos = extract_balanced_parens(stmt, match.end() - 1)
    key_expr = normalize_expr(key_raw)
    tail = stmt[pos:]
    include_expr = ""
    inc_match = re.search(r"\bINCLUDE\s*\(", tail, re.I)
    if inc_match:
        inc_raw, inc_end = extract_balanced_parens(tail, inc_match.end() - 1)
        include_expr = normalize_expr(inc_raw)
        tail = tail[inc_end:]
    where_expr = ""
    where_match = re.search(r"\bWHERE\s+(.*)$", tail, re.I | re.S)
    if where_match:
        where_expr = normalize_expr(where_match.group(1))
    return IndexSpec(
        unique=unique,
        name=idx_name,
        schema=schema or "public",
        table=table,
        method=method,
        key_expr=key_expr,
        include_expr=include_expr,
        where_expr=where_expr,
    )


def parse_table_columns(stmt):
    open_idx = stmt.find("(")
    if open_idx == -1:
        return {}, []
    inner, _ = extract_balanced_parens(stmt, open_idx)
    columns = {}
    constraints = []
    for entry in split_top_level_commas(inner):
        norm = normalize_sql(entry)
        if re.match(r"^(?:CONSTRAINT|PRIMARY\s+KEY|UNIQUE|FOREIGN\s+KEY|CHECK|EXCLUDE)\b", norm, re.I):
            constraints.append(norm)
            continue
        col_match = re.match(rf"^({IDENT})\s+(.*)$", norm, re.S)
        if col_match:
            columns[bare_name(col_match.group(1))] = norm
    return columns, constraints


def extract_file_specs(sql):
    """Extract quote-normalized objects, table columns, indexes, and ACLs."""
    objects = {}
    table_columns = {}
    table_constraints = {}
    indexes = []
    acl_statements = []
    all_normalized = []

    for stmt in split_top_level_statements(sql):
        norm = normalize_sql(stmt)
        all_normalized.append(norm)

        idx = parse_create_index(stmt)
        if idx is not None:
            indexes.append(idx)
            continue

        create_match = DDL_CREATE_OBJECT_RE.search(stmt)
        if create_match:
            kind = " ".join(create_match.group(1).lower().split())
            schema, name = split_qualified(create_match.group(2))
            key = (kind, schema or "public", name)
            objects.setdefault(key, []).append(norm)
            if kind == "table":
                cols, cons = parse_table_columns(stmt)
                table_columns[(schema or "public", name)] = cols
                table_constraints[(schema or "public", name)] = cons
            continue

        alter_match = ALTER_OBJECT_RE.search(stmt)
        if alter_match:
            kind = " ".join(alter_match.group(1).lower().split())
            schema, name = split_qualified(alter_match.group(2))
            objects.setdefault((kind, schema or "public", name), []).append(norm)
            continue

        drop_match = DROP_OBJECT_RE.search(stmt)
        if drop_match:
            kind = " ".join(drop_match.group(1).lower().split())
            for item in split_top_level_commas(drop_match.group(2)):
                named = re.match(rf"^\s*({QUALIFIED})", item)
                if named:
                    schema, name = split_qualified(named.group(1))
                    objects.setdefault((kind, schema or "public", name), []).append(norm)
            continue

        if ACL_STMT_RE.search(stmt) or DO_BLOCK_RE.search(stmt):
            acl_statements.append(norm)

    return {
        "objects": objects,
        "table_columns": table_columns,
        "table_constraints": table_constraints,
        "indexes": indexes,
        "acl_statements": acl_statements,
        "all_normalized": all_normalized,
    }


def extract_ddl_objects(sql):
    """Compatibility helper mapping (kind, bare_name) -> normalized SQL texts."""
    specs = extract_file_specs(sql)
    out = {}
    for (kind, _schema, name), stmts in specs["objects"].items():
        out.setdefault((kind, name), []).extend(stmts)
    for idx in specs["indexes"]:
        key = ("index", idx.name) if idx.name else ("table", idx.table)
        out.setdefault(key, []).append(idx.label())
    return out


def _schemas_in_search_path(stmt):
    match = SEARCH_PATH_RE.search(stmt)
    if not match:
        return []
    return [p.strip().strip('"').lower() for p in match.group(1).split(",") if p.strip()]


def _collect_statement_ops(stmt, ops, search_schemas):
    sp = _schemas_in_search_path(stmt)
    if sp:
        search_schemas[:] = sp
        return

    idx = parse_create_index(stmt)
    if idx is not None:
        ops["created_indexes"].append(idx)
        return

    drop_idx = DROP_INDEX_RE.search(stmt)
    if drop_idx:
        for raw_name in drop_idx.group(1).split(","):
            schema, name = split_qualified(raw_name.strip())
            ops["dropped_indexes"].add((schema or "public", name))
        return

    create_match = DDL_CREATE_OBJECT_RE.search(stmt)
    if create_match:
        kind = " ".join(create_match.group(1).lower().split())
        schema, name = split_qualified(create_match.group(2))
        eff_schemas = {schema} if schema else (set(search_schemas) or {"public"})
        for s in eff_schemas:
            ops["replaced_objects"].add((kind, s, name))
            ops["applied_objects"].add((kind, s, name))
            if kind == "table":
                cols, _ = parse_table_columns(stmt)
                ops["added_columns"].setdefault((s, name), set()).update(cols.keys())
                ops["altered_tables"].add((s, name))
        return

    alter_table = ALTER_TABLE_STMT_RE.search(stmt)
    if alter_table:
        schema, table = split_qualified(alter_table.group(1))
        eff_schemas = {schema} if schema else (set(search_schemas) or {"public"})
        for s in eff_schemas:
            ops["altered_tables"].add((s, table))
            ops["applied_objects"].add(("table", s, table))
        for clause in split_top_level_commas(alter_table.group(2)):
            add_col = ADD_COLUMN_CLAUSE_RE.match(clause)
            if add_col:
                col_name = bare_name(add_col.group(1))
                for s in eff_schemas:
                    ops["added_columns"].setdefault((s, table), set()).add(col_name)
        return

    alter_match = ALTER_OBJECT_RE.search(stmt)
    if alter_match:
        kind = " ".join(alter_match.group(1).lower().split())
        schema, name = split_qualified(alter_match.group(2))
        eff_schemas = {schema} if schema else (set(search_schemas) or {"public"})
        for s in eff_schemas:
            ops["altered_objects"].add((kind, s, name))
            ops["applied_objects"].add((kind, s, name))
        return

    drop_match = DROP_OBJECT_RE.search(stmt)
    if drop_match:
        kind = " ".join(drop_match.group(1).lower().split())
        for item in split_top_level_commas(drop_match.group(2)):
            named = re.match(rf"^\s*({QUALIFIED})", item)
            if named:
                schema, name = split_qualified(named.group(1))
                eff_schemas = {schema} if schema else (set(search_schemas) or {"public"})
                for s in eff_schemas:
                    ops["dropped_objects"].add((kind, s, name))
        return

    acl = ACL_STMT_RE.search(stmt)
    if acl:
        ops["acl_verbs"].add(acl.group(1).lower())
        for raw_name in acl.group(2).split(","):
            ops["acl_targets"].add(bare_name(raw_name))


def extract_migration_ops(migration_texts):
    """Parse concrete DDL and ACL operations applied by a set of migrations."""
    ops = {
        "replaced_objects": set(),
        "altered_objects": set(),
        "applied_objects": set(),
        "dropped_objects": set(),
        "created_indexes": [],
        "dropped_indexes": set(),
        "altered_tables": set(),
        "added_columns": {},
        "acl_verbs": set(),
        "acl_targets": set(),
    }
    for sql in migration_texts:
        search_schemas = ["public"]
        for stmt in split_top_level_statements(sql):
            do_match = DO_BLOCK_RE.search(stmt)
            if do_match:
                body = do_match.group(2)
                for lit in EXECUTE_LITERAL_RE.finditer(body):
                    inner_sql = lit.group(1).replace("''", "'") if lit.group(1) is not None else lit.group(3)
                    for inner_stmt in split_top_level_statements(inner_sql):
                        _collect_statement_ops(inner_stmt, ops, list(search_schemas))
                for inner_stmt in split_top_level_statements(body):
                    if not re.search(r"\bEXECUTE\b", inner_stmt, re.I):
                        _collect_statement_ops(inner_stmt, ops, list(search_schemas))
                continue
            _collect_statement_ops(stmt, ops, search_schemas)
    return ops


def is_watched_non_migration_sql(rel_path):
    if not rel_path.endswith(".sql"):
        return False
    if rel_path in WATCHED_SCHEMA_SQL:
        return True
    if rel_path in EXEMPT_SQL_FILES:
        return False
    if rel_path.startswith(EXEMPT_SQL_PREFIXES):
        return False
    parts = PurePosixPath(rel_path).parts
    if "tests" in parts or "fixtures" in parts:
        return False
    return True


def _git(root, *args):
    try:
        return subprocess.run(
            ["git", "-C", str(root), *args],
            capture_output=True,
            timeout=GIT_TIMEOUT_SECONDS,
        )
    except subprocess.TimeoutExpired as exc:
        raise LintError(f"git {' '.join(args)} timed out after {GIT_TIMEOUT_SECONDS}s") from exc
    except OSError as exc:
        raise LintError(f"failed to run git: {exc}") from exc


def base_tree_blobs(git_root, base_commit):
    if not base_commit:
        return {}
    result = _git(git_root, "ls-tree", "-r", "-z", base_commit)
    if result.returncode != 0:
        raise LintError(f"cannot list tree for baseline {base_commit}")
    blobs = {}
    for record in result.stdout.decode("utf-8", "surrogateescape").split("\0"):
        if not record:
            continue
        meta, path = record.split("\t", 1)
        parts = meta.split()
        if len(parts) >= 3 and parts[1] == "blob":
            blobs[path] = parts[2]
    return blobs


def read_base_file(git_root, base_commit, rel_path):
    if not base_commit:
        return ""
    result = _git(git_root, "show", f"{base_commit}:{rel_path}")
    if result.returncode != 0:
        return ""
    return result.stdout.decode("utf-8", "replace")


def load_manifest_targets(root):
    manifest_path = root / "migrations" / "manifest.toml"
    if not manifest_path.is_file():
        return {}
    try:
        data = tomllib.loads(manifest_path.read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError):
        return {}
    entries = data.get("migration", [])
    if not isinstance(entries, list):
        return {}
    return {
        f"migrations/{entry['file']}": entry.get("target")
        for entry in entries
        if isinstance(entry, dict) and isinstance(entry.get("file"), str)
    }


def tables_created_before(root, migration_rel):
    match = MIGRATION_PATH.fullmatch(migration_rel)
    target_num = int(match.group(1)) if match else 10**9
    tables = set()
    mig_dir = root / "migrations"
    if not mig_dir.is_dir():
        return tables
    for path in sorted(mig_dir.glob("*.sql")):
        rel = f"migrations/{path.name}"
        m = MIGRATION_PATH.fullmatch(rel)
        if not m or int(m.group(1)) >= target_num:
            continue
        cleaned = strip_sql_comments(path.read_text(encoding="utf-8", errors="replace"))
        for created in CREATE_TABLE_RE.finditer(cleaned):
            tables.add(bare_name(created.group(1)))
    return tables


def check_large_table_indexes(changed_migrations, root):
    targets = load_manifest_targets(root)
    problems = []
    for rel in changed_migrations:
        sql = (root / rel).read_text(encoding="utf-8", errors="replace")
        cleaned = strip_sql_comments(sql)
        if CONCURRENT_DDL_RE.search(cleaned):
            problems.append((
                "ban-concurrent-index-creation-in-transaction",
                rel,
                "CONCURRENTLY fails at deploy time because apply_migration.py runs every "
                "migration inside --single-transaction; build the index CONCURRENTLY out-of-band "
                "before a CREATE INDEX IF NOT EXISTS migration (with `-- concurrent-index-prebuilt: <name>`)",
            ))
        is_mirror = targets.get(rel) == "mirror"
        prebuilt = {bare_name(m) for m in PREBUILT_INDEX_ACK.findall(sql)}
        prior_tables = tables_created_before(root, rel)
        created_fresh_here = set()
        for stmt in split_top_level_statements(cleaned):
            for created in CREATE_TABLE_RE.finditer(stmt):
                table = bare_name(created.group(1))
                if table not in prior_tables:
                    created_fresh_here.add(table)
            if not is_mirror:
                for idx in CREATE_INDEX_RE.finditer(stmt):
                    if idx.group(1):
                        continue
                    if_not_exists = bool(idx.group(2))
                    idx_name = bare_name(idx.group(3)) if idx.group(3) else None
                    table = bare_name(idx.group(4))
                    if if_not_exists and idx_name and idx_name in prebuilt:
                        continue
                    if table in LARGE_APP_TABLES and table not in created_fresh_here:
                        problems.append((
                            "large-table-index-not-concurrent",
                            rel,
                            f"CREATE INDEX on large table {table!r} without CONCURRENTLY blocks live writes; "
                            "prebuild the index CONCURRENTLY out-of-band, then record `CREATE INDEX IF NOT EXISTS` "
                            "with `-- concurrent-index-prebuilt: <index_name>`",
                        ))
            alter_tbl = ALTER_TABLE_STMT_RE.search(stmt)
            if alter_tbl:
                table = bare_name(alter_tbl.group(1))
                if is_large_rewrite_table(table) and table not in created_fresh_here:
                    for clause in split_top_level_commas(alter_tbl.group(2)):
                        add_col = ADD_COLUMN_CLAUSE_RE.match(clause)
                        if not add_col:
                            continue
                        col_name = bare_name(add_col.group(1))
                        rest = add_col.group(2)
                        if (
                            VOLATILE_DEFAULT_RE.search(rest)
                            or GENERATED_STORED_RE.search(rest)
                            or SERIAL_TYPE_RE.match(rest)
                        ):
                            problems.append((
                                "large-table-volatile-default",
                                rel,
                                f"ADD COLUMN {col_name!r} on large table {table!r} with a volatile DEFAULT, "
                                "SERIAL/IDENTITY, or GENERATED STORED expression rewrites the table under "
                                "ACCESS EXCLUSIVE lock; add nullable, backfill in batches, then set default",
                            ))
    return problems


def _index_applied_by_migrations(spec, ops):
    for created in ops["created_indexes"]:
        if created.signature() == spec.signature():
            if not spec.name or not created.name or created.name == spec.name:
                return True
    return False


def check_unapplied_sql_files(changed_sql, changed_migrations, root, git_root, base_commit):
    problems = []
    if not changed_sql:
        return problems

    migration_texts = [
        (root / rel).read_text(encoding="utf-8", errors="replace")
        for rel in changed_migrations
    ]
    ops = extract_migration_ops(migration_texts)

    for rel in changed_sql:
        target_path = root / rel
        before_text = read_base_file(git_root, base_commit, rel)
        if not target_path.is_file():
            if rel in WATCHED_SCHEMA_SQL:
                problems.append((
                    "unapplied-sql-file",
                    rel,
                    "watched schema SQL file was deleted; keep schema definitions intact or retire "
                    "their objects explicitly through a migration",
                ))
            else:
                before_specs = extract_file_specs(before_text)
                if before_specs["objects"] or before_specs["indexes"]:
                    problems.append((
                        "unapplied-sql-file",
                        rel,
                        "watched DDL SQL file was deleted without a migration retiring its definitions",
                    ))
            continue

        after_text = target_path.read_text(encoding="utf-8", errors="replace")
        before = extract_file_specs(before_text)
        after = extract_file_specs(after_text)
        missing = []

        for key in sorted(set(before["objects"]) | set(after["objects"])):
            kind, schema, name = key
            b_stmts = before["objects"].get(key)
            a_stmts = after["objects"].get(key)
            if b_stmts == a_stmts:
                continue
            qual = f"{schema}.{name}" if schema else name
            if a_stmts is None:
                if (kind, schema, name) not in ops["dropped_objects"]:
                    missing.append(f"removed {kind} {qual}")
                continue
            if kind == "table" and b_stmts is not None:
                b_cols = before["table_columns"].get((schema, name), {})
                a_cols = after["table_columns"].get((schema, name), {})
                new_cols = sorted(set(a_cols) - set(b_cols))
                if new_cols:
                    mig_cols = ops["added_columns"].get((schema, name), set())
                    unapplied_cols = [c for c in new_cols if c not in mig_cols]
                    if unapplied_cols:
                        missing.append(f"table {qual} column(s) {', '.join(unapplied_cols)}")
                elif (schema, name) not in ops["altered_tables"] and (kind, schema, name) not in ops["applied_objects"]:
                    missing.append(f"{kind} {qual}")
            elif kind in ("view", "materialized view", "function", "procedure", "trigger"):
                b_creates = [s for s in (b_stmts or []) if DDL_CREATE_OBJECT_RE.search(s)]
                a_creates = [s for s in a_stmts if DDL_CREATE_OBJECT_RE.search(s)]
                if b_creates != a_creates:
                    if (kind, schema, name) not in ops["replaced_objects"]:
                        missing.append(f"{kind} {qual}")
                elif (kind, schema, name) not in ops["applied_objects"]:
                    missing.append(f"{kind} {qual}")
            else:
                if (kind, schema, name) not in ops["applied_objects"]:
                    missing.append(f"{kind} {qual}")

        before_idx_sigs = {(idx.name, idx.signature()): idx for idx in before["indexes"]}
        after_idx_sigs = {(idx.name, idx.signature()): idx for idx in after["indexes"]}
        for sig, idx in sorted(after_idx_sigs.items(), key=lambda kv: kv[1].label()):
            if sig in before_idx_sigs:
                continue
            if not _index_applied_by_migrations(idx, ops):
                missing.append(idx.label())
        for sig, idx in sorted(before_idx_sigs.items(), key=lambda kv: kv[1].label()):
            if sig in after_idx_sigs:
                continue
            replaced_on_table = any(
                c.table == idx.table and c.schema == idx.schema for c in ops["created_indexes"]
            )
            if idx.name:
                dropped = (idx.schema, idx.name) in ops["dropped_indexes"]
            else:
                dropped = any(idx.table in name for _s, name in ops["dropped_indexes"])
            if not replaced_on_table and not dropped:
                missing.append(f"removed {idx.label()}")

        if not missing and before["all_normalized"] != after["all_normalized"]:
            if not (before["objects"] != after["objects"] or before_idx_sigs != after_idx_sigs):
                if before["acl_statements"] != after["acl_statements"]:
                    if not ops["acl_verbs"]:
                        missing.append("ACL statements")
                elif not ops["applied_objects"] and not ops["created_indexes"]:
                    missing.append("SQL statements")

        if missing:
            listed = "; ".join(missing)
            problems.append((
                "unapplied-sql-file",
                rel,
                f"changed SQL definition(s) ({listed}) are not applied by any migration in this change; "
                "production deploys only apply numbered files in migrations/",
            ))
    return problems


def _platform_key():
    sys_name = platform.system().lower()
    machine = platform.machine().lower()
    if machine in ("x86_64", "amd64"):
        arch = "x86_64"
    elif machine in ("aarch64", "arm64"):
        arch = "arm64" if sys_name == "darwin" else "aarch64"
    else:
        arch = machine
    return (sys_name, arch)


def _squawk_version_matches(binary):
    try:
        result = subprocess.run([str(binary), "--version"], capture_output=True, text=True, timeout=10)
    except (OSError, subprocess.TimeoutExpired):
        return False
    return result.returncode == 0 and result.stdout.strip().startswith(f"squawk {SQUAWK_VERSION}")


def _sha256_file(path):
    hasher = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(65536), b""):
            hasher.update(chunk)
    return hasher.hexdigest()


def resolve_squawk():
    override = os.environ.get("SQUAWK_BIN", "").strip()
    if override:
        return override

    on_path = shutil.which("squawk")
    if on_path and _squawk_version_matches(on_path):
        return on_path

    key = _platform_key()
    if key not in SQUAWK_RELEASES:
        raise LintError(f"unsupported platform for squawk {SQUAWK_VERSION}: {key[0]}/{key[1]}")
    asset, expected_sha = SQUAWK_RELEASES[key]

    cache_base = Path(
        os.environ.get("RUNNER_TEMP")
        or os.environ.get("XDG_CACHE_HOME")
        or (Path.home() / ".cache")
    )
    cached = cache_base / "squawk" / SQUAWK_VERSION / asset
    if cached.is_file() and _sha256_file(cached) == expected_sha:
        return str(cached)

    cached.parent.mkdir(parents=True, exist_ok=True)
    url = f"https://github.com/sbdchd/squawk/releases/download/v{SQUAWK_VERSION}/{asset}"
    fd, tmp_name = tempfile.mkstemp(prefix=f"{asset}.", dir=str(cached.parent))
    os.close(fd)
    tmp_path = Path(tmp_name)
    try:
        dl = subprocess.run(
            [
                "curl", "-fsSL", "--proto", "=https", "--tlsv1.2",
                "--connect-timeout", "15", "--max-time", "60",
                "-o", str(tmp_path), url,
            ],
            capture_output=True, text=True, timeout=DOWNLOAD_TIMEOUT_SECONDS,
        )
        if dl.returncode != 0:
            raise LintError(f"failed to download squawk {SQUAWK_VERSION}: {dl.stderr.strip()}")
        actual_sha = _sha256_file(tmp_path)
        if actual_sha != expected_sha:
            raise LintError(f"squawk {asset} SHA-256 mismatch: expected {expected_sha}, got {actual_sha}")
        os.chmod(tmp_path, 0o755)
        os.replace(tmp_path, cached)
    except subprocess.TimeoutExpired as exc:
        tmp_path.unlink(missing_ok=True)
        raise LintError(f"downloading squawk {SQUAWK_VERSION} timed out") from exc
    except OSError as exc:
        tmp_path.unlink(missing_ok=True)
        raise LintError(f"failed to install squawk {SQUAWK_VERSION}: {exc}") from exc
    except BaseException:
        tmp_path.unlink(missing_ok=True)
        raise
    return str(cached)


def run_squawk(changed_migrations, root):
    if not changed_migrations:
        return []
    config = root / ".squawk.toml"
    if not config.is_file():
        config = REPO_ROOT / ".squawk.toml"
    if not config.is_file():
        raise LintError("missing .squawk.toml configuration")

    squawk_bin = resolve_squawk()
    abs_files = [str(root / rel) for rel in changed_migrations]
    try:
        result = subprocess.run(
            [squawk_bin, "-c", str(config), "--reporter", "json", *abs_files],
            capture_output=True, text=True, timeout=SQUAWK_TIMEOUT_SECONDS,
        )
    except subprocess.TimeoutExpired as exc:
        raise LintError(f"squawk timed out after {SQUAWK_TIMEOUT_SECONDS}s") from exc
    except OSError as exc:
        raise LintError(f"failed to execute squawk: {exc}") from exc

    raw = result.stdout.strip()
    if not raw:
        if result.returncode != 0:
            raise LintError(f"squawk failed: {result.stderr.strip()}")
        return []

    try:
        findings = json.loads(raw)
    except ValueError as exc:
        raise LintError(f"invalid squawk JSON output: {exc}") from exc

    problems = []
    root_prefix = str(root.resolve()) + os.sep
    for item in findings:
        file_path = item.get("file", "")
        if file_path.startswith(root_prefix):
            file_path = file_path[len(root_prefix):]
        line = item.get("line", 0)
        rule = item.get("rule_name", "squawk")
        msg = item.get("message", "").strip()
        help_text = (item.get("help") or "").strip()
        suffix = f" ({help_text})" if help_text else ""
        problems.append((rule, file_path, f"line {line}: {msg}{suffix}"))
    return problems


def discover_changed_in_working_tree(root, base_commit):
    blobs = base_tree_blobs(root, base_commit)
    changed_migrations = []
    changed_sql = set()

    mig_dir = root / "migrations"
    if mig_dir.is_dir() and not mig_dir.is_symlink():
        for path in sorted(mig_dir.glob("*.sql")):
            if not path.is_file() or path.is_symlink():
                continue
            rel = f"migrations/{path.name}"
            if not MIGRATION_PATH.fullmatch(rel):
                continue
            if blobs.get(rel) != git_blob_sha1(path.read_bytes()):
                changed_migrations.append(rel)

    diff = _git(root, "diff", "--no-renames", "--name-only", "--diff-filter=AMD", "-z", base_commit, "--", "*.sql")
    candidates = set()
    if diff.returncode == 0:
        candidates.update(p for p in diff.stdout.decode("utf-8", "surrogateescape").split("\0") if p)
    untracked = _git(root, "ls-files", "--others", "--exclude-standard", "-z", "--", "*.sql")
    if untracked.returncode == 0:
        candidates.update(p for p in untracked.stdout.decode("utf-8", "surrogateescape").split("\0") if p)
    for rel in sorted(candidates):
        if not is_watched_non_migration_sql(rel):
            continue
        path = root / rel
        if not path.is_file():
            if rel in blobs:
                changed_sql.add(rel)
            continue
        if not path.is_symlink() and blobs.get(rel) != git_blob_sha1(path.read_bytes()):
            changed_sql.add(rel)

    for rel in blobs:
        if is_watched_non_migration_sql(rel) and not (root / rel).is_file():
            changed_sql.add(rel)

    return changed_migrations, sorted(changed_sql)


def check_working_tree(root, base_commit):
    changed_migrations, changed_sql = discover_changed_in_working_tree(root, base_commit)
    if not changed_migrations and not changed_sql:
        return []
    problems = []
    problems.extend(run_squawk(changed_migrations, root))
    problems.extend(check_large_table_indexes(changed_migrations, root))
    problems.extend(check_unapplied_sql_files(changed_sql, changed_migrations, root, root, base_commit))
    return problems


def _materialize_tree_files(git_root, tree, rel_paths, dest):
    for rel in rel_paths:
        res = _git(git_root, "cat-file", "blob", f"{tree}:{rel}")
        if res.returncode != 0:
            continue
        target = dest / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(res.stdout)


def check_staged(git_root, *, tree=None):
    """Check only staged new/changed migrations and schema SQL files against HEAD."""
    if not tree:
        wt = _git(git_root, "write-tree")
        if wt.returncode != 0:
            raise LintError(f"git write-tree failed: {wt.stderr.decode('utf-8', 'replace').strip()}")
        tree = wt.stdout.decode("utf-8", "replace").strip()

    head_res = _git(git_root, "rev-parse", "--verify", "--quiet", "HEAD^{commit}")
    base_commit = head_res.stdout.decode("utf-8", "replace").strip() if head_res.returncode == 0 else None
    diff_base = base_commit or _git(git_root, "hash-object", "-t", "tree", "/dev/null").stdout.decode().strip()

    diff = _git(git_root, "diff-tree", "-r", "--no-renames", "--name-only", "--diff-filter=AMD", "-z", diff_base, tree)
    if diff.returncode != 0:
        raise LintError("cannot diff staged tree against HEAD")
    changed_paths = [p for p in diff.stdout.decode("utf-8", "surrogateescape").split("\0") if p]

    changed_migrations = sorted(p for p in changed_paths if MIGRATION_PATH.fullmatch(p))
    changed_sql = sorted(p for p in changed_paths if is_watched_non_migration_sql(p))
    if not changed_migrations and not changed_sql:
        return []

    with tempfile.TemporaryDirectory(prefix="nntune-sql-lint-") as tmp:
        stage = Path(tmp)
        tree_files = _git(git_root, "ls-tree", "-r", "--name-only", "-z", tree, "--", "migrations/", ".squawk.toml")
        to_copy = set(changed_migrations) | set(changed_sql)
        if tree_files.returncode == 0:
            for p in tree_files.stdout.decode("utf-8", "surrogateescape").split("\0"):
                if p:
                    to_copy.add(p)
        _materialize_tree_files(git_root, tree, sorted(to_copy), stage)
        existing_migrations = [rel for rel in changed_migrations if (stage / rel).is_file()]

        problems = []
        problems.extend(run_squawk(existing_migrations, stage))
        problems.extend(check_large_table_indexes(existing_migrations, stage))
        problems.extend(check_unapplied_sql_files(changed_sql, existing_migrations, stage, git_root, base_commit))
        if base_commit and existing_migrations:
            for msg in rollback_safe.check_files(git_root, base_commit, existing_migrations, file_root=stage):
                problems.append(("production-read-incompatible", msg.split(":", 1)[0], msg.split(":", 1)[1].strip()))
        return problems


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=REPO_ROOT)
    parser.add_argument("--base-ref", default="")
    parser.add_argument("--staged", action="store_true")
    parser.add_argument("--tree", default="")
    parser.add_argument("files", nargs="*")
    args = parser.parse_args(argv)
    root = args.root.resolve()
    try:
        if args.staged:
            problems = check_staged(root, tree=args.tree or None)
        elif args.files:
            rels = [
                Path(f).resolve().relative_to(root).as_posix() if Path(f).is_absolute() else PurePosixPath(f).as_posix()
                for f in args.files
            ]
            problems = run_squawk(rels, root) + check_large_table_indexes(rels, root)
        else:
            ref = args.base_ref or "HEAD"
            rev = _git(root, "rev-parse", "--verify", f"{ref}^{{commit}}")
            if rev.returncode != 0:
                raise LintError(f"cannot resolve baseline ref {ref!r}")
            problems = check_working_tree(root, rev.stdout.decode("utf-8", "replace").strip())
    except (LintError, OSError) as exc:
        print(f"migration-sql-lint: {exc}", file=sys.stderr)
        return 1

    if problems:
        for rule, path, message in problems:
            print(f"migration-sql-lint: {rule}: {path}: {message}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
