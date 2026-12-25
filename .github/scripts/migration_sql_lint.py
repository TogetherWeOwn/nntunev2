#!/usr/bin/env python3
"""Lint new and changed SQL migrations and non-migration schema SQL files.

Runs pinned squawk (.squawk.toml) plus repo-specific checks:
1. Changed or deleted schema SQL files whose final definitions are not produced by migrations.
2. Non-concurrent CREATE INDEX / DROP INDEX on existing tables (with prebuilt/predropped acks).
3. Volatile defaults (including nested calls), SERIAL/IDENTITY, and stored generated columns on large tables.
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
DOLLAR_TAG_RE = re.compile(r"\$(?:[A-Za-z_][A-Za-z0-9_]*)?\$")

CREATE_TABLE_RE = re.compile(
    rf"\bCREATE\s+(?:UNLOGGED\s+|TEMP(?:ORARY)?\s+)?TABLE\s+(IF\s+NOT\s+EXISTS\s+)?({QUALIFIED})(?=\s|\(|$)",
    re.I,
)
CREATE_VIEW_PREFIX_RE = re.compile(
    rf"^\s*CREATE\s+(OR\s+REPLACE\s+)?(?:(?:TEMP|TEMPORARY)\s+)?(MATERIALIZED\s+VIEW|VIEW)\s+"
    rf"(IF\s+NOT\s+EXISTS\s+)?({QUALIFIED})",
    re.I,
)
CREATE_FUNC_PREFIX_RE = re.compile(
    rf"^\s*CREATE\s+(OR\s+REPLACE\s+)?(FUNCTION|PROCEDURE)\s+({QUALIFIED})\s*\(",
    re.I,
)
CREATE_INDEX_PREFIX_RE = re.compile(
    rf"\bCREATE\s+(UNIQUE\s+)?INDEX\s+(CONCURRENTLY\s+)?(IF\s+NOT\s+EXISTS\s+)?"
    rf"(?:(?!ON\b)({IDENT})\s+)?ON\s+(?:ONLY\s+)?({QUALIFIED})"
    rf"(?:\s+USING\s+({IDENT}))?\s*\(",
    re.I,
)
CREATE_INDEX_RE = re.compile(
    rf"\bCREATE\s+(?:UNIQUE\s+)?INDEX\s+(CONCURRENTLY\s+)?(IF\s+NOT\s+EXISTS\s+)?"
    rf"(?:(?!ON\b)({IDENT})\s+)?ON\s+(?:ONLY\s+)?({QUALIFIED})(?=\s|\(|$)",
    re.I,
)
DROP_INDEX_RE = re.compile(
    rf"\bDROP\s+INDEX\s+(CONCURRENTLY\s+)?(IF\s+EXISTS\s+)?({QUALIFIED}(?:\s*,\s*{QUALIFIED})*)",
    re.I,
)
ALTER_INDEX_RENAME_RE = re.compile(
    rf"\bALTER\s+INDEX\s+(?:IF\s+EXISTS\s+)?({QUALIFIED})\s+RENAME\s+TO\s+({IDENT})\b",
    re.I,
)
CONCURRENT_DDL_RE = re.compile(
    r"\b(?:CREATE\s+(?:UNIQUE\s+)?INDEX|DROP\s+INDEX|REINDEX\s+(?:INDEX|TABLE|SCHEMA|DATABASE|SYSTEM))\s+CONCURRENTLY\b",
    re.I,
)
PREBUILT_INDEX_ACK = re.compile(r"--\s*concurrent-index-prebuilt:\s*([A-Za-z0-9_\"$.]+)", re.I)
PREDROPPED_INDEX_ACK = re.compile(r"--\s*concurrent-index-predropped:\s*([A-Za-z0-9_\"$.]+)", re.I)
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
ALTER_VIEW_OPTS_RE = re.compile(
    rf"^\s*ALTER\s+(MATERIALIZED\s+VIEW|VIEW)\s+(?:IF\s+EXISTS\s+)?({QUALIFIED})\s+(SET|RESET)\s*\(",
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
    rf"^\s*ADD\s+(?:COLUMN\s+)?(IF\s+NOT\s+EXISTS\s+)?(?!(?:CONSTRAINT|PRIMARY|UNIQUE|FOREIGN|CHECK|EXCLUDE)\b)({IDENT})\s+(.*)",
    re.I | re.S,
)
DROP_COLUMN_CLAUSE_RE = re.compile(
    rf"^\s*DROP\s+(?:COLUMN\s+)?(?:IF\s+EXISTS\s+)?(?!(?:CONSTRAINT)\b)({IDENT})\b",
    re.I,
)
ALTER_COLUMN_CLAUSE_RE = re.compile(
    rf"^\s*ALTER\s+(?:COLUMN\s+)?({IDENT})\s+(.*)",
    re.I | re.S,
)
RENAME_COLUMN_CLAUSE_RE = re.compile(
    rf"^\s*RENAME\s+(?:COLUMN\s+)?({IDENT})\s+TO\s+({IDENT})\b",
    re.I,
)
ADD_CONSTRAINT_CLAUSE_RE = re.compile(
    r"^\s*ADD\s+(?:CONSTRAINT\s+(" + IDENT + r")\s+)?(PRIMARY\s+KEY|UNIQUE|CHECK|FOREIGN\s+KEY)\b(.*)",
    re.I | re.S,
)
DROP_CONSTRAINT_CLAUSE_RE = re.compile(
    rf"^\s*DROP\s+CONSTRAINT\s+(?:IF\s+EXISTS\s+)?({IDENT})\b",
    re.I,
)
VALIDATE_CONSTRAINT_CLAUSE_RE = re.compile(
    rf"^\s*VALIDATE\s+CONSTRAINT\s+({IDENT})\b",
    re.I,
)
VOLATILE_FUNC_RE = re.compile(
    r"\b(?:pg_catalog\s*\.\s*)?"
    r"(?:gen_random_uuid|uuidv[47]|uuid_generate_v[14](?:mc)?|random|clock_timestamp|timeofday|nextval|setval|txid_current|pg_current_xact_id)\s*\(",
    re.I,
)
IDENTITY_RE = re.compile(r"\bGENERATED\s+(ALWAYS|BY\s+DEFAULT)\s+AS\s+IDENTITY\b", re.I)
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
COL_CONSTRAINT_BOUNDARY_RE = re.compile(
    r"\b(?:CONSTRAINT|NOT\s+NULL|NULL|DEFAULT|CHECK|PRIMARY\s+KEY|UNIQUE|REFERENCES|GENERATED\s+(?:ALWAYS|BY\s+DEFAULT))\b",
    re.I,
)


class LintError(RuntimeError):
    pass


class ViewSpec(NamedTuple):
    kind: str
    schema: str
    name: str
    col_list: str
    options: tuple
    query_norm: str


class FunctionSpec(NamedTuple):
    kind: str
    schema: str
    name: str
    args_norm: str
    returns_norm: str
    attrs_norm: tuple
    body_norm: str


class ColumnSpec(NamedTuple):
    name: str
    data_type: str
    not_null: bool
    default_expr: str
    generated_expr: str


class ConstraintSpec(NamedTuple):
    kind: str
    name: str
    expr: str

    def semantic_key(self):
        return (self.kind, self.expr)


class TableSpec:
    def __init__(self, schema, name, columns=None, constraints=None):
        self.schema = schema
        self.name = name
        self.columns = dict(columns or {})
        self.constraints = list(constraints or [])

    def copy(self):
        return TableSpec(self.schema, self.name, dict(self.columns), list(self.constraints))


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

    def effective_name(self):
        if self.name:
            return self.name
        cols = re.findall(r"[a-z_][a-z0-9_]*", self.key_expr)
        col_part = "_".join(cols) if cols else "expr"
        return f"{self.table}_{col_part}_idx"[:63]

    def label(self):
        prefix = "UNIQUE " if self.unique else ""
        named = f"{self.name} " if self.name else ""
        qual = f"{self.schema}.{self.table}" if self.schema else self.table
        return f"{prefix}INDEX {named}ON {qual} ({self.key_expr})"


class IndexEntry(NamedTuple):
    spec: IndexSpec
    eff_name: str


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


def strip_string_literals_for_scan(sql):
    """Replace single-quoted and dollar-quoted literals with empty quotes for call scanning."""
    out = []
    i = 0
    n = len(sql)
    while i < n:
        ch = sql[i]
        if ch == "'":
            out.append("''")
            i += 1
            while i < n:
                if sql[i] == "'":
                    if i + 1 < n and sql[i + 1] == "'":
                        i += 2
                        continue
                    i += 1
                    break
                i += 1
        elif ch == '"':
            out.append(ch)
            i += 1
            while i < n:
                out.append(sql[i])
                if sql[i] == '"':
                    if i + 1 < n and sql[i + 1] == '"':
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
                    out.append("''")
                    break
                out.append("''")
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
    """Canonicalize SQL expression while preserving literal and quoted-identifier contents."""
    cleaned = strip_sql_comments(expr).strip().rstrip(";").strip()
    norm = normalize_sql(cleaned, lowercase_outside=True)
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
        elif ch == "$":
            tag_match = DOLLAR_TAG_RE.match(norm, i)
            if tag_match:
                tag = tag_match.group(0)
                end = norm.find(tag, i + len(tag))
                if end == -1:
                    out.append(norm[i:])
                    break
                out.append(norm[i : end + len(tag)])
                i = end + len(tag)
            else:
                out.append(ch)
                i += 1
        elif ch == " " and i + 1 < n and norm[i + 1] in (",", ")"):
            i += 1
        elif ch == " " and out and out[-1] == "(":
            i += 1
        else:
            out.append(ch)
            i += 1
    return "".join(out).strip()


def strip_outer_parens(expr):
    s = expr.strip()
    while s.startswith("(") and s.endswith(")"):
        inner, end_pos = extract_balanced_parens(s, 0)
        if end_pos == len(s):
            s = inner.strip()
        else:
            break
    return s


def normalize_pg_type(raw_type):
    """Canonicalize PostgreSQL built-in type aliases while preserving quoted tokens and COLLATE."""
    t = normalize_expr(raw_type)
    t = re.sub(r"\bpg_catalog\s*\.\s*", "", t)
    replacements = [
        (r"\btimestamptz\b", "timestamp with time zone"),
        (r"\btimetz\b", "time with time zone"),
        (r"\bint8\b", "bigint"),
        (r"\bint4\b", "integer"),
        (r"\bint2\b", "smallint"),
        (r"\bint\b", "integer"),
        (r"\bbool\b", "boolean"),
        (r"\bfloat8\b", "double precision"),
        (r"\bfloat4\b", "real"),
        (r"\bvarchar\b", "character varying"),
        (r"\bdecimal\b", "numeric"),
        (r"\bserial8\b", "bigserial"),
        (r"\bserial4\b", "serial"),
        (r"\bserial2\b", "smallserial"),
    ]
    for pat, repl in replacements:
        t = re.sub(pat, repl, t)
    return normalize_expr(t)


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


def _top_level_keyword_positions(text, pattern):
    """Return matches of pattern occurring at paren-depth 0 outside quotes."""
    matches = []
    depth = 0
    i = 0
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
                    break
                i = end + len(tag)
            else:
                i += 1
        elif ch == "(":
            depth += 1
            i += 1
        elif ch == ")":
            depth = max(0, depth - 1)
            i += 1
        else:
            if depth == 0 and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")):
                m = pattern.match(text, i)
                if m:
                    matches.append(m)
                    i = m.end()
                    continue
            i += 1
    return matches


def _column_constraint_positions(col_rest):
    """Top-level column constraint boundaries, ignoring SET NULL/SET DEFAULT/IS [NOT] NULL/DEFAULT NULL."""
    raw = _top_level_keyword_positions(col_rest, COL_CONSTRAINT_BOUNDARY_RE)
    filtered = []
    for m in raw:
        kw = " ".join(m.group(0).upper().split())
        prefix = col_rest[: m.start()].rstrip().upper()
        if kw in ("NULL", "NOT NULL") and (prefix.endswith(" SET") or prefix == "SET" or prefix.endswith(" IS") or prefix == "IS"):
            continue
        if kw == "NULL" and (prefix.endswith(" DEFAULT") or prefix == "DEFAULT"):
            continue
        if kw == "DEFAULT" and (prefix.endswith(" SET") or prefix == "SET"):
            continue
        filtered.append(m)
    return filtered


def extract_default_expr(col_rest):
    """Extract full top-level DEFAULT expression, preserving nested parens and commas."""
    positions = _column_constraint_positions(col_rest)
    for idx, match in enumerate(positions):
        if match.group(0).upper() == "DEFAULT":
            start = match.end()
            end = positions[idx + 1].start() if idx + 1 < len(positions) else len(col_rest)
            return col_rest[start:end].strip()
    return ""


def extract_generated_stored(col_rest):
    """Return canonical stored generated expression if GENERATED ALWAYS AS (...) STORED is present."""
    for m in re.finditer(r"\bGENERATED\s+ALWAYS\s+AS\s*\(", col_rest, re.I):
        inner, end_pos = extract_balanced_parens(col_rest, m.end() - 1)
        tail = col_rest[end_pos:].lstrip()
        if re.match(r"^STORED\b", tail, re.I):
            return normalize_expr(inner)
    return ""


def has_volatile_default_or_rewrite(col_rest):
    """Check whether an ADD COLUMN specification rewrites an existing large table under ACCESS EXCLUSIVE."""
    if SERIAL_TYPE_RE.match(col_rest):
        return True
    if IDENTITY_RE.search(col_rest):
        return True
    if extract_generated_stored(col_rest):
        return True
    default_expr = extract_default_expr(col_rest)
    if default_expr:
        unquoted = strip_string_literals_for_scan(default_expr)
        if VOLATILE_FUNC_RE.search(unquoted):
            return True
    return False


def _parse_view_options_str(inner):
    opts = []
    for part in split_top_level_commas(inner):
        if "=" in part:
            k, v = part.split("=", 1)
            opts.append((k.strip().strip('"').lower(), normalize_expr(v)))
        elif part.strip():
            opts.append((part.strip().strip('"').lower(), "true"))
    return tuple(sorted(opts))


def parse_create_view(stmt, default_schema="public"):
    match = CREATE_VIEW_PREFIX_RE.match(stmt)
    if not match:
        return None
    kind = " ".join(match.group(2).lower().split())
    if_not_exists = bool(match.group(3))
    schema, name = split_qualified(match.group(4))
    rest = stmt[match.end() :].lstrip()

    col_list = ""
    if rest.startswith("("):
        inner, end_p = extract_balanced_parens(rest, 0)
        col_list = normalize_expr(inner)
        rest = rest[end_p:].lstrip()

    options = ()
    with_m = re.match(r"^WITH\s*\(", rest, re.I)
    if with_m:
        inner, end_p = extract_balanced_parens(rest, with_m.end() - 1)
        options = _parse_view_options_str(inner)
        rest = rest[end_p:].lstrip()

    as_m = re.match(r"^AS\b", rest, re.I)
    if not as_m:
        return None
    query_norm = normalize_expr(rest[as_m.end() :])
    return ViewSpec(
        kind=kind,
        schema=schema or default_schema,
        name=name,
        col_list=col_list,
        options=options,
        query_norm=query_norm,
    ), if_not_exists


def parse_create_function(stmt, default_schema="public"):
    match = CREATE_FUNC_PREFIX_RE.match(stmt)
    if not match:
        return None
    kind = match.group(2).lower()
    schema, name = split_qualified(match.group(3))
    raw_args, pos = extract_balanced_parens(stmt, match.end() - 1)
    args_norm = ", ".join(normalize_pg_type(arg) for arg in split_top_level_commas(raw_args))
    tail = stmt[pos:].strip()

    body_norm = ""
    attrs_text = tail
    as_positions = _top_level_keyword_positions(tail, re.compile(r"\bAS\b", re.I))
    for as_m in as_positions:
        after_as = tail[as_m.end() :].lstrip()
        if after_as.startswith("$"):
            tag_m = DOLLAR_TAG_RE.match(after_as)
            if tag_m:
                tag = tag_m.group(0)
                end_tag = after_as.find(tag, len(tag))
                if end_tag != -1:
                    body_norm = normalize_expr(after_as[len(tag) : end_tag])
                    lead_ws = len(tail[as_m.end() :]) - len(after_as)
                    attrs_text = tail[: as_m.start()] + " " + tail[as_m.end() + lead_ws + end_tag + len(tag) :]
                    break
        elif after_as.startswith("'"):
            buf = []
            j = 1
            while j < len(after_as):
                if after_as[j] == "'":
                    if j + 1 < len(after_as) and after_as[j + 1] == "'":
                        buf.append("'")
                        j += 2
                        continue
                    j += 1
                    break
                buf.append(after_as[j])
                j += 1
            body_norm = normalize_expr("".join(buf))
            lead_ws = len(tail[as_m.end() :]) - len(after_as)
            attrs_text = tail[: as_m.start()] + " " + tail[as_m.end() + lead_ws + j :]
            break

    returns_norm = ""
    ret_m = re.search(
        r"\bRETURNS\s+(.*?)(?=\b(?:LANGUAGE|IMMUTABLE|STABLE|VOLATILE|STRICT|CALLED\s+ON\s+NULL\s+INPUT|"
        r"RETURNS\s+NULL\s+ON\s+NULL\s+INPUT|SECURITY|PARALLEL|SET|COST|ROWS|$))",
        attrs_text,
        re.I | re.S,
    )
    if ret_m:
        returns_norm = normalize_pg_type(ret_m.group(1))
        attrs_text = attrs_text[: ret_m.start()] + " " + attrs_text[ret_m.end() :]

    attrs = set()
    lang_m = re.search(r"\bLANGUAGE\s+([A-Za-z_][A-Za-z0-9_]*)", attrs_text, re.I)
    if lang_m:
        attrs.add(f"language:{lang_m.group(1).lower()}")
    for vol in ("immutable", "stable", "volatile"):
        if re.search(rf"\b{vol}\b", attrs_text, re.I):
            attrs.add(f"volatility:{vol}")
    if re.search(r"\b(?:STRICT|RETURNS\s+NULL\s+ON\s+NULL\s+INPUT)\b", attrs_text, re.I):
        attrs.add("strict:true")
    elif re.search(r"\bCALLED\s+ON\s+NULL\s+INPUT\b", attrs_text, re.I):
        attrs.add("strict:false")
    sec_m = re.search(r"\bSECURITY\s+(DEFINER|INVOKER)\b", attrs_text, re.I)
    if sec_m:
        attrs.add(f"security:{sec_m.group(1).lower()}")
    for sp_m in re.finditer(r"\bSET\s+search_path\s*(?:=|TO)\s*([^,;]+)", attrs_text, re.I):
        attrs.add(f"search_path:{normalize_expr(sp_m.group(1))}")

    return FunctionSpec(
        kind=kind,
        schema=schema or default_schema,
        name=name,
        args_norm=args_norm,
        returns_norm=returns_norm,
        attrs_norm=tuple(sorted(attrs)),
        body_norm=body_norm,
    )


def _parse_fk_expr(local_cols, ref_clause):
    m = re.match(rf"^\s*({QUALIFIED})(?:\s*\(([^)]+)\))?(.*)$", ref_clause.strip(), re.I | re.S)
    if not m:
        return normalize_expr(f"{local_cols} references {ref_clause}")
    ref_schema, ref_table = split_qualified(m.group(1))
    ref_cols = normalize_expr(m.group(2)) if m.group(2) else ""
    tail = m.group(3) or ""
    on_del = ""
    dm = re.search(r"\bON\s+DELETE\s+(CASCADE|RESTRICT|NO\s+ACTION|SET\s+NULL|SET\s+DEFAULT)\b", tail, re.I)
    if dm:
        on_del = " ".join(dm.group(1).lower().split())
    on_upd = ""
    um = re.search(r"\bON\s+UPDATE\s+(CASCADE|RESTRICT|NO\s+ACTION|SET\s+NULL|SET\s+DEFAULT)\b", tail, re.I)
    if um:
        on_upd = " ".join(um.group(1).lower().split())
    return f"{local_cols}->{ref_schema or 'public'}.{ref_table}({ref_cols})|del={on_del}|upd={on_upd}"


def _next_auto_name(base, used):
    if base not in used:
        used.add(base)
        return base
    idx = 1
    while f"{base}{idx}" in used:
        idx += 1
    chosen = f"{base}{idx}"
    used.add(chosen)
    return chosen


def parse_column_def(col_name, rest, table_name, used_constraint_names):
    positions = _column_constraint_positions(rest)
    type_end = positions[0].start() if positions else len(rest)
    data_type = normalize_pg_type(rest[:type_end])
    not_null = False
    default_expr = ""
    generated_expr = ""
    constraints = []
    pending_name = ""

    for i, m in enumerate(positions):
        kw = " ".join(m.group(0).upper().split())
        seg_start = m.end()
        seg_end = positions[i + 1].start() if i + 1 < len(positions) else len(rest)
        seg = rest[seg_start:seg_end].strip()

        if kw == "CONSTRAINT":
            nm = re.match(rf"^({IDENT})\b", seg)
            if nm:
                pending_name = bare_name(nm.group(1))
        elif kw == "NOT NULL":
            not_null = True
            pending_name = ""
        elif kw == "NULL":
            not_null = False
            pending_name = ""
        elif kw == "DEFAULT":
            default_expr = normalize_expr(seg)
            pending_name = ""
        elif kw.startswith("GENERATED "):
            full_gen = kw + " " + seg
            stored = extract_generated_stored(full_gen)
            ident_m = IDENTITY_RE.search(full_gen)
            if stored:
                generated_expr = f"stored:{stored}"
            elif ident_m:
                generated_expr = f"identity:{' '.join(ident_m.group(1).lower().split())}"
            pending_name = ""
        elif kw == "PRIMARY KEY":
            not_null = True
            cname = pending_name or _next_auto_name(f"{table_name}_pkey", used_constraint_names)
            used_constraint_names.add(cname)
            constraints.append(ConstraintSpec("primary key", cname, col_name))
            pending_name = ""
        elif kw == "UNIQUE":
            cname = pending_name or _next_auto_name(f"{table_name}_{col_name}_key", used_constraint_names)
            used_constraint_names.add(cname)
            constraints.append(ConstraintSpec("unique", cname, col_name))
            pending_name = ""
        elif kw == "CHECK":
            open_p = seg.find("(")
            if open_p != -1:
                inner, _ = extract_balanced_parens(seg, open_p)
                expr = strip_outer_parens(normalize_expr(inner))
                cname = pending_name or _next_auto_name(f"{table_name}_{col_name}_check", used_constraint_names)
                used_constraint_names.add(cname)
                constraints.append(ConstraintSpec("check", cname, expr))
            pending_name = ""
        elif kw == "REFERENCES":
            cname = pending_name or _next_auto_name(f"{table_name}_{col_name}_fkey", used_constraint_names)
            used_constraint_names.add(cname)
            constraints.append(ConstraintSpec("foreign key", cname, _parse_fk_expr(col_name, seg)))
            pending_name = ""

    return ColumnSpec(col_name, data_type, not_null, default_expr, generated_expr), constraints


def parse_table_constraint(entry, table_name, used_constraint_names):
    text = entry.strip()
    cname = ""
    cm = re.match(rf"^CONSTRAINT\s+({IDENT})\s+(.*)$", text, re.I | re.S)
    if cm:
        cname = bare_name(cm.group(1))
        text = cm.group(2).strip()

    pk_m = re.match(r"^PRIMARY\s+KEY\s*\(", text, re.I)
    if pk_m:
        inner, _ = extract_balanced_parens(text, pk_m.end() - 1)
        cols = normalize_expr(inner)
        name = cname or _next_auto_name(f"{table_name}_pkey", used_constraint_names)
        used_constraint_names.add(name)
        return ConstraintSpec("primary key", name, cols)

    uq_m = re.match(r"^UNIQUE\s*\(", text, re.I)
    if uq_m:
        inner, _ = extract_balanced_parens(text, uq_m.end() - 1)
        cols = normalize_expr(inner)
        col_tokens = re.findall(r"[a-z_][a-z0-9_]*", cols)
        name = cname or _next_auto_name(f"{table_name}_{'_'.join(col_tokens)}_key", used_constraint_names)
        used_constraint_names.add(name)
        return ConstraintSpec("unique", name, cols)

    chk_m = re.match(r"^CHECK\s*\(", text, re.I)
    if chk_m:
        inner, _ = extract_balanced_parens(text, chk_m.end() - 1)
        expr = strip_outer_parens(normalize_expr(inner))
        name = cname or _next_auto_name(f"{table_name}_check", used_constraint_names)
        used_constraint_names.add(name)
        return ConstraintSpec("check", name, expr)

    fk_m = re.match(r"^FOREIGN\s+KEY\s*\(", text, re.I)
    if fk_m:
        inner, end_p = extract_balanced_parens(text, fk_m.end() - 1)
        cols = normalize_expr(inner)
        rest = text[end_p:].lstrip()
        ref_m = re.match(r"^REFERENCES\s+(.*)$", rest, re.I | re.S)
        if ref_m:
            col_tokens = re.findall(r"[a-z_][a-z0-9_]*", cols)
            name = cname or _next_auto_name(f"{table_name}_{'_'.join(col_tokens)}_fkey", used_constraint_names)
            used_constraint_names.add(name)
            return ConstraintSpec("foreign key", name, _parse_fk_expr(cols, ref_m.group(1)))
    return None


def parse_create_table(stmt, default_schema="public"):
    match = CREATE_TABLE_RE.search(stmt)
    if not match:
        return None
    if_not_exists = bool(match.group(1))
    schema, name = split_qualified(match.group(2))
    open_idx = stmt.find("(", match.end())
    if open_idx == -1:
        return TableSpec(schema or default_schema, name), if_not_exists
    inner, _ = extract_balanced_parens(stmt, open_idx)
    columns = {}
    constraints = []
    used_names = set()
    for entry in split_top_level_commas(inner):
        if re.match(r"^\s*(?:CONSTRAINT|PRIMARY\s+KEY|UNIQUE|FOREIGN\s+KEY|CHECK|EXCLUDE)\b", entry, re.I):
            con = parse_table_constraint(entry, name, used_names)
            if con is not None:
                constraints.append(con)
            continue
        col_m = re.match(rf"^\s*({IDENT})\s+(.*)$", entry, re.S)
        if col_m:
            col_name = bare_name(col_m.group(1))
            col_spec, col_cons = parse_column_def(col_name, col_m.group(2), name, used_names)
            columns[col_name] = col_spec
            constraints.extend(col_cons)
    for con in constraints:
        if con.kind == "primary key":
            for pk_col in [c.strip().strip('"').lower() for c in con.expr.split(",")]:
                if pk_col in columns and not columns[pk_col].not_null:
                    c = columns[pk_col]
                    columns[pk_col] = ColumnSpec(c.name, c.data_type, True, c.default_expr, c.generated_expr)
    return TableSpec(schema or default_schema, name, columns, constraints), if_not_exists


def parse_create_index(stmt, default_schema="public"):
    match = CREATE_INDEX_PREFIX_RE.search(stmt)
    if not match:
        return None
    unique = bool(match.group(1))
    if_not_exists = bool(match.group(3))
    idx_name = bare_name(match.group(4)) if match.group(4) else ""
    schema, table = split_qualified(match.group(5))
    method = bare_name(match.group(6)) if match.group(6) else "btree"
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
    spec = IndexSpec(
        unique=unique,
        name=idx_name,
        schema=schema or default_schema,
        table=table,
        method=method,
        key_expr=key_expr,
        include_expr=include_expr,
        where_expr=where_expr,
    )
    return spec, if_not_exists


def extract_file_specs(sql):
    """Extract canonical views, functions, tables, indexes, and ACLs from a SQL file."""
    views = {}
    functions = {}
    tables = {}
    other_objects = {}
    indexes = []
    acl_statements = []
    all_normalized = []
    default_schema = "public"

    for stmt in split_top_level_statements(sql):
        norm = normalize_sql(stmt)
        all_normalized.append(norm)

        sp_m = SEARCH_PATH_RE.search(stmt)
        if sp_m:
            schemas = [p.strip().strip('"').lower() for p in sp_m.group(1).split(",") if p.strip()]
            if schemas:
                default_schema = schemas[0]
            continue

        parsed_idx = parse_create_index(stmt, default_schema)
        if parsed_idx is not None:
            spec, _ = parsed_idx
            indexes.append(IndexEntry(spec, spec.effective_name()))
            continue

        parsed_view = parse_create_view(stmt, default_schema)
        if parsed_view is not None:
            vspec, _ = parsed_view
            views[(vspec.kind, vspec.schema, vspec.name)] = vspec
            continue

        parsed_fn = parse_create_function(stmt, default_schema)
        if parsed_fn is not None:
            functions[(parsed_fn.kind, parsed_fn.schema, parsed_fn.name)] = parsed_fn
            continue

        parsed_tbl = parse_create_table(stmt, default_schema)
        if parsed_tbl is not None:
            tspec, _ = parsed_tbl
            tables[(tspec.schema, tspec.name)] = tspec
            continue

        create_match = DDL_CREATE_OBJECT_RE.search(stmt)
        if create_match:
            kind = " ".join(create_match.group(1).lower().split())
            schema, name = split_qualified(create_match.group(2))
            other_objects[(kind, schema or default_schema, name)] = normalize_expr(stmt)
            continue

        alter_match = ALTER_OBJECT_RE.search(stmt)
        if alter_match:
            kind = " ".join(alter_match.group(1).lower().split())
            schema, name = split_qualified(alter_match.group(2))
            other_objects[(kind, schema or default_schema, name)] = normalize_expr(stmt)
            continue

        if ACL_STMT_RE.search(stmt) or DO_BLOCK_RE.search(stmt):
            acl_statements.append(norm)

    return {
        "views": views,
        "functions": functions,
        "tables": tables,
        "other_objects": other_objects,
        "indexes": indexes,
        "acl_statements": acl_statements,
        "all_normalized": all_normalized,
    }


def extract_ddl_objects(sql):
    """Compatibility helper mapping (kind, bare_name) -> normalized SQL texts."""
    specs = extract_file_specs(sql)
    out = {}
    for (kind, _s, name), vspec in specs["views"].items():
        out.setdefault((kind, name), []).append(vspec.query_norm)
    for (kind, _s, name), fspec in specs["functions"].items():
        out.setdefault((kind, name), []).append(fspec.body_norm)
    for (_s, name), tspec in specs["tables"].items():
        out.setdefault(("table", name), []).append(repr(sorted(tspec.columns.items())))
    for (kind, _s, name), body in specs["other_objects"].items():
        out.setdefault((kind, name), []).append(body)
    for entry in specs["indexes"]:
        key = ("index", entry.spec.name) if entry.spec.name else ("table", entry.spec.table)
        out.setdefault(key, []).append(entry.spec.label())
    return out


class SchemaState:
    """Mutable schema state folded across migrations in numeric order."""

    def __init__(self, initial_specs, prior_tables=None, prior_indexes=None):
        self.views = dict(initial_specs["views"])
        self.functions = dict(initial_specs["functions"])
        self.tables = {k: v.copy() for k, v in initial_specs["tables"].items()}
        self.other_objects = dict(initial_specs["other_objects"])
        self.indexes = list(initial_specs["indexes"])
        self.prior_tables = set(prior_tables or set())
        self.prior_indexes = set(prior_indexes or set())
        self.acl_verbs = set()
        self.noop_notes = []


def _apply_statement_to_state(stmt, state, default_schema_ref):
    sp_m = SEARCH_PATH_RE.search(stmt)
    if sp_m:
        schemas = [p.strip().strip('"').lower() for p in sp_m.group(1).split(",") if p.strip()]
        if schemas:
            default_schema_ref[0] = schemas[0]
        return
    default_schema = default_schema_ref[0]

    parsed_idx = parse_create_index(stmt, default_schema)
    if parsed_idx is not None:
        spec, if_not_exists = parsed_idx
        eff_name = spec.effective_name()
        existing = any(
            e.spec.schema == spec.schema and e.eff_name == eff_name for e in state.indexes
        ) or ((spec.schema, eff_name) in state.prior_indexes)
        if existing:
            if if_not_exists:
                state.noop_notes.append(
                    f"CREATE INDEX IF NOT EXISTS {eff_name} is a no-op because that index already exists"
                )
            return
        state.indexes.append(IndexEntry(spec, eff_name))
        return

    drop_idx = DROP_INDEX_RE.search(stmt)
    if drop_idx:
        for raw_name in drop_idx.group(3).split(","):
            schema, name = split_qualified(raw_name.strip())
            eff_schema = schema or default_schema
            state.indexes = [
                e for e in state.indexes if not (e.spec.schema == eff_schema and e.eff_name == name)
            ]
            state.prior_indexes.discard((eff_schema, name))
        return

    ren_idx = ALTER_INDEX_RENAME_RE.search(stmt)
    if ren_idx:
        schema, old_name = split_qualified(ren_idx.group(1))
        new_name = bare_name(ren_idx.group(2))
        eff_schema = schema or default_schema
        updated = []
        for e in state.indexes:
            if e.spec.schema == eff_schema and e.eff_name == old_name:
                updated.append(IndexEntry(e.spec._replace(name=new_name), new_name))
            else:
                updated.append(e)
        state.indexes = updated
        if (eff_schema, old_name) in state.prior_indexes:
            state.prior_indexes.discard((eff_schema, old_name))
            state.prior_indexes.add((eff_schema, new_name))
        return

    parsed_view = parse_create_view(stmt, default_schema)
    if parsed_view is not None:
        vspec, if_not_exists = parsed_view
        key = (vspec.kind, vspec.schema, vspec.name)
        if if_not_exists and key in state.views:
            state.noop_notes.append(f"CREATE {vspec.kind.upper()} IF NOT EXISTS {vspec.schema}.{vspec.name} is a no-op")
            return
        state.views[key] = vspec
        return

    alter_view = ALTER_VIEW_OPTS_RE.match(stmt)
    if alter_view:
        kind = " ".join(alter_view.group(1).lower().split())
        schema, name = split_qualified(alter_view.group(2))
        action = alter_view.group(3).upper()
        key = (kind, schema or default_schema, name)
        if key in state.views:
            inner, _ = extract_balanced_parens(stmt, alter_view.end() - 1)
            cur = dict(state.views[key].options)
            if action == "SET":
                for k, v in _parse_view_options_str(inner):
                    cur[k] = v
            else:
                for part in split_top_level_commas(inner):
                    cur.pop(part.strip().strip('"').lower(), None)
            state.views[key] = state.views[key]._replace(options=tuple(sorted(cur.items())))
        return

    parsed_fn = parse_create_function(stmt, default_schema)
    if parsed_fn is not None:
        state.functions[(parsed_fn.kind, parsed_fn.schema, parsed_fn.name)] = parsed_fn
        return

    parsed_tbl = parse_create_table(stmt, default_schema)
    if parsed_tbl is not None:
        tspec, if_not_exists = parsed_tbl
        key = (tspec.schema, tspec.name)
        if key in state.tables or key in state.prior_tables:
            if if_not_exists:
                state.noop_notes.append(
                    f"CREATE TABLE IF NOT EXISTS {tspec.schema}.{tspec.name} is a no-op because that table already exists"
                )
            return
        state.tables[key] = tspec
        return

    alter_tbl = ALTER_TABLE_STMT_RE.search(stmt)
    if alter_tbl:
        schema, tname = split_qualified(alter_tbl.group(1))
        key = (schema or default_schema, tname)
        tspec = state.tables.get(key)
        if tspec is None:
            tspec = TableSpec(key[0], key[1])
            state.tables[key] = tspec
        used_names = {c.name for c in tspec.constraints}
        for clause in split_top_level_commas(alter_tbl.group(2)):
            add_col = ADD_COLUMN_CLAUSE_RE.match(clause)
            if add_col:
                if_not_exists = bool(add_col.group(1))
                col_name = bare_name(add_col.group(2))
                if col_name in tspec.columns:
                    if if_not_exists:
                        state.noop_notes.append(
                            f"ADD COLUMN IF NOT EXISTS {tname}.{col_name} is a no-op because that column already exists"
                        )
                    continue
                col_spec, col_cons = parse_column_def(col_name, add_col.group(3), tname, used_names)
                tspec.columns[col_name] = col_spec
                tspec.constraints.extend(col_cons)
                continue

            drop_col = DROP_COLUMN_CLAUSE_RE.match(clause)
            if drop_col:
                col_name = bare_name(drop_col.group(1))
                tspec.columns.pop(col_name, None)
                tspec.constraints = [
                    c for c in tspec.constraints if not re.search(rf"\b{re.escape(col_name)}\b", c.expr)
                ]
                continue

            ren_col = RENAME_COLUMN_CLAUSE_RE.match(clause)
            if ren_col:
                old_c, new_c = bare_name(ren_col.group(1)), bare_name(ren_col.group(2))
                if old_c in tspec.columns:
                    c = tspec.columns.pop(old_c)
                    tspec.columns[new_c] = c._replace(name=new_c)
                continue

            alt_col = ALTER_COLUMN_CLAUSE_RE.match(clause)
            if alt_col:
                col_name = bare_name(alt_col.group(1))
                action = alt_col.group(2).strip()
                if col_name in tspec.columns:
                    cur = tspec.columns[col_name]
                    type_m = re.match(r"^(?:SET\s+DATA\s+)?TYPE\s+(.*?)(?:\s+USING\b.*)?$", action, re.I | re.S)
                    set_def_m = re.match(r"^SET\s+DEFAULT\s+(.*)$", action, re.I | re.S)
                    if type_m:
                        tspec.columns[col_name] = cur._replace(data_type=normalize_pg_type(type_m.group(1)))
                    elif set_def_m:
                        tspec.columns[col_name] = cur._replace(default_expr=normalize_expr(set_def_m.group(1)))
                    elif re.match(r"^DROP\s+DEFAULT\b", action, re.I):
                        tspec.columns[col_name] = cur._replace(default_expr="")
                    elif re.match(r"^SET\s+NOT\s+NULL\b", action, re.I):
                        tspec.columns[col_name] = cur._replace(not_null=True)
                    elif re.match(r"^DROP\s+NOT\s+NULL\b", action, re.I):
                        tspec.columns[col_name] = cur._replace(not_null=False)
                continue

            add_con = ADD_CONSTRAINT_CLAUSE_RE.match(clause)
            if add_con:
                con_body = clause[clause.upper().find("ADD") + 3 :].strip()
                con = parse_table_constraint(con_body, tname, used_names)
                if con is not None:
                    tspec.constraints.append(con)
                continue

            drop_con = DROP_CONSTRAINT_CLAUSE_RE.match(clause)
            if drop_con:
                drop_name = bare_name(drop_con.group(1))
                tspec.constraints = [c for c in tspec.constraints if c.name != drop_name]
                continue

            if VALIDATE_CONSTRAINT_CLAUSE_RE.match(clause):
                continue
        return

    drop_match = DROP_OBJECT_RE.search(stmt)
    if drop_match:
        kind = " ".join(drop_match.group(1).lower().split())
        for item in split_top_level_commas(drop_match.group(2)):
            named = re.match(rf"^\s*({QUALIFIED})", item)
            if not named:
                continue
            schema, name = split_qualified(named.group(1))
            eff_schema = schema or default_schema
            if kind in ("view", "materialized view"):
                state.views.pop((kind, eff_schema, name), None)
            elif kind in ("function", "procedure"):
                state.functions.pop((kind, eff_schema, name), None)
            elif kind == "table":
                state.tables.pop((eff_schema, name), None)
                state.prior_tables.discard((eff_schema, name))
                state.indexes = [
                    e for e in state.indexes if not (e.spec.schema == eff_schema and e.spec.table == name)
                ]
            else:
                state.other_objects.pop((kind, eff_schema, name), None)
        return

    create_other = DDL_CREATE_OBJECT_RE.search(stmt)
    if create_other:
        kind = " ".join(create_other.group(1).lower().split())
        schema, name = split_qualified(create_other.group(2))
        state.other_objects[(kind, schema or default_schema, name)] = normalize_expr(stmt)
        return

    acl = ACL_STMT_RE.search(stmt)
    if acl:
        state.acl_verbs.add(acl.group(1).lower())


def fold_migrations_onto_state(initial_specs, migration_texts, *, prior_tables=None, prior_indexes=None):
    """Apply migrations in numeric order onto initial_specs to compute the final schema state."""
    state = SchemaState(initial_specs, prior_tables=prior_tables, prior_indexes=prior_indexes)
    for sql in migration_texts:
        default_schema_ref = ["public"]
        for stmt in split_top_level_statements(sql):
            do_match = DO_BLOCK_RE.search(stmt)
            if do_match:
                body = do_match.group(2)
                for lit in EXECUTE_LITERAL_RE.finditer(body):
                    inner_sql = lit.group(1).replace("''", "'") if lit.group(1) is not None else lit.group(3)
                    for inner_stmt in split_top_level_statements(inner_sql):
                        _apply_statement_to_state(inner_stmt, state, list(default_schema_ref))

                if re.search(r"\bDROP\s+CONSTRAINT\b", body, re.I) and re.search(r"\bpg_constraint\b", body, re.I):
                    body_norm = normalize_expr(body)
                    for (_t_schema, t_name), tspec in state.tables.items():
                        if re.search(rf"\b{re.escape(t_name)}\b", body, re.I):
                            tspec.constraints = [
                                c for c in tspec.constraints
                                if not (c.kind == "check" and c.expr in body_norm)
                            ]

                for inner_stmt in split_top_level_statements(body):
                    if not re.search(r"\bEXECUTE\b", inner_stmt, re.I):
                        _apply_statement_to_state(inner_stmt, state, list(default_schema_ref))
                continue
            _apply_statement_to_state(stmt, state, default_schema_ref)
    return state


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


def resolve_effect_base(git_root, head_commit):
    """Resolve branch base at commit time so split commits and --amend align with CI."""
    if not head_commit:
        return head_commit
    branch_res = _git(git_root, "symbolic-ref", "--short", "-q", "HEAD")
    branch = branch_res.stdout.decode("utf-8", "replace").strip() if branch_res.returncode == 0 else ""

    if branch in ("main", "master"):
        candidates = (f"origin/{branch}",)
    else:
        candidates = ("origin/main", "main", "origin/master", "master")

    best_base = None
    best_dist = None
    for cand in candidates:
        rev = _git(git_root, "rev-parse", "--verify", "--quiet", f"{cand}^{{commit}}")
        if rev.returncode != 0:
            continue
        mb = _git(git_root, "merge-base", head_commit, rev.stdout.decode("utf-8", "replace").strip())
        if mb.returncode != 0:
            continue
        mb_sha = mb.stdout.decode("utf-8", "replace").strip()
        if mb_sha == head_commit:
            continue
        cnt = _git(git_root, "rev-list", "--count", f"{mb_sha}..{head_commit}")
        if cnt.returncode != 0:
            continue
        dist = int(cnt.stdout.decode("utf-8", "replace").strip() or "0")
        if dist > 0 and (best_dist is None or dist < best_dist):
            best_dist = dist
            best_base = mb_sha
    return best_base or head_commit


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


def accepted_on_main(git_root, migrations, blobs):
    """Return migrations whose bytes origin/main already holds; no branch may edit those.

    A commit that is itself on main gets no exemption, so the push run still lints what it merged.
    """
    if not migrations:
        return set()
    main = _git(git_root, "rev-parse", "--verify", "--quiet", "origin/main^{commit}")
    if main.returncode != 0:
        return set()
    main_sha = main.stdout.decode("utf-8", "replace").strip()
    if _git(git_root, "merge-base", "--is-ancestor", "HEAD", main_sha).returncode == 0:
        return set()
    main_blobs = base_tree_blobs(git_root, main_sha)
    return {rel for rel in migrations if rel in main_blobs and main_blobs[rel] == blobs.get(rel)}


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


def _migration_order_key(rel):
    m = MIGRATION_PATH.fullmatch(rel)
    return (int(m.group(1)) if m else 10**9, rel)


def prior_objects_before_migrations(root, changed_migrations):
    """Return (prior_tables, prior_indexes) created in migrations strictly earlier than changed_migrations."""
    cutoff = min((_migration_order_key(rel)[0] for rel in changed_migrations), default=10**9)
    tables = set()
    indexes = set()
    mig_dir = root / "migrations"
    if not mig_dir.is_dir():
        return tables, indexes
    for path in sorted(mig_dir.glob("*.sql")):
        rel = f"migrations/{path.name}"
        m = MIGRATION_PATH.fullmatch(rel)
        if not m or int(m.group(1)) >= cutoff:
            continue
        sql = path.read_text(encoding="utf-8", errors="replace")
        for stmt in split_top_level_statements(sql):
            for created in CREATE_TABLE_RE.finditer(stmt):
                s, t = split_qualified(created.group(2))
                tables.add((s or "public", t))
            parsed_idx = parse_create_index(stmt)
            if parsed_idx is not None:
                spec, _ = parsed_idx
                indexes.add((spec.schema, spec.effective_name()))
    return tables, indexes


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
            tables.add(bare_name(created.group(2)))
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
                "migration inside --single-transaction; run CONCURRENTLY out-of-band before "
                "recording CREATE INDEX IF NOT EXISTS (-- concurrent-index-prebuilt: <name>) "
                "or DROP INDEX IF EXISTS (-- concurrent-index-predropped: <name>)",
            ))
        is_mirror = targets.get(rel) == "mirror"
        prebuilt = {bare_name(m) for m in PREBUILT_INDEX_ACK.findall(sql)}
        predropped = {bare_name(m) for m in PREDROPPED_INDEX_ACK.findall(sql)}
        prior_tables = tables_created_before(root, rel)
        created_fresh_here = set()
        created_indexes_here = set()
        for stmt in split_top_level_statements(cleaned):
            for created in CREATE_TABLE_RE.finditer(stmt):
                table = bare_name(created.group(2))
                if table not in prior_tables:
                    created_fresh_here.add(table)
            for idx in CREATE_INDEX_RE.finditer(stmt):
                idx_name = bare_name(idx.group(3)) if idx.group(3) else None
                if idx_name:
                    created_indexes_here.add(idx_name)
                if is_mirror or idx.group(1):
                    continue
                if_not_exists = bool(idx.group(2))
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
            drop_idx = DROP_INDEX_RE.search(stmt)
            if drop_idx and not drop_idx.group(1):
                if_exists = bool(drop_idx.group(2))
                for raw_name in drop_idx.group(3).split(","):
                    dname = bare_name(raw_name.strip())
                    if dname in created_indexes_here:
                        continue
                    if not (if_exists and dname in predropped):
                        problems.append((
                            "drop-index-not-predropped",
                            rel,
                            f"DROP INDEX {dname!r} without out-of-band DROP INDEX CONCURRENTLY takes "
                            "ACCESS EXCLUSIVE lock; drop concurrently out-of-band first, then record "
                            "`DROP INDEX IF EXISTS` with `-- concurrent-index-predropped: <index_name>` "
                            "and `-- squawk-ignore require-concurrent-index-deletion`",
                        ))
            alter_tbl = ALTER_TABLE_STMT_RE.search(stmt)
            if alter_tbl:
                table = bare_name(alter_tbl.group(1))
                if is_large_rewrite_table(table) and table not in created_fresh_here:
                    for clause in split_top_level_commas(alter_tbl.group(2)):
                        add_col = ADD_COLUMN_CLAUSE_RE.match(clause)
                        if not add_col:
                            continue
                        col_name = bare_name(add_col.group(2))
                        rest = add_col.group(3)
                        if has_volatile_default_or_rewrite(rest):
                            problems.append((
                                "large-table-volatile-default",
                                rel,
                                f"ADD COLUMN {col_name!r} on large table {table!r} with a volatile DEFAULT, "
                                "SERIAL/IDENTITY, or GENERATED STORED expression rewrites the table under "
                                "ACCESS EXCLUSIVE lock; add nullable, backfill in batches, then set default",
                            ))
    return problems


def _index_exists_in_state(spec, state_indexes):
    for entry in state_indexes:
        if entry.spec.signature() == spec.signature():
            if not spec.name or entry.eff_name == spec.name:
                return True
    return False


def _diff_table_specs(before_tbl, after_tbl, state_tbl, qual):
    diffs = []
    if state_tbl is None:
        return [f"table {qual} was not created"]

    for col in sorted(set(before_tbl.columns) | set(after_tbl.columns)):
        b_col = before_tbl.columns.get(col)
        a_col = after_tbl.columns.get(col)
        if b_col == a_col:
            continue
        s_col = state_tbl.columns.get(col)
        if a_col is None:
            if s_col is not None:
                diffs.append(f"table {qual} removed column {col} was not dropped")
        elif s_col != a_col:
            diffs.append(
                f"table {qual} column {col} final definition does not match "
                f"(expected type={a_col.data_type!r} not_null={a_col.not_null} default={a_col.default_expr!r})"
            )

    b_cons = {c.semantic_key() for c in before_tbl.constraints}
    a_cons = {c.semantic_key() for c in after_tbl.constraints}
    s_cons = {c.semantic_key() for c in state_tbl.constraints}
    for ck in sorted(a_cons - b_cons):
        if ck not in s_cons:
            diffs.append(f"table {qual} constraint {ck[0]} ({ck[1]}) is not applied")
    for ck in sorted(b_cons - a_cons):
        if ck in s_cons:
            diffs.append(f"table {qual} old constraint {ck[0]} ({ck[1]}) was not dropped")
    return diffs


def check_unapplied_sql_files(changed_sql, effect_migrations, root, git_root, base_commit):
    problems = []
    if not changed_sql:
        return problems

    ordered_migs = sorted(effect_migrations, key=_migration_order_key)
    migration_texts = [
        (root / rel).read_text(encoding="utf-8", errors="replace")
        for rel in ordered_migs
    ]
    prior_tables, prior_indexes = prior_objects_before_migrations(root, ordered_migs)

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
                if before_specs["views"] or before_specs["functions"] or before_specs["tables"] or before_specs["indexes"]:
                    problems.append((
                        "unapplied-sql-file",
                        rel,
                        "watched DDL SQL file was deleted without a migration retiring its definitions",
                    ))
            continue

        after_text = target_path.read_text(encoding="utf-8", errors="replace")
        before = extract_file_specs(before_text)
        after = extract_file_specs(after_text)
        state = fold_migrations_onto_state(
            before,
            migration_texts,
            prior_tables=prior_tables,
            prior_indexes=prior_indexes,
        )
        missing = []

        for key in sorted(set(before["views"]) | set(after["views"])):
            kind, schema, name = key
            b_v, a_v = before["views"].get(key), after["views"].get(key)
            if b_v == a_v:
                continue
            qual = f"{schema}.{name}"
            s_v = state.views.get(key)
            if a_v is None:
                if s_v is not None:
                    missing.append(f"removed {kind} {qual} was not dropped")
            elif s_v != a_v:
                missing.append(f"{kind} {qual} final definition in migrations does not match {rel}")

        for key in sorted(set(before["functions"]) | set(after["functions"])):
            kind, schema, name = key
            b_f, a_f = before["functions"].get(key), after["functions"].get(key)
            if b_f == a_f:
                continue
            qual = f"{schema}.{name}"
            s_f = state.functions.get(key)
            if a_f is None:
                if s_f is not None:
                    missing.append(f"removed {kind} {qual} was not dropped")
            elif s_f != a_f:
                missing.append(f"{kind} {qual} final definition in migrations does not match {rel}")

        for key in sorted(set(before["tables"]) | set(after["tables"])):
            schema, name = key
            qual = f"{schema}.{name}"
            b_t, a_t, s_t = before["tables"].get(key), after["tables"].get(key), state.tables.get(key)
            if a_t is None:
                if s_t is not None:
                    missing.append(f"removed table {qual} was not dropped")
            elif b_t is None:
                missing.extend(_diff_table_specs(TableSpec(schema, name), a_t, s_t, qual))
            else:
                missing.extend(_diff_table_specs(b_t, a_t, s_t, qual))

        for key in sorted(set(before["other_objects"]) | set(after["other_objects"])):
            kind, schema, name = key
            b_o, a_o = before["other_objects"].get(key), after["other_objects"].get(key)
            if b_o == a_o:
                continue
            qual = f"{schema}.{name}"
            s_o = state.other_objects.get(key)
            if a_o is None:
                if s_o is not None:
                    missing.append(f"removed {kind} {qual} was not dropped")
            elif s_o != a_o:
                missing.append(f"{kind} {qual} final definition in migrations does not match {rel}")

        before_idx_map = {(e.spec.name, e.spec.signature()): e for e in before["indexes"]}
        after_idx_map = {(e.spec.name, e.spec.signature()): e for e in after["indexes"]}
        for key, entry in sorted(after_idx_map.items(), key=lambda kv: kv[1].spec.label()):
            if key in before_idx_map:
                continue
            if not _index_exists_in_state(entry.spec, state.indexes):
                missing.append(entry.spec.label())
        for key, entry in sorted(before_idx_map.items(), key=lambda kv: kv[1].spec.label()):
            if key in after_idx_map:
                continue
            if _index_exists_in_state(entry.spec, state.indexes):
                missing.append(f"removed {entry.spec.label()} (name {entry.eff_name}) was not dropped")

        if not missing and before["all_normalized"] != after["all_normalized"]:
            structured_changed = (
                before["views"] != after["views"]
                or before["functions"] != after["functions"]
                or before["other_objects"] != after["other_objects"]
                or before_idx_map != after_idx_map
                or set(before["tables"]) != set(after["tables"])
                or any(
                    before["tables"][k].columns != after["tables"][k].columns
                    or {c.semantic_key() for c in before["tables"][k].constraints}
                    != {c.semantic_key() for c in after["tables"][k].constraints}
                    for k in set(before["tables"]) & set(after["tables"])
                )
            )
            if not structured_changed:
                if before["acl_statements"] != after["acl_statements"]:
                    if not state.acl_verbs:
                        missing.append("ACL statements")
                elif not ordered_migs:
                    missing.append("SQL statements")

        if missing:
            listed = "; ".join(missing)
            noop_hint = f" ({'; '.join(state.noop_notes)})" if state.noop_notes else ""
            problems.append((
                "unapplied-sql-file",
                rel,
                f"changed SQL definition(s) ({listed}) are not produced by migrations in this change{noop_hint}; "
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

    return sorted(changed_migrations, key=_migration_order_key), sorted(changed_sql)


def check_working_tree(root, base_commit):
    changed_migrations, changed_sql = discover_changed_in_working_tree(root, base_commit)
    if not changed_migrations and not changed_sql:
        return []
    blobs = {rel: git_blob_sha1((root / rel).read_bytes()) for rel in changed_migrations}
    accepted = accepted_on_main(root, changed_migrations, blobs)
    unmerged = [rel for rel in changed_migrations if rel not in accepted]
    problems = []
    problems.extend(run_squawk(unmerged, root))
    problems.extend(check_large_table_indexes(unmerged, root))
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


def _diff_tree_paths(git_root, diff_base, tree):
    diff = _git(git_root, "diff-tree", "-r", "--no-renames", "--name-only", "--diff-filter=AMD", "-z", diff_base, tree)
    if diff.returncode != 0:
        raise LintError("cannot diff staged tree against base")
    return [p for p in diff.stdout.decode("utf-8", "surrogateescape").split("\0") if p]


def check_staged(git_root, *, tree=None):
    """Check staged new/changed migrations and watched schema SQL files."""
    if not tree:
        wt = _git(git_root, "write-tree")
        if wt.returncode != 0:
            raise LintError(f"git write-tree failed: {wt.stderr.decode('utf-8', 'replace').strip()}")
        tree = wt.stdout.decode("utf-8", "replace").strip()

    head_res = _git(git_root, "rev-parse", "--verify", "--quiet", "HEAD^{commit}")
    base_commit = head_res.stdout.decode("utf-8", "replace").strip() if head_res.returncode == 0 else None
    empty_tree = _git(git_root, "hash-object", "-t", "tree", "/dev/null").stdout.decode().strip()
    diff_base = base_commit or empty_tree

    changed_paths = _diff_tree_paths(git_root, diff_base, tree)
    changed_migrations = sorted((p for p in changed_paths if MIGRATION_PATH.fullmatch(p)), key=_migration_order_key)
    changed_sql = sorted(p for p in changed_paths if is_watched_non_migration_sql(p))
    if not changed_migrations and not changed_sql:
        return []
    accepted = accepted_on_main(git_root, changed_migrations, base_tree_blobs(git_root, tree))

    effect_base = resolve_effect_base(git_root, base_commit)
    if effect_base and effect_base != base_commit:
        effect_paths = _diff_tree_paths(git_root, effect_base, tree)
        effect_migrations = sorted((p for p in effect_paths if MIGRATION_PATH.fullmatch(p)), key=_migration_order_key)
        effect_sql = sorted(p for p in effect_paths if is_watched_non_migration_sql(p))
    else:
        effect_migrations = changed_migrations
        effect_sql = changed_sql

    with tempfile.TemporaryDirectory(prefix="nntune-sql-lint-") as tmp:
        stage = Path(tmp)
        tree_files = _git(git_root, "ls-tree", "-r", "--name-only", "-z", tree, "--", "migrations/", ".squawk.toml")
        to_copy = set(changed_migrations) | set(changed_sql) | set(effect_migrations) | set(effect_sql)
        if tree_files.returncode == 0:
            for p in tree_files.stdout.decode("utf-8", "surrogateescape").split("\0"):
                if p:
                    to_copy.add(p)
        _materialize_tree_files(git_root, tree, sorted(to_copy), stage)
        existing_migrations = [
            rel for rel in changed_migrations if rel not in accepted and (stage / rel).is_file()
        ]
        existing_effect_migrations = [rel for rel in effect_migrations if (stage / rel).is_file()]

        problems = []
        problems.extend(run_squawk(existing_migrations, stage))
        problems.extend(check_large_table_indexes(existing_migrations, stage))
        problems.extend(
            check_unapplied_sql_files(effect_sql, existing_effect_migrations, stage, git_root, effect_base)
        )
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
