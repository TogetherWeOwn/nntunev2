#!/usr/bin/env python3
"""M1 exit traceability gate: the matrix must cite every e2e spec."""

import argparse
import re
import sys
from pathlib import Path

NON_TEST_QUOTES = frozenset(
    {
        "Activation progression",
        "Evidence",
        "Staging promotion checklist",
        "Future Worker deploy lanes: required rollback evidence",
    }
)

# `  [staging] › health.spec.ts:19:3 › describe chain › test title`
# Playwright may emit the path relative to the e2e root with a `tests/`
# prefix (`tests/health.spec.ts:19:3`); accept both, capture the filename.
LIST_LINE = re.compile(
    r"^\s*(?:\[[^\]]+\]\s*›\s*)?(?:tests/)?([\w][\w.-]*\.spec\.ts):\d+:\d+\s*›\s*(.+?)\s*$"
)
TOTAL_LINE = re.compile(r"^Total:\s*(\d+) tests? in (\d+) files?\s*$")

BACKTICK_SPAN = re.compile(r"`([^`]+)`")
SPEC_CITE = re.compile(r"(?:e2e/tests/)?([\w][\w.-]*\.spec\.ts)(?::\d+)?")
LINE_SUFFIX = re.compile(r"^(.+?):\d+$")
QUOTED_SPAN = re.compile(r'"([^"\n]+)"')

MAX_TITLES_PER_UNCITED_FILE = 5


class TraceabilityError(Exception):
    pass


def strip_fences(text):
    kept = []
    in_fence = False
    for line in text.splitlines():
        if line.lstrip().startswith("```"):
            in_fence = not in_fence
            continue
        if not in_fence:
            kept.append(line)
    return "\n".join(kept)


def normalize(title):
    return " ".join(title.split())


def parse_list_output(text, source="<list-output>"):
    files = {}
    total = None
    for line in text.splitlines():
        match = LIST_LINE.match(line)
        if match:
            spec, chain = match.group(1), match.group(2)
            leaf = normalize(chain.split("›")[-1])
            files.setdefault(f"e2e/tests/{spec}", []).append(leaf)
            continue
        if line.lstrip().startswith("Total:"):
            match = TOTAL_LINE.fullmatch(line.strip())
            if not match or total is not None:
                raise TraceabilityError(f"{source}: malformed or duplicate Total line")
            try:
                total = (int(match.group(1)), int(match.group(2)))
            except ValueError as exc:
                raise TraceabilityError(f"{source}: invalid Total counts") from exc
    if not files:
        raise TraceabilityError(
            f"{source}: parsed zero tests; "
            "is this really `npm run e2e:list` output?"
        )
    if total is not None and total != (
        sum(len(titles) for titles in files.values()),
        len(files),
    ):
        raise TraceabilityError(
            f"{source}: Total line says {total[0]} tests in {total[1]} files "
            f"but {sum(len(t) for t in files.values())} titles "
            f"in {len(files)} files were parsed; "
            "the --list format may have changed"
        )
    return files, total


def parse_matrix(text):
    prose = strip_fences(text)
    spec_files, other_paths, titles = set(), set(), set()
    paragraphs = re.split(r"\n\s*\n", prose)
    for paragraph in paragraphs:
        joined = " ".join(paragraph.splitlines())
        for span in BACKTICK_SPAN.findall(joined):
            compact = re.sub(r"\s+", "", span)
            spec = SPEC_CITE.fullmatch(compact)
            if spec:
                spec_files.add(f"e2e/tests/{spec.group(1)}")
                continue
            path = LINE_SUFFIX.sub(r"\1", compact)
            if (
                path.startswith("e2e/")
                and "*" not in path
                and not path.endswith("/")
                and "." in path.rsplit("/", 1)[-1]
            ):
                other_paths.add(path)
        for span in QUOTED_SPAN.findall(joined):
            candidate = normalize(span)
            if candidate:
                titles.add(candidate)
    return spec_files, other_paths, titles


def check(root, matrix_path, list_text):
    try:
        matrix_text = matrix_path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        raise TraceabilityError(f"{matrix_path}: cannot read matrix ({exc})") from exc
    listed, _ = parse_list_output(list_text)
    cited_specs, cited_paths, cited_titles = parse_matrix(matrix_text)
    listed_titles = {title for titles in listed.values() for title in titles}

    drifts = []
    for spec in sorted(set(listed) - cited_specs):
        sample = ", ".join(f"{t!r}" for t in listed[spec][:MAX_TITLES_PER_UNCITED_FILE])
        extra = (
            f" (+{len(listed[spec]) - MAX_TITLES_PER_UNCITED_FILE} more)"
            if len(listed[spec]) > MAX_TITLES_PER_UNCITED_FILE
            else ""
        )
        drifts.append(
            f"uncited spec file {spec} ({len(listed[spec])} tests: "
            f"{sample}{extra}); cite it in the matrix"
        )
    for spec in sorted(cited_specs - set(listed)):
        drifts.append(
            f"stale spec citation {spec}: cited in the matrix but absent "
            "from `e2e:list` output (moved, renamed, or deleted)"
        )
    for path in sorted(cited_paths):
        try:
            target = (root / path).resolve()
            inside = target.is_relative_to(root.resolve() / "e2e")
            exists = inside and target.is_file()
        except (OSError, RuntimeError, ValueError) as exc:
            raise TraceabilityError(f"cannot resolve cited path {path!r}") from exc
        if not exists:
            drifts.append(
                f"stale path citation `{path}`: cited in the matrix but "
                + ("missing on disk" if inside else "outside the e2e tree")
            )
    for title in sorted(cited_titles):
        if title in listed_titles or title in NON_TEST_QUOTES:
            continue
        drifts.append(
            f'stale title citation "{title}": cited in the matrix but no '
            "`e2e:list` test carries that title (retitled?)"
        )
    return drifts


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    parser.add_argument("--root", default=".", help="repo root (default: cwd)")
    parser.add_argument(
        "--matrix",
        default="docs/m1-exit-traceability.md",
        help="matrix path, relative to --root unless absolute",
    )
    parser.add_argument(
        "--list-output",
        required=True,
        help="captured `npm run e2e:list` output "
        "(relative to --root unless absolute)",
    )
    args = parser.parse_args(argv)
    root = Path(args.root)
    matrix = Path(args.matrix)
    list_output = Path(args.list_output)
    if not matrix.is_absolute():
        matrix = root / matrix
    if not list_output.is_absolute():
        list_output = root / list_output
    try:
        list_text = list_output.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        print(f"::error::traceability: cannot read list output ({exc})")
        return 2
    try:
        drifts = check(root, matrix, list_text)
    except TraceabilityError as exc:
        print(f"::error::traceability: {exc}")
        return 2
    for drift in drifts:
        print(f"::error::traceability: {drift}")
    listed, _total = parse_list_output(list_text)
    print(
        f"traceability: checked {len(listed)} spec files "
        f"({sum(len(t) for t in listed.values())} tests) "
        f"against {matrix}, {len(drifts)} drifts"
    )
    return 1 if drifts else 0


if __name__ == "__main__":
    sys.exit(main())
