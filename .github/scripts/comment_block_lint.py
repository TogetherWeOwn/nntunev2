#!/usr/bin/env python3
"""Fail when a change adds to a comment block longer than four lines.

Usage: comment_block_lint.py --base SHA [--head REF]
Exit 0 = clean, 1 = long blocks found, 2 = git error.
"""

import argparse
import re
import subprocess
import sys

MAX_LINES = 4

COMMENT = {
    ".rs": r"//",
    ".ts": r"//|/\*|\*",
    ".js": r"//|/\*|\*",
    ".cjs": r"//|/\*|\*",
    ".mjs": r"//|/\*|\*",
    ".svelte": r"//|/\*|\*|<!--",
    ".css": r"/\*|\*",
    ".py": r"#(?!!)",
    ".sh": r"#(?!!)",
    ".yml": r"#",
    ".yaml": r"#",
    ".toml": r"#",
}
HUNK = re.compile(r"^@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@")


def git(*args):
    result = subprocess.run(["git", *args], check=True, capture_output=True)
    return result.stdout.decode("utf-8", "replace")


def changed_files(base, head):
    """Yield (path, old blob or None, new blob) for each regular file whose content changed."""
    fields = iter(
        git("diff-tree", "-r", "-z", "--raw", "-M", "-l1000", "--diff-filter=d", base, head).split("\0")
    )
    for record in fields:
        if not record:
            continue
        old_mode, new_mode, old, new, status = record.lstrip(":").split(" ")
        path = next(fields)
        if status.startswith("R"):
            path = next(fields)
        if new_mode.startswith("100") and old != new:
            yield path, old if old_mode.startswith("100") else None, new


def added_lines(old, new):
    diff = git(
        "diff", "-U0", "--inter-hunk-context=0", "--no-color", "--no-ext-diff", "--no-textconv", "--text", old, new
    )
    added = set()
    for match in filter(None, map(HUNK.match, diff.split("\n"))):
        start, count = int(match[1]), int(match[2] or 1)
        added.update(range(start, start + count))
    return added


def long_blocks(lines, pattern):
    is_comment = re.compile(rf"^\s*(?:{pattern})")
    start = None
    for number, line in enumerate(lines + [""], 1):
        if is_comment.match(line):
            start = start or number
        elif start:
            if number - start > MAX_LINES:
                yield start, number - 1
            start = None


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--base", required=True)
    parser.add_argument("--head", default="HEAD")
    args = parser.parse_args()
    try:
        found = 0
        for path, old, new in sorted(changed_files(args.base, args.head), key=lambda change: change[0]):
            pattern = COMMENT.get("." + path.rsplit(".", 1)[-1])
            if pattern is None or path.startswith("migrations/") or "/fixtures/" in path or "/vendor/" in path:
                continue
            blocks = list(long_blocks(git("cat-file", "blob", new).split("\n"), pattern))
            added = added_lines(old, new) if blocks and old else None
            for first, last in blocks:
                if added is None or added.intersection(range(first, last + 1)):
                    found += 1
                    print(
                        f"::error file={path},line={first}::comment block of {last - first + 1} lines; "
                        f"the limit is {MAX_LINES}. Say it with a name, a type or a check, "
                        f"or cut it to the constraint the code cannot show."
                    )
    except subprocess.CalledProcessError as exc:
        reason = exc.stderr.decode("utf-8", "replace").strip()
        print(f"::error::comment-blocks: git failed: {reason}")
        return 2
    print(f"comment-blocks: {found} long blocks touched by {args.base[:12]}..{args.head}")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
