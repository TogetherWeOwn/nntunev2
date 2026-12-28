#!/usr/bin/env python3
"""Validate migration numbering, manifest metadata, checksums, drift, and headers."""

import argparse
import hashlib
import os
import re
import subprocess
import sys
import tomllib
from pathlib import Path

from apply_migration import ApplyError, sql_statements
from migration_history import HistoryError, edge_key, validate_history


MANIFEST = Path("migrations/manifest.toml")
MIGRATIONS = Path("migrations")
NUMBERED_SQL = re.compile(r"^(\d{4})_.+\.sql$")
NUMBER_PREFIX = re.compile(r"^(\d{4})_")
VALID_TARGETS = {"app", "mirror"}
SEARCH_PATH_CUTOFF = 30
SEARCH_PATH_HEADER = "SET search_path = public, pg_catalog;"
# Production's runtime login is granted table by table. Tables before 0084 were
# granted at launch, outside the migrations.
RUNTIME_GRANT_CUTOFF = 84
RUNTIME_ROLE = "nntune_launch_runtime"
SQL_COMMENT = re.compile(r"--[^\n]*|/\*.*?\*/", re.S)
CREATE_TABLE = re.compile(
    r"\bCREATE\s+(?:UNLOGGED\s+)?TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?([\w.\"]+)", re.I
)
DROP_TABLE = re.compile(r"\bDROP\s+TABLE\s+(?:IF\s+EXISTS\s+)?([\w.\",\s]+?)\s*(?:CASCADE|RESTRICT)?\s*;", re.I)
DROP_COLUMN = re.compile(
    r'(ALTER TABLE (?:IF EXISTS )?(?:ONLY )?\S+(?: \. \S+)?) DROP (?:COLUMN )?(?:IF EXISTS )?(\w+|"[^" ]+")(?: CASCADE| RESTRICT)?')
GRANT_ON = re.compile(r"\bGRANT\s[^;]*?\bON\s+(?:TABLE\s+)?([^;]*?)\s+TO\s+([^;]*);", re.I)


class GateError(Exception):
    pass


def git(root, *args, text=True):
    try:
        result = subprocess.run(
            ["git", "-C", str(root), *args],
            check=True,
            capture_output=True,
            text=text,
        )
    except (OSError, subprocess.CalledProcessError) as exc:
        detail = exc.stderr.strip() if isinstance(exc, subprocess.CalledProcessError) else str(exc)
        if isinstance(detail, bytes):
            detail = detail.decode("utf-8", errors="replace")
        raise GateError(f"git {' '.join(args)} failed: {detail}") from exc
    return result.stdout


def report(code, filename, detail):
    print(f"migrations-gate: {code}: {filename}: {detail}")


def strip_leading_trivia(text):
    """Remove leading blank lines, `--` line comments and `/* … */` blocks.

    PostgreSQL block comments nest, so depth is tracked: scanning stops at
    the `*/` that closes the outermost block, not the first one seen.
    """
    pos = 0
    length = len(text)
    while pos < length:
        if text[pos] in " \t\r\n\v\f":
            pos += 1
        elif text.startswith("--", pos):
            end = text.find("\n", pos)
            pos = length if end == -1 else end + 1
        elif text.startswith("/*", pos):
            depth = 1
            i = pos + 2
            while i < length and depth > 0:
                if text.startswith("/*", i):
                    depth += 1
                    i += 2
                elif text.startswith("*/", i):
                    depth -= 1
                    i += 2
                else:
                    i += 1
            if depth > 0:
                return ""
            pos = i
        else:
            break
    return text[pos:]


def has_search_path_header(data):
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError:
        return False
    return strip_leading_trivia(text.lstrip("\ufeff")).startswith(SEARCH_PATH_HEADER)


def load_manifest(root):
    path = root / MANIFEST
    try:
        if path.parent.is_symlink() or path.is_symlink() or not path.is_file():
            raise GateError(f"cannot read {MANIFEST}: expected a regular file in the migrations directory")
        data = tomllib.loads(path.read_text(encoding="utf-8"))
    except (OSError, UnicodeError, tomllib.TOMLDecodeError) as exc:
        raise GateError(f"cannot read {MANIFEST}: {exc}") from exc
    if "source_rename_history" in data:
        raise GateError("source_rename_history belongs on its final migration entry")
    entries = data.get("migration", [])
    if not isinstance(entries, list) or any(not isinstance(item, dict) for item in entries):
        raise GateError(f"{MANIFEST} must contain [[migration]] tables")
    for index, entry in enumerate(entries, start=1):
        if not all(key in entry for key in ("file", "target", "sha256")):
            raise GateError(f"{MANIFEST} entry {index} requires file, target, and sha256")
        if not all(isinstance(entry[key], str) for key in ("file", "target", "sha256")):
            raise GateError(f"{MANIFEST} entry {index} fields must be strings")
        filename = entry["file"]
        if Path(filename).name != filename or filename in {".", ".."}:
            raise GateError(f"{MANIFEST} entry {index} file must be a migration filename")
        renamed_from = entry.get("renamed_from", [])
        if not isinstance(renamed_from, list) or any(
            not isinstance(item, dict) for item in renamed_from
        ):
            raise GateError(
                f"{MANIFEST} entry {index} renamed_from must be a list of tables"
            )
        for alias in renamed_from:
            if not all(isinstance(alias.get(key), str) for key in ("file", "sha256")):
                raise GateError(
                    f"{MANIFEST} entry {index} renamed_from requires string file and sha256"
                )
            if Path(alias["file"]).name != alias["file"] or alias["file"] in {".", ".."}:
                raise GateError(
                    f"{MANIFEST} entry {index} renamed_from file must be a migration filename"
                )
    try:
        validate_history(entries)
    except HistoryError as exc:
        raise GateError(f"{MANIFEST}: {exc}") from exc
    return entries


def check_manifest(root):
    entries = load_manifest(root)
    migrations_dir = root / MIGRATIONS
    try:
        sql_paths = [
            path for path in migrations_dir.rglob("*")
            if path.is_file() and path.suffix.lower() == ".sql"
        ]
        symlink_paths = [path for path in migrations_dir.rglob("*") if path.is_symlink()]
    except OSError as exc:
        raise GateError(f"cannot list {MIGRATIONS}: {exc}") from exc
    symlink_files = {path.relative_to(migrations_dir).as_posix() for path in symlink_paths}
    sql_files = {
        path.relative_to(migrations_dir).as_posix()
        for path in sql_paths
        if not path.is_symlink()
    }

    manifest_files = set()
    numbers = {}
    previous_number = None
    violations = 0
    for filename in sorted(symlink_files):
        report("symlink", filename, "migration files must not be symlinks")
        violations += 1
    for entry in entries:
        filename = entry["file"]
        if filename in manifest_files:
            report("duplicate-entry", filename, "migration is listed more than once")
            violations += 1
            continue
        manifest_files.add(filename)

        match = NUMBERED_SQL.fullmatch(filename)
        if not match:
            report("out-of-order", filename, "filename must start with a four-digit number and underscore")
            violations += 1
        else:
            number = int(match.group(1))
            if number in numbers:
                report("duplicate-number", filename, f"number {number:04d} is already used by {numbers[number]}")
                violations += 1
            else:
                numbers[number] = filename
            if previous_number is not None and number < previous_number:
                report("out-of-order", filename, "manifest numbers must be strictly increasing")
                violations += 1
            previous_number = number

        if entry["target"] not in VALID_TARGETS:
            report("bad-target", filename, "target must be app or mirror")
            violations += 1

        path = migrations_dir / filename
        if path.is_symlink():
            continue
        if not path.is_file():
            report("missing-file", filename, "manifest entry has no matching SQL file")
            violations += 1
            continue
        try:
            checksum = hashlib.sha256(path.read_bytes()).hexdigest()
        except OSError as exc:
            raise GateError(f"cannot read {path}: {exc}") from exc
        if not re.fullmatch(r"[0-9a-f]{64}", entry["sha256"]) or entry["sha256"] != checksum:
            report("checksum", filename, "sha256 does not match the migration contents")
            violations += 1

    alias_owners = {}
    for entry in entries:
        for alias in entry.get("renamed_from", []):
            alias_file = alias["file"]
            if not NUMBERED_SQL.fullmatch(alias_file):
                report("bad-rename", alias_file, "renamed_from file must start with a four-digit number and underscore")
                violations += 1
            if not re.fullmatch(r"[0-9a-f]{64}", alias["sha256"]):
                report("bad-rename", alias_file, "renamed_from sha256 must be lowercase hex")
                violations += 1
            elif alias["sha256"] != entry["sha256"]:
                report("bad-rename", alias_file, "renamed_from sha256 must equal the entry sha256 (byte-identical renames only)")
                violations += 1
            if alias_file in manifest_files:
                report("bad-rename", alias_file, "renamed_from file is also a current migration")
                violations += 1
            if alias_file in alias_owners:
                report("bad-rename", alias_file, f"renamed_from file is already used by {alias_owners[alias_file]}")
                violations += 1
            else:
                alias_owners[alias_file] = entry["file"]

    for filename in sorted(sql_files - manifest_files):
        report("unlisted", filename, "SQL migration is missing from the manifest")
        violations += 1
    return violations


def check_drift(root, base_ref):
    try:
        base_commit = git(root, "rev-parse", "--verify", f"{base_ref}^{{commit}}").strip()
    except GateError:
        if base_ref != "main":
            raise
        base_commit = git(root, "rev-parse", "--verify", "origin/main^{commit}").strip()

    base_files = [
        os.fsdecode(path)
        for path in git(root, "ls-tree", "-r", "-z", "--name-only", base_commit, "--", "migrations", text=False).split(b"\0")
        if path
    ]
    base_sql = {
        path: path
        for path in base_files
        if path.startswith("migrations/") and Path(path).suffix.lower() == ".sql"
    }
    base_numbers = [
        int(match.group(1))
        for path in base_sql
        if Path(path).parent == Path("migrations")
        and (match := NUMBER_PREFIX.match(Path(path).name))
    ]
    base_max = max(base_numbers, default=0)
    base_flat_files = {
        Path(path).name for path in base_sql if Path(path).parent == Path("migrations")
    }
    current_entries = {entry["file"]: entry for entry in load_manifest(root)}

    base_manifest = {}
    has_base_manifest = "migrations/manifest.toml" in base_files
    if has_base_manifest:
        try:
            base_data = tomllib.loads(git(root, "show", f"{base_commit}:migrations/manifest.toml"))
        except (UnicodeError, tomllib.TOMLDecodeError) as exc:
            raise GateError(f"cannot parse base migrations/manifest.toml: {exc}") from exc
        base_entries = base_data.get("migration", [])
        if not isinstance(base_entries, list) or any(not isinstance(entry, dict) for entry in base_entries):
            raise GateError("base migrations/manifest.toml must contain [[migration]] tables")
        for index, entry in enumerate(base_entries, start=1):
            if not all(isinstance(entry.get(key), str) for key in ("file", "target", "sha256")):
                raise GateError(f"base migrations/manifest.toml entry {index} requires string file, target, and sha256")
            renamed_from = entry.get("renamed_from", [])
            if not isinstance(renamed_from, list) or any(
                not isinstance(item, dict)
                or not all(isinstance(item.get(key), str) for key in ("file", "sha256"))
                for item in renamed_from
            ):
                raise GateError(
                    f"base migrations/manifest.toml entry {index} renamed_from must be a list of file/sha256 tables"
                )
        try:
            validate_history(base_entries)
        except HistoryError as exc:
            raise GateError(f"base {MANIFEST}: {exc}") from exc
        base_manifest = {entry["file"]: entry for entry in base_entries}

    violations = 0
    new_numbers = sorted(
        (int(match.group(1)), filename)
        for filename in current_entries
        if filename not in base_flat_files and (match := NUMBER_PREFIX.match(filename))
    )
    for offset, (number, filename) in enumerate(new_numbers, start=1):
        expected = base_max + offset
        if number != expected:
            report("out-of-order", filename, f"new migration number must be {expected:04d}")
            violations += 1

    migrations_dir = root / MIGRATIONS
    for number, filename in new_numbers:
        if number <= SEARCH_PATH_CUTOFF:
            continue
        path = migrations_dir / filename
        if path.is_symlink():
            continue
        try:
            contents = path.read_bytes()
        except OSError:
            continue
        if not has_search_path_header(contents):
            report("missing-search-path", filename, f"new migration must open with {SEARCH_PATH_HEADER}")
            violations += 1

    for path in sorted(base_sql):
        filename = Path(path).name
        current = root / path
        if current.is_symlink():
            report("applied-edited", filename, "migration is a symlink instead of a regular file")
            violations += 1
            continue
        if not current.is_file():
            report("applied-removed", filename, f"migration exists on base {base_ref} but is missing here")
            violations += 1
            continue
        original = git(root, "show", f"{base_commit}:{path}", text=False)
        try:
            contents = current.read_bytes()
        except OSError as exc:
            raise GateError(f"cannot read {current}: {exc}") from exc
        contents_changed = contents != original
        if contents_changed and only_postpones_drops(original, contents):
            # The deploy reads production's ledger and stops if this migration was applied.
            print(f"::warning::{filename}: a drop is postponed. If production applied it, the next deploy stops")
        elif contents_changed:
            report("applied-edited", filename, f"migration contents differ from base {base_ref}")
            violations += 1
        if has_base_manifest and Path(path).parent == Path("migrations"):
            previous = base_manifest.get(filename)
            current_entry = current_entries.get(filename)
            manifest_changed = (previous is None) != (current_entry is None)
            if previous is not None and current_entry is not None:
                manifest_changed = manifest_changed or (
                    previous.get("target") != current_entry.get("target")
                    or (not contents_changed and previous.get("sha256") != current_entry.get("sha256"))
                )
            if manifest_changed:
                report("applied-edited", filename, f"manifest target or checksum differs from base {base_ref}")
                violations += 1
            if previous is not None and current_entry is not None:
                previous_aliases = {
                    (alias["file"], alias["sha256"])
                    for alias in previous.get("renamed_from", [])
                }
                current_aliases = {
                    (alias["file"], alias["sha256"])
                    for alias in current_entry.get("renamed_from", [])
                }
                if not previous_aliases <= current_aliases:
                    report(
                        "rename-history-removed",
                        filename,
                        f"renamed_from entries are append-only; an entry present on base {base_ref} was removed or changed",
                    )
                    violations += 1
    for filename, previous in base_manifest.items():
        current_entry = current_entries.get(filename, {})
        before = {edge_key(e) for e in previous.get("source_rename_history", [])}
        after = {edge_key(e) for e in current_entry.get("source_rename_history", [])}
        if not before <= after:
            report("source-history-removed", filename,
                   f"source_rename_history is append-only against base {base_ref}")
            violations += 1
    return violations


def sql_units(sql):
    """Split SQL into statements, and an ALTER TABLE into one statement per change. Each is a tuple of its tokens."""
    units = []
    for tokens, _ in sql_statements(sql):
        words = tuple(sql[start:end].upper() if token.isidentifier() else sql[start:end] for token, start, end in tokens)
        if words[:2] != ("ALTER", "TABLE"):
            units.append(words)
            continue
        name = 2 + 2 * (words[2:4] == ("IF", "EXISTS"))
        name += words[name:name + 1] == ("ONLY",)
        name += 3 if words[name + 1:name + 2] == (".",) else 1
        change = ()
        for word in words[name:]:
            if word == ",":  # A comma inside parentheses splits both versions alike.
                units.append(words[:name] + change)
                change = ()
            else:
                change += (word,)
        units.append(words[:name] + change)
    return units


def postponed_column_drop(unit):
    """What replaces a column drop: the column stays, and code that no longer fills it can still insert rows."""
    match = DROP_COLUMN.fullmatch(" ".join(unit))
    return tuple(f"{match[1]} ALTER COLUMN {match[2]} DROP NOT NULL".split(" ")) if match else None


def only_postpones_drops(before, after):
    """True when `after` is `before` with at least one drop postponed and nothing else changed."""
    try:
        old, new = sql_units(before.decode()), sql_units(after.decode())
    except (ApplyError, UnicodeError):
        return False
    position, postponed = 0, False
    for unit in old:
        here = new[position] if position < len(new) else None
        if here == unit:
            position += 1
        elif here is not None and here == postponed_column_drop(unit):
            position, postponed = position + 1, True
        elif unit[:2] == ("DROP", "TABLE"):
            postponed = True
        else:
            return False
    return postponed and position == len(new)


def table_names(text):
    names = set()
    for name in text.split(","):
        name = name.strip().replace('"', "")
        names.add(name.removeprefix("public."))
    return names


def check_runtime_grants(root):
    created = {}
    granted = set()
    dropped = set()
    for entry in load_manifest(root):
        path = root / MIGRATIONS / entry["file"]
        if entry["target"] != "app" or path.is_symlink() or not path.is_file():
            continue
        try:
            sql = SQL_COMMENT.sub("", path.read_text(encoding="utf-8", errors="replace"))
        except OSError as exc:
            raise GateError(f"cannot read {path}: {exc}") from exc
        match = NUMBER_PREFIX.match(entry["file"])
        if match and int(match.group(1)) >= RUNTIME_GRANT_CUTOFF:
            for table in CREATE_TABLE.finditer(sql):
                for name in table_names(table.group(1)):
                    created.setdefault(name, entry["file"])
        for grant in GRANT_ON.finditer(sql):
            if RUNTIME_ROLE in grant.group(2):
                granted |= table_names(grant.group(1))
        for drop in DROP_TABLE.finditer(sql):
            dropped |= table_names(drop.group(1))

    violations = 0
    for name, filename in sorted(created.items()):
        if name in granted or name in dropped:
            continue
        report(
            "runtime-grant",
            filename,
            f"public.{name} has no GRANT to {RUNTIME_ROLE}, so production answers 503; "
            "copy the DO $grant$ block from 0092_member_hidden.sql",
        )
        violations += 1
    return violations


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path.cwd())
    parser.add_argument(
        "--base-ref",
        help="base ref to diff against; enables the drift, applied-history, "
        "and search_path header checks, which only cover files new against "
        "this ref (without it, only the manifest check runs)",
    )
    try:
        args = parser.parse_args(argv)
        root = args.root.resolve()
        if not root.is_dir():
            raise GateError(f"repository root is not a directory: {root}")
        violations = check_manifest(root)
        violations += check_runtime_grants(root)
        if args.base_ref:
            violations += check_drift(root, args.base_ref)
        return 1 if violations else 0
    except GateError as exc:
        print(f"migrations-gate: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
