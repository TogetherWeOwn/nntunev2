"""Plan CI coverage once from the actual Actions checkout comparison."""

import json
import os
from pathlib import Path, PurePosixPath
import re
import subprocess
import sys


WEB = {"web-checks", "web-build", "web-e2e", "history-fixture"}
RELEASE = {"worker-wasm-budget", "worker-tools", "worker-release-builds"}
WORKERS = {"api", "ingest", "mb", "repair", "stream", "transcode", "youtube"}
# Worker suites share Cargo path dependencies, source and SQL fixtures, and
# wire contracts. Keep the backend together for shared or unknown inputs.
BACKEND = {
    "api", "api-migrations", "mb-import", "mb-import-etl", "repair-container",
    "rust-ingest", "rust-mb", "rust-repair", "rust-test", "rust-transcode",
    "rust-wasm", "transcode-container",
} | RELEASE
# API implementation and test files do not build into the isolated NNTP,
# repair, transcode or mirror import suites. Keep the workspace, MB and ingest
# lanes for cross-Worker contracts, and keep the PostgreSQL and release suites.
API_LOCAL = BACKEND - {
    "rust-repair", "repair-container", "rust-transcode",
    "transcode-container", "mb-import", "mb-import-etl",
}
# The pooler smoke test has no checkout and consumes only its workflow block
# and pinned external inputs. Main still rehearses it on the actual runner.
SELECTABLE = WEB | BACKEND | {"billing-pool-fixture"}
# Protected pushes also publish the staging API candidate and prime caches.
MAIN_ALWAYS = {"billing-pool-fixture", "worker-tools", "worker-release-builds"}
# A selected suite also needs the suites it waits on, or Actions skips it.
# Browser suites wait on web-checks (~1.5 min), so a failing fast suite or a
# superseding push stops them before they start. Backend suites start at once:
# waiting on rust-test (~5 min) put it on the critical path of every run.
FAST_GATED = {
    "web-checks": {"web-e2e", "history-fixture"},
}
NEEDS = {"web-e2e": {"web-build"}, "worker-release-builds": {"worker-tools"}}
# Tool preparation reads no PR text and only feeds suites that still wait on
# public-text, so it overlaps that gate instead of lengthening the release path.
EARLY_START = {"worker-tools"}
for _gate, _heavy in FAST_GATED.items():
    for _job in _heavy:
        NEEDS.setdefault(_job, set()).add(_gate)
WORKFLOW = ".github/workflows/ci.yml"
# The planner itself always selects full coverage. ci.yml changes are planned
# per job by workflow_jobs.
FULL = {
    ".github/scripts/ci_coverage.py", ".github/scripts/test_ci_coverage.py",
    ".github/scripts/migrations_base.py",
    ".github/scripts/ci_main_reuse.py", ".github/scripts/test_ci_main_reuse.py",
}
# Jobs that plan, gate or aggregate the run. Changing them selects full coverage.
CONTROL = {"ci-commits", "public-text", "ci-ok"}
# Suites whose own tests read ci.yml. test_ci_coverage.py pins this set.
CI_READERS = {"rust-test", "worker-release-builds"}
# Support files read by web jobs in ci.yml. test_ci_coverage.py pins this list
# against every repository path those jobs name.
WEB_SUPPORT = (
    "ci/production-maintenance/", "ci/locked-wrangler/",
    ".github/scripts/archive_staging_web.sh",
    ".github/scripts/check_web_bundle_budget.py",
    ".github/scripts/test_check_web_bundle_budget.py",
    ".github/scripts/check_web_initial_js.py",
    ".github/scripts/test_check_web_initial_js.py",
)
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
    if path in {"LICENSE", "README.md", "ROADMAP.md"} or re.fullmatch(
        rf"docs/{PATH}\.(md|rst)", path
    ):
        return "documentation/metadata", set()
    if path in FULL:
        return "full", SELECTABLE
    # SvelteKit route segments use +, [], () and @ in file and directory names.
    if re.fullmatch(r"apps/web/(src|tests|static)/(?:[^/]+/)*[^/]+", path):
        return "apps/web", WEB
    if path in {"apps/web/package.json", "apps/web/pnpm-lock.yaml"}:
        return "web dependencies and Worker upload tooling", WEB | {"worker-release-builds"}
    # The staging harness is linted by e2e-lint on every run. Web suites add
    # the helpers apps/web reaches through web_inputs.
    if re.fullmatch(rf"e2e/{PATH}", path):
        return "e2e", set()
    if re.fullmatch(rf"workers/api/(src|tests)/{PATH}\.(rs|cjs|py)", path):
        return "API implementation and tests", API_LOCAL
    worker = re.fullmatch(rf"workers/([a-z]+)/{PATH}", path)
    if worker and worker[1] in WORKERS:
        return f"workers/{worker[1]}", BACKEND
    if re.fullmatch(rf"(crates|containers)/{PATH}", path) or path in {
        "Cargo.toml", "Cargo.lock", "deny.toml",
    }:
        return "rust", BACKEND
    if path == "migrations/manifest.toml" or re.fullmatch(r"migrations/[0-9]+_[a-z0-9_]+\.sql", path):
        return "migrations", BACKEND
    # Workflow scripts, fixtures and release tooling. Web jobs name theirs.
    if re.fullmatch(
        rf"(\.github/(scripts|fixtures|workflows)|ci|scripts|bin|ops|config|workers/observability)/{PATH}"
        rf"|\.github/{COMPONENT}\.(yml|json)",
        path,
    ):
        web = WEB if path.startswith(WEB_SUPPORT) else set()
        return "support", BACKEND | web
    # Includes fixtures, web package files and locks, root tooling and new areas.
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


def workflow_blocks(text):
    """Split ci.yml into its header and one text block per top-level job."""
    header, marker, body = text.partition("\njobs:\n")
    if not marker:
        raise ValueError("ci.yml has no jobs mapping")
    blocks, name = {"": header}, None
    for line in body.splitlines(keepends=True):
        job = re.fullmatch(r"  ([A-Za-z0-9_-]+):[ \t]*(?:#[^\n]*)?\n?", line)
        # Only job keys and comments may sit at or below two spaces after jobs:.
        if not job and line.strip() and not line.lstrip().startswith("#") and not line.startswith("   "):
            raise ValueError("unexpected ci.yml jobs content")
        if job:
            name = job[1]
            if name in blocks:
                raise ValueError("duplicate ci.yml job")
            blocks[name] = ""
        elif name is None:
            if line.strip() and not line.lstrip().startswith("#"):
                raise ValueError("unexpected ci.yml jobs content")
            blocks[""] += line
            continue
        blocks[name] += line
    return blocks


def workflow_jobs(base, tested, root):
    """Suites to run for a ci.yml change, compared job by job."""
    texts = []
    for commit in (base, tested):
        shown = subprocess.run(
            ["git", "--no-replace-objects", "show", f"{commit}:{WORKFLOW}"],
            capture_output=True, timeout=30, cwd=root,
        )
        texts.append(workflow_blocks(shown.stdout.decode("utf-8")) if shown.returncode == 0 else None)
    if None in texts:
        return SELECTABLE
    before, after = texts
    changed = {name for name in before.keys() | after.keys() if before.get(name) != after.get(name)}
    # Anchors defined in one job reach other jobs through aliases. Shell
    # operators such as && and 2>&1 are not anchors.
    anchors = re.compile(r"(?<![&\w>])&[^\s,\[\]{}&>|;)\"']")
    if "" in changed or changed & CONTROL or any(
        anchors.search(blocks.get(name, "")) for name in changed for blocks in texts
    ):
        return SELECTABLE
    # Jobs outside SELECTABLE run on every ready pull request already.
    return changed & SELECTABLE | CI_READERS


def plan(event, base, tested, root=None, draft=False, main_green=False, evidence=None):
    """Return (complete, areas, skip, mode) for one run."""
    if event == "schedule" and main_green:
        return True, {"redundant nightly (HEAD already passed ci-ok)"}, sorted(SELECTABLE), "redundant"
    if event == "push" and evidence and evidence["mode"] == "reuse":
        return True, {"tree-identical PR CI"}, sorted(SELECTABLE - MAIN_ALWAYS), "reuse"
    scoped = event == "push" and evidence and evidence["mode"] == "scoped"
    if event != "pull_request" and not scoped:
        return True, {"full"}, [], "full"
    if event == "pull_request" and draft:
        return True, {"draft (heavy lanes deferred until ready for review)"}, sorted(SELECTABLE), "draft"
    mode = "scoped" if scoped else "pr"
    if scoped:
        base = evidence["source_sha"]
    try:
        paths = changed_paths(base, tested, root)
        if not paths or None in paths:
            return True, {"full"}, [], mode
        areas, jobs, prose = set(), set(), []
        reach = None
        for path in paths:
            area, applies = consumers(path)
            if path == WORKFLOW:
                area, applies = "workflow", workflow_jobs(base, tested, root)
            areas.add(area)
            jobs.update(applies)
            if area == "documentation/metadata":
                prose.append(path)
            if not WEB <= jobs and area != "documentation/metadata":
                reach = web_inputs(tested, root) if reach is None else reach
                if reaches(path, reach):
                    areas.add("reached from apps/web")
                    jobs.update(WEB)
        if jobs != SELECTABLE and prose and referenced_prose(prose, base, tested, root):
            return True, areas | {"referenced documentation (full)"}, [], mode
    except (OSError, ValueError, UnicodeDecodeError, subprocess.SubprocessError):
        if scoped:
            return True, {"unreadable tree comparison (full)"}, [], "full"
        return False, {"incomplete (full coverage required)"}, [], "pr"
    for job in list(jobs):
        jobs |= NEEDS.get(job, set())
    if scoped:
        jobs |= MAIN_ALWAYS
    return True, areas, sorted(SELECTABLE - jobs), mode


def main():
    event, base, tested, head = sys.argv[1:]
    draft = os.environ.get("CI_PR_DRAFT") == "true"
    main_green = os.environ.get("CI_MAIN_GREEN") == "true"
    evidence = json.loads(os.environ.get("CI_MAIN_EVIDENCE") or "null")
    complete, areas, skip, mode = plan(event, base, tested, draft=draft, main_green=main_green,
                                       evidence=evidence)
    with Path(os.environ["GITHUB_STEP_SUMMARY"]).open("a", encoding="utf-8") as summary:
        print("### CI coverage", file=summary)
        print(f"- Head `{head}`, tested `{tested}`, base `{base}`", file=summary)
        print(f"- Mode {mode}", file=summary)
        if mode == "scoped":
            print(f"- Compared against fully tested PR head `{evidence['source_sha']}`", file=summary)
        print(f"- Areas {', '.join(sorted(areas))}", file=summary)
        print(f"- Approved skips {', '.join(skip) or 'none'}", file=summary)
    print(f"complete={str(complete).lower()}")
    print(f"skip={json.dumps(skip, separators=(',', ':'))}")
    print(f"mode={mode}")


if __name__ == "__main__":
    main()
