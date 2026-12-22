#!/usr/bin/env python3
import os
import re
import stat
import subprocess
import sys

FIXTURE_EXCLUSIONS = frozenset(
    {
        ".github/scripts/test_public_text_lint.py",
    }
)

HOST_FIXTURE_EXCLUSIONS = frozenset(
    {
        "workers/api/tests/api_tests.rs",
        "workers/api/tests/security_regressions.rs",
        "apps/web/src/lib/vault-validation.test.ts",
        "workers/api/src/handlers.rs",
        "workers/api/src/vault.rs",
        "workers/ingest/tests/nzb_fetch_ssrf_guard.rs",
    }
)

_TOG = re.compile(r"\bTOG-\d+\b")

_INTERNAL_SUFFIX = re.compile(
    r"(?<![A-Za-z0-9_.-])(?:[A-Za-z0-9-]+\.)+(?:internal|local|lan|intranet|corp)"
    r"(?::\d+)?(?![A-Za-z0-9_(-]|\.[A-Za-z0-9_(])",
    re.IGNORECASE,
)
_WORKFORCE_HOST = re.compile(r"\bworkforce\.[A-Za-z0-9.-]+", re.IGNORECASE)
_ABSOLUTE_UI_LINK = re.compile(
    r"\bhttps?://\S+/[A-Z]{2,6}/(?:issues|agents|projects|approvals|runs)/"
)
_PRIVATE_IPV4 = re.compile(
    r"(?:\b10\.\d{1,3}\.\d{1,3}\.\d{1,3}\b"
    r"|\b192\.168\.\d{1,3}\.\d{1,3}\b"
    r"|\b172\.(?:1[6-9]|2\d|3[01])\.\d{1,3}\.\d{1,3}\b"
    r"|\b169\.254\.169\.254\b)"
)
_RELATIVE_UI_PATH = re.compile(r"/[A-Z]{2,6}/(?:issues|agents|projects|approvals|runs)/")

_AGENT_DEEPLINK = re.compile(r"\bagent://\S+")
_RUNNER_HANDLE = re.compile(r"\bpaperclip[-_]agent\b", re.IGNORECASE)
_UUID_VALUED_ID = re.compile(
    r"\bPAPERCLIP_[A-Z_]*(?:AGENT|RUN|TASK|SESSION|CHAT)[A-Z_]*\s*[:=]\s*"
    r"['\"]?[0-9a-fA-F]{8}-"
)

_CF_ACCOUNT_ID = r"[0-9a-f]{32}(?![\w-])"
# Matched over the whole file: YAML block scalars, TOML multiline strings and a value on the next line
# put the ID after a newline. Python mapping keys put a `]` or `,` between the name and the value.
_CF_ACCOUNT_SETTING = re.compile(
    r"(?<![\w?&-])(?:(?:cloudflare|production_cloudflare|cf|logs|r2|nntune_fixture_r2)_)?"
    r"""account_id(?:['"]?\]?\s*[:=]|['"]\s*,)\s*"""
    rf"""(?:(?:[|>][+-]?\d*[+-]?|\"{{3}}|\'{{3}})\s*)?['"]*{_CF_ACCOUNT_ID}""",
    re.IGNORECASE,
)
_CF_ACCOUNT_URL = re.compile(
    rf"(?<![\w.-])(?:api\.cloudflare\.com/client/v4/accounts|dash\.cloudflare\.com)/{_CF_ACCOUNT_ID}",
    re.IGNORECASE,
)
_R2_ACCOUNT_HOST = re.compile(
    rf"(?<![\w-]){_CF_ACCOUNT_ID}\.r2\.cloudflarestorage\.com(?![\w-]|\.\w)",
    re.IGNORECASE,
)

RULES = (
    ("tog-id", (_TOG,)),
    ("internal-host", (_INTERNAL_SUFFIX, _WORKFORCE_HOST, _ABSOLUTE_UI_LINK, _PRIVATE_IPV4)),
    ("instance-path", (_RELATIVE_UI_PATH,)),
    ("agent-name", (_AGENT_DEEPLINK, _RUNNER_HANDLE, _UUID_VALUED_ID)),
    ("cloudflare-account-id", (_CF_ACCOUNT_URL, _R2_ACCOUNT_HOST)),
)

_DOCKER_HOST_MASK = re.compile(r"host\.docker\.(?:internal)\b", re.IGNORECASE)
_ENV_LOCAL_MASK = re.compile(r"\.env\.(?:local)\b", re.IGNORECASE)

_HOST_PATTERNS_STRICT = (_INTERNAL_SUFFIX, _WORKFORCE_HOST, _ABSOLUTE_UI_LINK)

_ARTIFACT_PATH = re.compile(r"(?:^|/)__pycache__(?:/|$)|\.py[co]$")


def is_artifact_path(path):
    return bool(_ARTIFACT_PATH.search(path.replace("\\", "/")))


def find_violations(text, path=""):
    masked = _DOCKER_HOST_MASK.sub("host.docker.example", text)
    masked = _ENV_LOCAL_MASK.sub(".env.example", masked)
    host_exempt = path in HOST_FIXTURE_EXCLUSIONS
    hits = []
    # Split on '\n' only: str.splitlines() also splits on U+0085 (NEL),
    # U+000B, U+000C and U+001C-U+001E, and the latin-1 decode in scan_path
    # turns UTF-8 continuation bytes (e.g. the ✅ in threat-model.md) into
    # those code points — shifting every reported line number after one.
    for lineno, line in enumerate(masked.split("\n"), start=1):
        for rule_id, patterns in RULES:
            if rule_id == "internal-host" and host_exempt:
                patterns = _HOST_PATTERNS_STRICT
            if any(p.search(line) for p in patterns):
                hits.append((lineno, rule_id))
    for found in _CF_ACCOUNT_SETTING.finditer(masked):
        hit = (masked.count("\n", 0, found.start()) + 1, "cloudflare-account-id")
        if hit not in hits:
            hits.append(hit)
    return sorted(hits)


def tracked_files():
    out = subprocess.run(
        ["git", "ls-files", "-z"],
        check=True,
        capture_output=True,
    ).stdout.decode("utf-8", errors="replace")
    return [p for p in out.split("\0") if p and p not in FIXTURE_EXCLUSIONS]


def read_public_bytes(path):
    mode = os.lstat(path).st_mode
    if stat.S_ISLNK(mode):
        return os.fsencode(os.readlink(path))
    if not stat.S_ISREG(mode):
        raise OSError("unsupported path type")
    with open(path, "rb") as fh:
        return fh.read()


def scan_path(path):
    if is_artifact_path(path):
        return [(1, "binary-artifact")]
    data = read_public_bytes(path)
    return find_violations(data.decode("latin-1"), path)


def _escape_annotation_property(value):
    safe = value.encode("utf-8", "backslashreplace").decode("utf-8")
    escaped = []
    for char in safe:
        if char == "%":
            escaped.append("%25")
        elif char == ":":
            escaped.append("%3A")
        elif char == ",":
            escaped.append("%2C")
        elif ord(char) < 0x20 or ord(char) == 0x7F:
            escaped.append(f"%{ord(char):02X}")
        else:
            escaped.append(char)
    return "".join(escaped)


def _failure_category(exc):
    if isinstance(exc, UnicodeError):
        return "decode-error"
    return "read-error"


def main(argv):
    paths = argv[1:] or tracked_files()
    total_hits = 0
    per_rule = {}
    scanned = 0
    failed = 0
    for path in paths:
        try:
            hits = scan_path(path)
        except (OSError, UnicodeError) as exc:
            failed += 1
            print(
                f"::error file={_escape_annotation_property(path)}"
                f"::public-text: {_failure_category(exc)}"
            )
            continue
        scanned += 1
        for lineno, rule_id in hits:
            hint = " (use an account placeholder)" if rule_id == "cloudflare-account-id" else ""
            print(
                f"::error file={_escape_annotation_property(path)},line={lineno}"
                f"::public-text: {rule_id}{hint}"
            )
            total_hits += 1
            per_rule[rule_id] = per_rule.get(rule_id, 0) + 1
    print(
        f"public-text: scanned {scanned} files, {failed} failed, "
        f"{total_hits} hits {per_rule}"
    )
    return 1 if total_hits or failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
