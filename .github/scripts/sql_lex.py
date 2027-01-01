"""Recognize PostgreSQL comments and quoted tokens for migration lint scans."""

from collections.abc import Iterator
import re

DOLLAR_TAG_RE = re.compile(r"\$(?:[A-Za-z_][A-Za-z0-9_]*)?\$")
TOKEN_RE = re.compile(
    rf"""(?P<line>--[^\r\n]*)|(?P<block>/\*)|(?P<dollar>{DOLLAR_TAG_RE.pattern})"""
    r"""|(?P<string>[Ee]'(?:[^'\\]|\\[\s\S]|'')*'|'(?:[^']|'')*')"""
    r"""|(?P<identifier>"(?:[^"]|"")*")|(?P<separator>;)|(?:[^\W\d]|_)[\w$]*"""
)
BLOCK_MARKER_RE = re.compile(r"/\*|\*/")


def _block_end(sql: str, pos: int) -> int:
    depth = 1
    for marker in BLOCK_MARKER_RE.finditer(sql, pos):
        depth += 1 if marker[0] == "/*" else -1
        if depth == 0:
            return marker.end()
    return len(sql)


def tokens(sql: str) -> Iterator[tuple[str, int, int]]:
    """Yield the kind and span of each comment, quoted token, or semicolon."""
    pos = 0
    while match := TOKEN_RE.search(sql, pos):
        kind = match.lastgroup
        pos = match.end()
        if kind is None:
            continue
        if kind == "block":
            pos = _block_end(sql, pos)
        elif kind == "dollar":
            close = sql.find(match[0], pos)
            pos = len(sql) if close < 0 else close + len(match[0])
        yield kind, match.start(), pos


def strip_sql_comments(sql: str) -> str:
    """Blank comments while preserving line breaks and offsets."""
    out: list[str] = []
    pos = 0
    for kind, start, end in tokens(sql):
        if kind in ("line", "block"):
            out.extend((sql[pos:start], re.sub(r"[^\r\n]", " ", sql[start:end])))
            pos = end
    return "".join([*out, sql[pos:]])


def mask_quoted_sql(sql: str, *, identifiers: bool = False) -> str:
    """Mask quoted tokens with a placeholder that preserves their offsets."""
    out: list[str] = []
    pos = 0
    for kind, start, end in tokens(sql):
        if kind in ("string", "dollar") or (identifiers and kind == "identifier"):
            out.extend((sql[pos:start], "?" * (end - start)))
            pos = end
    return "".join([*out, sql[pos:]])


def split_top_level_statements(sql: str) -> list[str]:
    """Split SQL at semicolons outside comments and quoted tokens."""
    cleaned = strip_sql_comments(sql)
    statements: list[str] = []
    pos = 0
    for kind, start, end in tokens(cleaned):
        if kind == "separator":
            if stmt := cleaned[pos:start].strip():
                statements.append(stmt)
            pos = end
    if stmt := cleaned[pos:].strip():
        statements.append(stmt)
    return statements
