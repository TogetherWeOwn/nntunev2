#!/usr/bin/env python3
import argparse
import json
import re
import sys
import tomllib
from pathlib import Path

SKIP_DIRS = frozenset({
    ".git", "node_modules", "target", ".wrangler", ".svelte-kit",
    "build", "dist", ".output", "test-results", "playwright-report",
    "__pycache__",
})

ECOSYSTEM_RE = re.compile(
    r"""^[ \t]*-[ \t]*package-ecosystem:[ \t]*["']?([^"'#\s]+)"""
)
DIRECTORY_RE = re.compile(
    r"""^[ \t]*directory:[ \t]*["']?([^"'#\s]+)"""
)
FROM_RE = re.compile(r"^\s*FROM[\t\v\f\r ]+(.+)$", re.IGNORECASE)
FROM_STAGE_RE = re.compile(
    r"[ \t]+AS[ \t]+([A-Za-z][A-Za-z0-9_.-]*)[ \t]*(#.*)?$", re.IGNORECASE
)
FROM_DIGEST_RE = re.compile(r"[^@\s]+:[^/:@\s]+@sha256:[0-9a-f]{64}")
_CONT_RE = re.compile(r"(?:[^\\]\\|^\\\\)[ \t]*$")
_COMMENT_RE = re.compile(r"^\s*#")
_HEREDOC_INSTR_RE = re.compile(
    r"^\s*(?:ONBUILD[\t\v\f\r ]+)?(?:RUN|COPY|ADD)[\t\v\f\r ]+(.*)$",
    re.IGNORECASE,
)
_HEREDOC_WORD_RE = re.compile(r"^\d*<<(-?)([^<]+)$")
_HEREDOC_LONE_RE = re.compile(r"^\d*<<$")
_HEREDOC_GAP_RE = re.compile(r"[ \t\r]+")


def _strip_continuation(line):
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


def _heredoc_openers(logical):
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


def fail_input(message):
    print(f"dependabot-coverage: input error: {message}", file=sys.stderr)
    return 2


def normalize_directory(directory):
    directory = directory.strip()
    if not directory.startswith("/"):
        directory = "/" + directory
    if len(directory) > 1:
        directory = directory.rstrip("/")
    return directory


VERSION_RE = re.compile(r"""^[ \t]*version:[ \t]*["']?2["']?[ \t]*(#.*)?$""")
UPDATES_RE = re.compile(r"""^[ \t]*updates:[ \t]*(#.*)?$""")
ROOT_LOCK_RE = re.compile(r"(?<![/\w])Cargo\.lock")


def validate_dependabot_structure(text):
    has_version = any(VERSION_RE.match(line) for line in text.splitlines())
    has_updates = any(UPDATES_RE.match(line) for line in text.splitlines())
    if not has_version:
        return "dependabot.yml is missing 'version: 2'"
    if not has_updates:
        return "dependabot.yml is missing 'updates:'"
    return None


def parse_dependabot_entries(text):
    entries = set()
    ecosystem = None
    for line in text.splitlines():
        eco = ECOSYSTEM_RE.match(line)
        if eco:
            ecosystem = eco.group(1).strip().strip("\"'")
            continue
        d = DIRECTORY_RE.match(line)
        if d and ecosystem:
            entries.add((ecosystem, normalize_directory(d.group(1))))
            ecosystem = None
    return entries


def header_comment(text):
    lines = []
    for line in text.splitlines():
        if line.startswith("#"):
            lines.append(line)
        elif not line.strip():
            continue
        else:
            break
    return "\n".join(lines)


def repo_relative(path, root):
    return "/" + path.relative_to(root).as_posix()


def walk_manifests(root, filename):
    found = set()
    for candidate in root.rglob(filename):
        try:
            rel = candidate.relative_to(root)
        except ValueError:
            continue
        if any(part in SKIP_DIRS for part in rel.parts):
            continue
        parent = candidate.parent
        if parent == root:
            found.add("/")
        else:
            found.add("/" + parent.relative_to(root).as_posix())
    return found


GLOB_CHARS = frozenset("*?[]{}!")


def read_root_workspace(root):
    try:
        data = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    except FileNotFoundError:
        return None, "root Cargo.toml not found"
    except (ValueError, OSError) as exc:
        return None, f"root Cargo.toml unreadable: {exc}"
    workspace = data.get("workspace", {})
    if not isinstance(workspace, dict):
        return None, "root Cargo.toml [workspace] is not a table"
    members = workspace.get("members", [])
    exclude = workspace.get("exclude", [])
    if not isinstance(members, list):
        return None, "root Cargo.toml workspace.members is not a list"
    if not isinstance(exclude, list):
        return None, "root Cargo.toml workspace.exclude is not a list"
    for field, entries in (("members", members), ("exclude", exclude)):
        for entry in entries:
            if (not isinstance(entry, str) or not entry.strip()
                    or "\\" in entry or "\0" in entry
                    or Path(entry).is_absolute() or ".." in Path(entry).parts):
                return None, f"root Cargo.toml workspace.{field} has invalid path {entry!r}"
    for entry in members:
        if isinstance(entry, str) and any(c in GLOB_CHARS for c in entry):
            return None, (
                f"root Cargo.toml workspace.members contains a glob {entry!r}: "
                "expand it to literal paths so the coverage check can resolve it"
            )
    return {"members": members, "exclude": exclude}, None


def standalone_crate_dirs(root):
    workspace, err = read_root_workspace(root)
    if err is not None:
        return None, err
    dirs = set()
    for entry in workspace["exclude"]:
        if (root / entry / "Cargo.toml").is_file():
            dirs.add(normalize_directory(entry))
    members = {normalize_directory(entry) for entry in workspace["members"]}
    for manifest_dir in walk_manifests(root, "Cargo.toml"):
        if manifest_dir == "/":
            continue
        if manifest_dir in members:
            continue
        dirs.add(manifest_dir)
    return dirs, None


def expected_entries(root):
    standalone, err = standalone_crate_dirs(root)
    if err is not None:
        return None, err
    expected = {("cargo", "/")}
    expected |= {("cargo", d) for d in standalone}
    expected |= {("docker", d) for d in walk_manifests(root, "Dockerfile")}
    expected |= {("npm", d) for d in walk_manifests(root, "package.json")}
    if (root / ".github" / "workflows").is_dir():
        expected.add(("github-actions", "/"))
    return expected, None


def walk_dockerfiles(root):
    found = []
    for candidate in root.rglob("Dockerfile"):
        try:
            rel = candidate.relative_to(root)
        except ValueError:
            continue
        if any(part in SKIP_DIRS for part in rel.parts):
            continue
        found.append(rel.as_posix())
    return sorted(found)


def _physical_lines(text):
    lines = [chunk.rstrip("\r") for chunk in text.split("\n")]
    if lines and lines[-1] == "":
        lines.pop()
    return lines


def unpinned_from_refs(text):
    if text.startswith("\ufeff"):
        text = text[1:]
    problems = []
    stages = set()
    pending = []
    physical = _physical_lines(text)
    i = 0
    while i < len(physical):
        if pending:
            name, chomp = pending[0]
            candidate = physical[i].lstrip("\t") if chomp else physical[i]
            if candidate == name:
                pending.pop(0)
            i += 1
            continue
        first = physical[i].lstrip()
        if first.startswith("#") or first == "":
            i += 1
            continue
        lineno = i + 1
        content, continued = _strip_continuation(first)
        chunks = [content]
        while continued:
            i += 1
            if i >= len(physical):
                break
            nxt = physical[i]
            if _COMMENT_RE.match(nxt) or nxt.strip() == "":
                continue
            content, continued = _strip_continuation(nxt)
            chunks.append(content)
        i += 1
        logical = "".join(chunks)
        match = FROM_RE.match(logical)
        if match:
            rest = match.group(1).strip()
            staged = FROM_STAGE_RE.search(rest)
            stage_name = None
            if staged:
                stage_name = staged.group(1).lower()
                rest = rest[:staged.start()].strip()
            tokens = rest.split()
            ref = next((t for t in tokens if not t.startswith("--")), "")
            ref = ref.split("#", 1)[0].strip()
            if not ref:
                problems.append((lineno, logical.strip()))
            elif ref.lower() != "scratch" and ref.lower() not in stages:
                if not FROM_DIGEST_RE.fullmatch(ref):
                    problems.append((lineno, ref))
            if stage_name is not None:
                stages.add(stage_name)
        for name, chomp in _heredoc_openers(logical):
            pending.append((name, chomp))
    return problems


def tracked_lockfiles(root):
    locks = []
    for candidate in root.rglob("Cargo.lock"):
        try:
            rel = candidate.relative_to(root)
        except ValueError:
            continue
        if any(part in SKIP_DIRS for part in rel.parts):
            continue
        locks.append(rel.as_posix())
    return sorted(locks)


def gitignore_negations(root):
    try:
        text = (root / ".gitignore").read_text(encoding="utf-8")
    except FileNotFoundError:
        return None
    negated = set()
    for line in text.splitlines():
        line = line.strip()
        if line.startswith("!"):
            negated.add(line[1:].lstrip("/"))
    return negated


def check_coverage(root):
    try:
        text = (root / ".github" / "dependabot.yml").read_text(encoding="utf-8")
    except FileNotFoundError:
        return None, "dependabot.yml not found: .github/dependabot.yml"
    except OSError as exc:
        return None, f"dependabot.yml unreadable: {exc}"
    struct_err = validate_dependabot_structure(text)
    if struct_err is not None:
        return None, struct_err
    actual = parse_dependabot_entries(text)
    expected, err = expected_entries(root)
    if err is not None:
        return None, err
    drift = []
    for ecosystem, directory in sorted(expected):
        if (ecosystem, directory) not in actual:
            drift.append(
                f"missing {ecosystem} entry for directory {directory!r} "
                f"(add it to .github/dependabot.yml)"
            )
    resolved_root = root.resolve()
    for ecosystem, directory in sorted(actual):
        if ecosystem != "cargo":
            continue
        if directory == "/":
            continue
        manifest = root / directory.lstrip("/") / "Cargo.toml"
        if ".." in manifest.relative_to(root).parts or not manifest.resolve().is_relative_to(resolved_root):
            drift.append(f"cargo entry directory {directory!r} escapes the repository")
        elif not manifest.is_file():
            drift.append(
                f"stale cargo entry for directory {directory!r} "
                f"(no Cargo.toml there)"
            )
    for dockerfile in walk_dockerfiles(root):
        try:
            docker_text = (root / dockerfile).read_bytes().decode("utf-8")
        except OSError as exc:
            return None, f"{dockerfile} unreadable: {exc}"
        for lineno, ref in unpinned_from_refs(docker_text):
            drift.append(
                f"{dockerfile}:{lineno}: external FROM {ref!r} lacks a "
                f"tag@sha256 pin (Dependabot cannot track it)"
            )
    header = header_comment(text)
    locks = tracked_lockfiles(root)
    for lock in locks:
        if lock == "Cargo.lock":
            named = ROOT_LOCK_RE.search(header) is not None
        else:
            named = lock in header
        if not named:
            drift.append(
                f"lockfile {lock} not named in the dependabot.yml header "
                f"(update the Lockfiles comment)"
            )
    negated = gitignore_negations(root)
    if negated is None:
        return None, "root .gitignore not found"
    for lock in locks:
        if lock not in negated:
            drift.append(
                f"lockfile {lock} not negated back into tracking in "
                f".gitignore (add '!/{lock}')"
            )
    for lock in locks:
        if lock == "Cargo.lock":
            continue
        lock_dir = "/" + lock.rsplit("/", 1)[0]
        if ("cargo", lock_dir) not in actual:
            drift.append(
                f"tracked lockfile {lock} has no cargo entry for {lock_dir!r}"
            )
    return drift, None


def main(argv):
    parser = argparse.ArgumentParser(
        description="Fail when a manifest directory lacks a Dependabot entry."
    )
    parser.add_argument("--root", default=".")
    args = parser.parse_args(argv)
    root = Path(args.root)
    drift, err = check_coverage(root)
    if err is not None:
        return fail_input(err)
    if drift:
        for item in drift:
            print(f"dependabot-coverage: drift: {item}")
        print(f"dependabot-coverage: DRIFT ({len(drift)} problem(s))")
        return 1
    print("dependabot-coverage: OK")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
