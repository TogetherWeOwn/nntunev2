#!/usr/bin/env python3
import os
import re
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from public_text_lint import _escape_annotation_property, _failure_category, read_public_bytes

DEFINITIONAL_EXCLUSIONS = frozenset(
    {
        "docs/guardrails.md",
        ".github/scripts/clean_room_lint.py",
        ".github/scripts/test_clean_room_lint.py",
    }
)

SPIKE_ALLOWLIST_PREFIX = "workers/youtube/"
SPIKE_ALLOWLIST_FILES = frozenset({"docs/youtube-backend-spike.md"})

_BRAND = "spot" + "ify"
_EVIDENCE_DIR = "nntune-" + _BRAND

_L = r"(?<![A-Za-z0-9])"
_R = r"(?![A-Za-z0-9])"

_EXTRACTION = re.compile(r"googlevideo|/youtubei/|yt[-_]dlp", re.IGNORECASE)
_BRAND_WORD = re.compile(rf"{_L}{_BRAND}{_R}", re.IGNORECASE)
_FONT = re.compile(rf"{_L}Circular(?:Sp|Std|TT)?{_R}")
_COLOUR = re.compile(
    r"(?<![0-9A-Fa-f])(?:(?:1DB954|1ED760)(?:[0-9A-Fa-f]{2})?"
    r"|FF(?:1DB954|1ED760))(?![0-9A-Fa-f])",
    re.IGNORECASE,
)
_GREENS = (("1D", "B9", "54"), ("1E", "D7", "60"))
_COLOUR_SPLIT = re.compile(
    "|".join(rf"0x{x}\s*,\s*0x{y}\s*,\s*0x{z}" for x, y, z in _GREENS),
    re.IGNORECASE,
)
_EVIDENCE = re.compile(
    rf"/home/[^\s/]+/research/|\bresearch/{re.escape(_EVIDENCE_DIR)}\b"
)

RULES = (
    ("youtube-extraction", _EXTRACTION),
    ("competitor-brand", _BRAND_WORD),
    ("competitor-font", _FONT),
    ("competitor-colour", _COLOUR),
    ("competitor-colour", _COLOUR_SPLIT),
    ("host-evidence-path", _EVIDENCE),
)


def _is_spike_path(path):
    return path.startswith(SPIKE_ALLOWLIST_PREFIX) or path in SPIKE_ALLOWLIST_FILES


def find_violations(text, path=""):
    spike = _is_spike_path(path)
    hits = []
    for lineno, line in enumerate(text.split("\n"), start=1):
        for rule_id, pattern in RULES:
            if spike and rule_id == "youtube-extraction":
                continue
            if pattern.search(line):
                hits.append((lineno, rule_id))
    seen = set(hits)
    for match in _COLOUR_SPLIT.finditer(text):
        if "\n" not in match.group(0):
            continue
        hit = (text.count("\n", 0, match.start()) + 1, "competitor-colour")
        if hit not in seen:
            seen.add(hit)
            hits.append(hit)
    hits.sort()
    return hits


def find_path_violations(path):
    spike = _is_spike_path(path)
    return sorted(
        {
            rule_id
            for rule_id, pattern in RULES
            if not (spike and rule_id == "youtube-extraction")
            and pattern.search(path)
        }
    )


def redact_path(path):
    for _, pattern in RULES:
        path = pattern.sub(lambda m: "*" * (m.end() - m.start()), path)
    return path


def tracked_files():
    out = subprocess.run(
        ["git", "ls-files", "-z"], check=True, capture_output=True
    ).stdout.decode("utf-8", errors="replace")
    return [p for p in out.split("\0") if p]



def main(argv):
    paths = argv[1:] or tracked_files()
    total_hits = 0
    per_rule = {}
    scanned = 0
    failed = 0
    for path in paths:
        shown = _escape_annotation_property(redact_path(path))
        hits = [(1, f"{rule_id}-path") for rule_id in find_path_violations(path)]
        if path not in DEFINITIONAL_EXCLUSIONS:
            try:
                data = read_public_bytes(path)
            except (OSError, UnicodeError) as exc:
                failed += 1
                print(
                    f"::error file={shown}::clean-room: "
                    f"{_failure_category(exc)}"
                )
            else:
                scanned += 1
                hits += find_violations(data.decode("latin-1"), path)
        else:
            scanned += 1
        for lineno, rule_id in hits:
            print(
                f"::error file={shown},line={lineno}::clean-room: {rule_id}"
            )
            total_hits += 1
            per_rule[rule_id] = per_rule.get(rule_id, 0) + 1
    print(
        f"clean-room: scanned {scanned} files, {failed} failed, "
        f"{total_hits} hits {per_rule}"
    )
    return 1 if total_hits or failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
