"""Recognize PostgreSQL comments and quoted tokens for migration lint scans."""

from collections.abc import Iterator
import re

# PostgreSQL's lexer accepts any high-bit byte in identifiers, including dollar tags.
_IDENTIFIER_START = r"[A-Za-z_\x80-\U0010ffff]"
_IDENTIFIER_CONTINUE = r"A-Za-z_0-9\x80-\U0010ffff"
_IDENTIFIER = rf"{_IDENTIFIER_START}[{_IDENTIFIER_CONTINUE}$]*"
_QUOTED_IDENTIFIER = r'"(?:[^"]|"")*"'
_PLAIN_STRING = re.compile(r"'(?:[^']|'')*'")
_ESCAPE_STRING = re.compile(r"'(?:[^'\\]|\\[\s\S]|'')*'")
_LINE_COMMENT = re.compile(r"--[^\r\n]*")
_STRING_CONTINUATION = re.compile(
    rf"[ \t\f\v]*(?:{_LINE_COMMENT.pattern})?[\r\n](?:[ \t\r\n\f\v]|{_LINE_COMMENT.pattern}[\r\n])*"
)

DOLLAR_TAG_RE = re.compile(rf"\$(?:{_IDENTIFIER_START}[{_IDENTIFIER_CONTINUE}]*)?\$")
TOKEN_RE = re.compile(
    rf"""(?P<line>{_LINE_COMMENT.pattern})|(?P<block>/\*)|(?P<dollar>{DOLLAR_TAG_RE.pattern})"""
    rf"|(?P<string>[Ee]{_ESCAPE_STRING.pattern}|{_PLAIN_STRING.pattern})"
    rf"""|(?P<identifier>{_QUOTED_IDENTIFIER})|(?P<separator>;)|{_IDENTIFIER}"""
)
BLOCK_MARKER_RE = re.compile(r"/\*|\*/")

_DO_PREFIX = re.compile(
    rf"DO(?![{_IDENTIFIER_CONTINUE}$])(?:\s+LANGUAGE(?:\s+{_IDENTIFIER}|\s*{_QUOTED_IDENTIFIER}))?\s*", re.I
)
_ESCAPE_RE = re.compile(
    rb"''|\\(?:u(?P<high>[dD][89aAbB][0-9a-fA-F]{2})\\u(?P<low>[dD][c-fC-F][0-9a-fA-F]{2})"
    rb"|u(?P<short>[0-9a-fA-F]{4})|U(?P<long>[0-9a-fA-F]{8})"
    rb"|x(?P<hex>[0-9a-fA-F]{1,2})|(?P<octal>[0-7]{1,3})|(?P<char>[\s\S]))"
)
_ESCAPE_CHARS = {b"b": b"\b", b"f": b"\f", b"n": b"\n", b"r": b"\r", b"t": b"\t"}


def _decode_escape(match: re.Match[bytes]) -> bytes:
    if match[0] == b"''":
        return b"'"
    if match["high"] is not None:
        high = int(match["high"], 16)
        low = int(match["low"], 16)
        return chr(0x10000 + ((high - 0xD800) << 10) + low - 0xDC00).encode()
    if codepoint := match["short"] or match["long"]:
        return chr(int(codepoint, 16)).encode()
    if hexadecimal := match["hex"]:
        return bytes([int(hexadecimal, 16)])
    if octal := match["octal"]:
        return bytes([int(octal, 8) & 0xFF])
    return _ESCAPE_CHARS.get(match["char"], match["char"])


def _continued_strings(sql: str, pos: int, pattern: re.Pattern[str]) -> Iterator[re.Match[str]]:
    # PostgreSQL keeps the original quote mode after a newline and a bare quote.
    while gap := _STRING_CONTINUATION.match(sql, pos):
        part = pattern.match(sql, gap.end())
        if part is None:
            break
        yield part
        pos = part.end()


def do_block(statement: str) -> tuple[str, int] | None:
    """Return a DO statement's decoded body and its literal's starting offset."""
    prefix = _DO_PREFIX.match(statement)
    if prefix is None:
        return None
    start = prefix.end()
    if tag := DOLLAR_TAG_RE.match(statement, start):
        close = statement.find(tag[0], tag.end())
        return (statement[tag.end():close], start) if close >= 0 else None
    escaped = statement.startswith(("E'", "e'"), start)
    pattern = _ESCAPE_STRING if escaped else _PLAIN_STRING
    quote_start = start + 1 if escaped else start
    first = pattern.match(statement, quote_start)
    if first is None:
        return None
    parts = [first, *_continued_strings(statement, first.end(), pattern)]
    if not escaped:
        return "".join(part[0][1:-1].replace("''", "'") for part in parts), start
    try:
        body = b"".join(_ESCAPE_RE.sub(_decode_escape, part[0][1:-1].encode()) for part in parts)
        return body.decode(), start
    except ValueError:
        return None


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
        if kind == "string":
            pattern = _PLAIN_STRING if match[0][0] == "'" else _ESCAPE_STRING
            for part in _continued_strings(sql, pos, pattern):
                for comment in _LINE_COMMENT.finditer(sql, pos, part.start()):
                    yield "line", comment.start(), comment.end()
                pos = part.end()
                yield "string", part.start(), pos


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
