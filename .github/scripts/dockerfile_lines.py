import json
import re

FROM_RE = re.compile(r"^\s*FROM[\t\v\f\r ]+(.+)$", re.IGNORECASE)
FROM_STAGE_RE = re.compile(
    r"[ \t]+AS[ \t]+([A-Za-z][A-Za-z0-9_.-]*)[ \t]*(#.*)?$", re.IGNORECASE
)
_CONT_RE = re.compile(r"(?:[^\\]\\|^\\\\)[ \t]*$")
COMMENT_RE = re.compile(r"^\s*#")
_HEREDOC_INSTR_RE = re.compile(
    r"^\s*(?:ONBUILD[\t\v\f\r ]+)?(?:RUN|COPY|ADD)[\t\v\f\r ]+(.*)$",
    re.IGNORECASE,
)
_HEREDOC_WORD_RE = re.compile(r"^\d*<<(-?)([^<]+)$")
_HEREDOC_LONE_RE = re.compile(r"^\d*<<$")
_HEREDOC_GAP_RE = re.compile(r"[ \t\r]+")


def strip_continuation(line):
    match = _CONT_RE.search(line)
    if not match:
        return line, False
    if match.start() == 0 and line.startswith("\\"):
        return "", True
    return line[:match.start()] + line[match.start()], True


def _shell_words(text):
    words = []
    current = []
    start = 0
    quote = None
    started = False
    i = 0
    while i < len(text):
        ch = text[i]
        if quote is not None:
            current.append(ch)
            if ch == quote:
                quote = None
            i += 1
        elif ch in ("'", '"'):
            if not started:
                start = i
            quote = ch
            current.append(ch)
            started = True
            i += 1
        elif ch == "\\" and i + 1 < len(text):
            if not started:
                start = i
            current.append(text[i:i + 2])
            started = True
            i += 2
        elif ch.isspace():
            if started:
                words.append(("".join(current), start, i))
                current = []
                started = False
            i += 1
        else:
            if not started:
                start = i
            current.append(ch)
            started = True
            i += 1
    if started:
        words.append(("".join(current), start, len(text)))
    return words


def _heredoc_delimiter(rest):
    out = []
    quote = None
    i = 0
    while i < len(rest):
        ch = rest[i]
        if quote == "'":
            if ch == "'":
                quote = None
            else:
                out.append(ch)
            i += 1
        elif ch == "\\" and quote != "'" and i + 1 < len(rest):
            out.append(rest[i + 1])
            i += 2
        elif quote == '"' and ch != '"':
            out.append(ch)
            i += 1
        elif ch in ("'", '"'):
            quote = ch if quote is None else None
            i += 1
        else:
            out.append(ch)
            i += 1
    if quote is not None:
        return None
    return "".join(out) or None


def heredoc_openers(logical):
    match = _HEREDOC_INSTR_RE.match(logical)
    if not match:
        return []
    argline = match.group(1)
    spans = _shell_words(argline)
    index = 0
    while index < len(spans) and spans[index][0].startswith("--"):
        index += 1
        if spans[index - 1][0] == "--":
            break
    spans = spans[index:]
    if not spans:
        return []
    remainder = " ".join(word for word, _, _ in spans)
    if "<<" not in remainder:
        return []
    if remainder.startswith("["):
        try:
            parsed = json.loads(remainder)
        except ValueError:
            pass
        else:
            if isinstance(parsed, list):
                return []
    openers = []
    k = 0
    while k < len(spans):
        word, _, end = spans[k]
        opener = _HEREDOC_WORD_RE.match(word)
        if opener:
            name = _heredoc_delimiter(opener.group(2))
            if name is not None:
                openers.append((name, opener.group(1) == "-"))
            k += 1
            continue
        if (
            _HEREDOC_LONE_RE.match(word)
            and k + 1 < len(spans)
            and _HEREDOC_GAP_RE.fullmatch(argline[end:spans[k + 1][1]])
        ):
            delimiter = spans[k + 1][0]
            k += 2
            if "<" not in delimiter:
                name = _heredoc_delimiter(delimiter)
                if name is not None:
                    openers.append((name, False))
            continue
        k += 1
    return openers


def physical_lines(text):
    lines = [chunk.rstrip("\r") for chunk in text.split("\n")]
    if lines and lines[-1] == "":
        lines.pop()
    return lines
