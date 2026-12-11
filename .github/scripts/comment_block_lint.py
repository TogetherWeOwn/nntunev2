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
FILE = re.compile(r"^\+\+\+ b/(.+)$")


def git(*args):
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout


def added_lines(base, head):
    added = {}
    current = None
    for line in git("diff", "-U0", "--no-color", "--diff-filter=AM", base, head).splitlines():
        match = FILE.match(line)
        if match:
            current = match.group(1)
            continue
        match = HUNK.match(line)
        if match and current:
            start = int(match.group(1))
            count = int(match.group(2)) if match.group(2) is not None else 1
            added.setdefault(current, set()).update(range(start, start + count))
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
        added = added_lines(args.base, args.head)
        found = 0
        for path, new_lines in sorted(added.items()):
            pattern = COMMENT.get("." + path.rsplit(".", 1)[-1])
            if pattern is None or path.startswith("migrations/") or "/fixtures/" in path or "/vendor/" in path:
                continue
            lines = git("show", f"{args.head}:{path}").splitlines()
            for first, last in long_blocks(lines, pattern):
                if new_lines.intersection(range(first, last + 1)):
                    found += 1
                    print(
                        f"::error file={path},line={first}::comment block of {last - first + 1} lines; "
                        f"AGENTS.md allows {MAX_LINES}. Say it with a name, a type or a check, "
                        f"or cut it to the constraint the code cannot show."
                    )
    except subprocess.CalledProcessError as exc:
        print(f"::error::comment-blocks: git failed: {exc.stderr.strip()}")
        return 2
    print(f"comment-blocks: {found} long blocks touched by {args.base[:12]}..{args.head}")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
