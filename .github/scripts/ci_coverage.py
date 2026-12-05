"""Plan CI coverage once from the actual Actions checkout comparison."""

import json
import os
from pathlib import Path, PurePosixPath
import re
import subprocess
import sys


WEB = {"web-checks", "web-build", "web-e2e", "web-a11y", "history-fixture"}
RELEASE = {"worker-wasm-budget", "worker-release-builds"}
API = {"api", "api-migrations", "e2e-lint", "rust-ingest", "rust-mb", "rust-test"} | RELEASE
MIRROR = {"mb-import", "mb-import-etl", "rust-mb", "rust-test"}
# Keep the suites that read another Worker's sources or run a shared contract.
# API and Ingest compile together and share SQL; MB and the workspace read
# their wire contracts. Ingest reads Stream vectors and Repair deadlines.
# The Stream Wasm test imports Ingest fixtures. Offline E2E tests check API,
# Ingest and Stream contracts and the MB import image. The API Postgres retry
# suite runs the Stream meter batch emitter.
AREAS = {
    "workers/api": API,
    "workers/ingest": API | {"rust-wasm"},
    "workers/mb": MIRROR | RELEASE,
    "workers/repair": {"repair-container", "rust-repair", "rust-ingest", "rust-mb"} | RELEASE,
    "workers/stream": {"api-migrations", "e2e-lint", "rust-ingest", "rust-mb", "rust-test", "rust-wasm"} | RELEASE,
    "workers/transcode": {"rust-transcode", "transcode-container"} | RELEASE,
    "workers/youtube": {"rust-test", "rust-wasm", "worker-wasm-budget"},
    "workers/observability": {"tail-projection"},
    "containers/repair": {"repair-container", "rust-test", "rust-repair"} | RELEASE,
    "containers/transcode": {"transcode-container", "rust-test", "rust-transcode"} | RELEASE,
    "containers/mb-import": MIRROR | {"e2e-lint"},
    "containers/genre-extract": {"mb-import-etl"},
    "containers/genre-mirror": {"mb-import-etl"},
    "e2e": {"e2e-lint"},
}
# These jobs join PR selection while retaining their scheduled coverage.
PR_ONLY_GATES = {"cargo-deny", "database-bootstrap-fixture", "e2e-lint", "tail-projection"}
SELECTABLE = WEB | {"billing-pool-fixture"} | PR_ONLY_GATES | set().union(*AREAS.values())
# A selected suite also needs the suites it waits on, or Actions skips it.
# Browser suites wait on web-checks (~1.5 min), so a failing fast suite or a
# superseding push stops them before they start. Backend suites start at once:
# waiting on rust-test (~5 min) put it on the critical path of every run.
FAST_GATED = {
    "web-checks": {"web-e2e", "web-a11y", "history-fixture"},
}
NEEDS = {"web-e2e": {"web-build"}}
for _gate, _heavy in FAST_GATED.items():
    for _job in _heavy:
        NEEDS.setdefault(_job, set()).add(_gate)
COMPONENT = r"[A-Za-z0-9][A-Za-z0-9_.-]*"
PATH = rf"(?:{COMPONENT}/)*{COMPONENT}"
SHA = re.compile(r"(?!0{40}$)[0-9a-f]{40}")
CODE = (".ts", ".mts", ".cts", ".js", ".mjs", ".cjs", ".svelte", ".tsx", ".jsx")
# Relative string literals, including file:/link: package specifiers and
# template literals up to their first substitution.
LITERAL = re.compile(
    r"""(?P<q>['"`])(?:(?:file|link|portal):)?(?P<path>\.\.?/[^'"`\s]*?)(?P<tpl>\$\{[^'"`]*)?(?P=q)""")


def consumers(path):
    """Return the area and the suites that consume one changed path."""
    if path == "docs/m1-exit-traceability.md":
        return "e2e", AREAS["e2e"]
    if path in {"LICENSE", "README.md", "ROADMAP.md"} or re.fullmatch(
        rf"docs/{PATH}\.(md|rst)", path, flags=re.IGNORECASE
    ):
        return "documentation/metadata", set()
    name = path.rsplit("/", 1)[-1]
    if re.fullmatch(r".+\.lock|pnpm-lock\.yaml|(?:package-lock|npm-shrinkwrap)\.json|bun\.lockb", name):
        return "lockfile", SELECTABLE
    # SvelteKit route segments use +, [], () and @ in file and directory names.
    if re.fullmatch(r"apps/web/(src|tests|static)/(?:[^/]+/)*[^/]+", path):
        # E2E lint checks the route inventory used by the post-deploy smoke test.
        suites = WEB | {"e2e-lint"} if path.startswith("apps/web/src/routes/") else WEB
        return "apps/web", suites
    if path == "apps/web/package.json":
        # E2E lint compares the Playwright version against the harness pin.
        return "web dependencies and Worker upload tooling", WEB | {"e2e-lint", "worker-release-builds"}
    area = "e2e" if path.startswith("e2e/") else "/".join(path.split("/")[:2])
    if path.startswith(area + "/") and area in AREAS and re.fullmatch(PATH, path):
        return area, AREAS[area] | ({"cargo-deny"} if name == "Cargo.toml" else set())
    # Shared root inputs, crates, migrations, .github and unclassified paths.
    return "full", SELECTABLE


def changed_paths(base, tested, root):
    if not SHA.fullmatch(base) or not SHA.fullmatch(tested):
        raise ValueError("missing or invalid comparison commits")
    raw = subprocess.run(
        ["git", "--no-replace-objects", "diff", "--raw", "-z", "--no-renames", "--no-ext-diff",
         "--no-textconv", "--ignore-submodules=none", base, tested, "--"],
        check=True, capture_output=True, timeout=30, cwd=root,
    ).stdout
    if not raw:
        return []
    *fields, terminator = raw.split(b"\0")
    if terminator or len(fields) % 2:
        raise ValueError("incomplete Git diff")

    paths = []
    for header, path in zip(fields[::2], fields[1::2]):
        modes = re.fullmatch(rb":([0-7]{6}) ([0-7]{6}) [0-9a-f]+ [0-9a-f]+ ([ADMT])", header)
        if not modes or not path:
            raise ValueError("invalid Git diff record")
        if not set(modes.groups()[:2]) <= {b"000000", b"100644"}:
            return [None]  # Executable files, symlinks and submodules require full CI.
        paths.append(path.decode("utf-8"))
    return paths


def referenced_prose(paths, base, tested, root):
    # Search names to catch relative paths as well as repository-root references.
    # A reference in either tree is sufficient, even if the prose was deleted.
    matches = subprocess.run(
        ["git", "--no-replace-objects", "grep", "-qF", "--no-textconv", "-f", "-", base, tested,
         "--", ":(exclude)*.md", ":(exclude)*.rst", ":(exclude,top)LICENSE"],
        input="\n".join(sorted({Path(path).name for path in paths})) + "\n",
        text=True, capture_output=True, timeout=30, cwd=root,
    )
    if matches.returncode not in (0, 1):
        matches.check_returncode()
    return matches.returncode == 0


def tree_files(tested, root):
    raw = subprocess.run(
        ["git", "--no-replace-objects", "ls-tree", "-r", "-z", "--full-tree", tested],
        check=True, capture_output=True, timeout=30, cwd=root,
    ).stdout
    files = {}
    for record in raw.split(b"\0")[:-1]:
        meta, path = record.split(b"\t", 1)
        mode, kind, oid = meta.split()
        if kind == b"blob":
            files[path.decode("utf-8")] = oid.decode()
    return files


def read_blobs(oids, root):
    if not oids:
        return {}
    out = subprocess.run(
        ["git", "--no-replace-objects", "cat-file", "--batch"],
        input=b"".join(oid.encode() + b"\n" for oid in oids),
        check=True, capture_output=True, timeout=60, cwd=root,
    ).stdout
    blobs, at = {}, 0
    for oid in oids:
        header_end = out.index(b"\n", at)
        name, kind, size = out[at:header_end].split()
        if name.decode() != oid or kind != b"blob":
            raise ValueError("unexpected Git object")
        start = header_end + 1
        blobs[oid] = out[start:start + int(size)].decode("utf-8", "replace")
        at = start + int(size) + 1
    return blobs


def web_inputs(tested, root):
    """Files and directories outside apps/web that the web tree reaches.

    Follows every literal relative reference (imports, ?raw assets, new URL,
    fs reads, globs and template prefixes) from apps/web through reached code.
    A missing target stays an input under its name, stem and directory, so
    deleting or renaming it still selects the web suites.
    """
    files = tree_files(tested, root)
    dirs = {str(parent) for path in files for parent in PurePosixPath(path).parents}
    reached, queue, scanned = set(), [p for p in files if p.startswith("apps/web/")], set()
    while queue:
        batch = [p for p in queue if p not in scanned and (p.startswith("apps/web/") or p.endswith(CODE))]
        scanned.update(batch)
        blobs = read_blobs(sorted({files[p] for p in batch}), root)
        queue = []
        for path in batch:
            for match in LITERAL.finditer(blobs[files[path]]):
                # Drop Vite asset queries; any other ? is a glob wildcard.
                literal = re.sub(r"\?(raw|url|inline|no-inline|worker|sharedworker|import)\b.*$", "",
                                 match["path"])
                fixed = re.split(r"[*?{\[]", literal, maxsplit=1)[0]
                # Globs and templates read a whole directory, never just its index file.
                whole = bool(match["tpl"]) or fixed != literal
                if whole:
                    literal = fixed.rsplit("/", 1)[0] or "."
                target = os.path.normpath(os.path.join(os.path.dirname(path), literal))
                if target.startswith("..") or target in {".", "apps/web"} or target.startswith("apps/web/"):
                    continue
                stem = target[:-3] if target.endswith((".js", ".ts")) else target
                found = [c for c in (target, *(stem + e for e in (".ts", ".tsx", ".js", ".jsx", ".mts", ".mjs",
                                                                  ".cts", ".cjs", ".svelte")),
                                     target + "/index.ts", target + "/index.js") if c in files and not whole]
                if found:
                    # The stem also covers a new sibling a resolver may prefer (.jsx before .ts).
                    reached.update(found + [stem])
                    queue.extend(found)
                elif target in dirs:
                    reached.add(target + "/")
                    queue.extend(p for p in files if p.startswith(target + "/"))
                else:
                    reached.update({target, stem, target + "/"})
    return reached


def reaches(path, reach):
    """True when path is reached, or configures how a reached file loads."""
    directory, name = os.path.split(path)
    config = re.fullmatch(r"package\.json|[jt]sconfig(\..+)?\.json", name) and any(
        r.startswith(directory + "/") if directory else True for r in reach)
    return bool(config or {path, os.path.splitext(path)[0]} & reach or any(
        path.startswith(d) for d in reach if d.endswith("/")))


def plan(event, base, tested, root=None, draft=False, main_green=False):
    """Return (complete, areas, skip, mode) for one run."""
    if event == "schedule" and main_green:
        return True, {"scheduled commit already passed ci-ok"}, sorted(SELECTABLE - PR_ONLY_GATES), "redundant"
    # Push, queue, dispatch and scheduled main runs always cover the full tree.
    if event != "pull_request":
        return True, {"full"}, [], "full"
    if draft:
        return True, {"draft (heavy lanes deferred until ready for review)"}, sorted(SELECTABLE), "draft"
    try:
        paths = changed_paths(base, tested, root)
        if not paths or None in paths:
            return True, {"full"}, [], "pr"
        areas, jobs, prose = set(), set(), []
        reach = None
        for path in paths:
            area, applies = consumers(path)
            areas.add(area)
            jobs.update(applies)
            if jobs == SELECTABLE:
                return True, areas, [], "pr"
            if area == "documentation/metadata":
                prose.append(path)
            if not WEB <= jobs and area != "documentation/metadata":
                reach = web_inputs(tested, root) if reach is None else reach
                if reaches(path, reach):
                    areas.add("reached from apps/web")
                    jobs.update(WEB)
        if jobs != SELECTABLE and prose and referenced_prose(prose, base, tested, root):
            return True, areas | {"referenced documentation (full)"}, [], "pr"
    except (OSError, ValueError, UnicodeDecodeError, subprocess.SubprocessError):
        return False, {"incomplete (full coverage required)"}, [], "pr"
    for job in list(jobs):
        jobs |= NEEDS.get(job, set())
    return True, areas, sorted(SELECTABLE - jobs), "pr"


def main():
    event, base, tested, head = sys.argv[1:]
    draft = os.environ.get("CI_PR_DRAFT") == "true"
    main_green = os.environ.get("CI_MAIN_GREEN") == "true"
    complete, areas, skip, mode = plan(event, base, tested, draft=draft, main_green=main_green)
    with Path(os.environ["GITHUB_STEP_SUMMARY"]).open("a", encoding="utf-8") as summary:
        print("### CI coverage", file=summary)
        print(f"- Head `{head}`, tested `{tested}`, base `{base}`", file=summary)
        print(f"- Mode {mode}", file=summary)
        print(f"- Areas {', '.join(sorted(areas))}", file=summary)
        print(f"- Approved skips {', '.join(skip) or 'none'}", file=summary)
    print(f"complete={str(complete).lower()}")
    print(f"skip={json.dumps(skip, separators=(',', ':'))}")
    print(f"mode={mode}")


if __name__ == "__main__":
    main()
