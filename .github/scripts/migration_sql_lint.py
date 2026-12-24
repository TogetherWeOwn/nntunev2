#!/usr/bin/env python3
"""Lint new and changed SQL migrations and non-migration schema SQL files.

Runs pinned squawk (.squawk.toml) plus three repo-specific checks:
1. Changed schema SQL files that no migration applies.
2. Non-concurrent CREATE INDEX on existing large app tables.
3. Changes that the live release cannot read (at commit via migration_rollback_safe).
"""

import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))
import migration_rollback_safe as rollback_safe  # noqa: E402

REPO_ROOT = SCRIPT_DIR.parents[1]
SQUAWK_VERSION = "2.69.0"
SQUAWK_RELEASES = {
    ("linux", "x86_64"): (
        "squawk-linux-x64",
        "9af8b2b54135ab236389122bce6c9edc40a8db4347e77d19079f19dcceddc737",
    ),
    ("linux", "aarch64"): (
        "squawk-linux-arm64",
        "62ff9bc40a77a10b0a5b3784e81dbeca6b1c4225acf707791006a1d1feb59183",
    ),
    ("darwin", "x86_64"): (
        "squawk-darwin-x64",
        "69de36b42e05363cab5933b98bfb7e3a59038b6a3677c97e2abe10d82928d444",
    ),
    ("darwin", "arm64"): (
        "squawk-darwin-arm64",
        "209158e42765fb6b2aeb5afff7ddd012f7a03d6bca06f0339204af87c45b5a52",
    ),
}

GIT_TIMEOUT_SECONDS = 30
SQUAWK_TIMEOUT_SECONDS = 30
DOWNLOAD_TIMEOUT_SECONDS = 75

MIGRATION_PATH = re.compile(r"^migrations/([0-9]{4})_[A-Za-z0-9_]+\.sql$")

# Live write-busy app tables where a blocking CREATE INDEX stalls user writes.
# Mirror tables (target = "mirror") are read-only to live traffic; check_mirror_statements.py
# (#3332) governs their query plans, and ACCESS EXCLUSIVE rules still apply via squawk.
LARGE_APP_TABLES = frozenset({
    "audit_log",
    "auth_challenges",
    "billing_operations",
    "billing_webhook_events",
    "cache_objects",
    "catalogue_s3_sources",
    "ingest_jobs",
    "library",
    "listen_events",
    "member_library_items",
    "member_playlist_tracks",
    "member_playlists",
    "play_signals",
    "playback_lease_slots",
    "playback_leases",
    "sessions",
    "storage_digest_reservations",
    "storage_validated_digest_references",
    "storage_validated_digest_winners",
    "stream_play_ledger",
    "track_lyrics",
    "track_lyrics_index",
    "track_media",
    "track_requests",
    "track_sources",
    "tracks",
    "usage_ledger",
    "users",
})

# Non-migration schema SQL files never applied to production by deploys.
WATCHED_SCHEMA_SQL = frozenset({
    "workers/api/src/ingest_session_schema.sql",
    "workers/api/src/ingest_session_completion_schema.sql",
    "workers/api/src/ingest_session_part_schema.sql",
    "workers/api/src/private_library_schema.sql",
})

# Scripts applied by deploy-production.yml, mb-import, or staging bootstrap.
EXEMPT_SQL_FILES = frozenset({
    "containers/mb-import/mirror-size.sql",
    "containers/mb-import/prune-mirror.sql",
    "ops/staging-trial-pg/bootstrap.sql",
    "scripts/private_trial_publication_locks.sql",
    "scripts/programmatic_ingest_grants.sql",
    "scripts/request_fulfilment_grants.sql",
})

EXEMPT_SQL_PREFIXES = (
    "migrations/",
    ".github/",
    "docs/",
    "ops/",
    "tests/",
    "workers/mb/seed/",
)

IDENT = r'(?:"[^"]+"|[A-Za-z_][A-Za-z0-9_$]*)'
QUALIFIED = rf"{IDENT}(?:\s*\.\s*{IDENT})*"

CREATE_TABLE_RE = re.compile(
    rf"\bCREATE\s+(?:UNLOGGED\s+|TEMP(?:ORARY)?\s+)?TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?({QUALIFIED})(?=\s|\(|$)",
    re.I,
)
CREATE_INDEX_RE = re.compile(
    rf"\bCREATE\s+(?:UNIQUE\s+)?INDEX\s+(CONCURRENTLY\s+)?(IF\s+NOT\s+EXISTS\s+)?(?:(?!ON\b)({IDENT})\s+)?ON\s+(?:ONLY\s+)?({QUALIFIED})(?=\s|\(|$)",
    re.I,
)
CONCURRENT_DDL_RE = re.compile(
    r"\b(?:CREATE\s+(?:UNIQUE\s+)?INDEX|DROP\s+INDEX|REINDEX\s+(?:INDEX|TABLE|SCHEMA|DATABASE|SYSTEM))\s+CONCURRENTLY\b",
    re.I,
)
PREBUILT_INDEX_ACK = re.compile(r"--\s*concurrent-index-prebuilt:\s*([A-Za-z0-9_\"$.]+)", re.I)
DDL_CREATE_OBJECT_RE = re.compile(
    rf"\bCREATE\s+(?:OR\s+REPLACE\s+)?(?:(?:UNLOGGED|TEMP(?:ORARY)?)\s+)?"
    rf"(MATERIALIZED\s+VIEW|VIEW|TABLE|FUNCTION|PROCEDURE|TRIGGER|TYPE)\s+"
    rf"(?:IF\s+NOT\s+EXISTS\s+)?({QUALIFIED})(?=\s|\(|$|;)",
    re.I,
)
ALTER_DROP_OBJECT_RE = re.compile(
    rf"\b(?:ALTER|DROP)\s+(MATERIALIZED\s+VIEW|VIEW|TABLE|FUNCTION|PROCEDURE|TRIGGER|TYPE|INDEX)\s+"
    rf"(?:CONCURRENTLY\s+)?(?:IF\s+EXISTS\s+)?(?:ONLY\s+)?({QUALIFIED})(?=\s|\(|$|;|,)",
    re.I,
)
MIGRATION_DDL_VERB_RE = re.compile(r"\b(?:CREATE|ALTER|DROP|GRANT|REVOKE|EXECUTE)\b", re.I)


class LintError(RuntimeError):
    pass


def bare_name(identifier):
    return identifier.split(".")[-1].strip().strip('"').lower()


def git_blob_sha1(data):
    header = f"blob {len(data)}\0".encode("ascii")
    return hashlib.sha1(header + data).hexdigest()


def strip_sql_comments(sql):
    """Strip -- and /* ... */ comments while preserving quotes and dollar-quoted bodies."""
    out = []
    i = 0
    n = len(sql)
    while i < n:
        ch = sql[i]
        if ch == "-" and i + 1 < n and sql[i + 1] == "-":
            newline = sql.find("\n", i + 2)
            if newline == -1:
                break
            out.append("\n")
            i = newline + 1
        elif ch == "/" and i + 1 < n and sql[i + 1] == "*":
            depth = 1
            i += 2
            while i < n and depth > 0:
                if sql[i] == "/" and i + 1 < n and sql[i + 1] == "*":
                    depth += 1
                    i += 2
                elif sql[i] == "*" and i + 1 < n and sql[i + 1] == "/":
                    depth -= 1
                    i += 2
                else:
                    if sql[i] == "\n":
                        out.append("\n")
                    i += 1
            out.append(" ")
        elif ch in ("'", '"'):
            quote = ch
            out.append(ch)
            i += 1
            while i < n:
                out.append(sql[i])
                if sql[i] == quote:
                    if i + 1 < n and sql[i + 1] == quote:
                        out.append(sql[i + 1])
                        i += 2
                        continue
                    i += 1
                    break
                i += 1
        elif ch == "$":
            tag_match = re.match(r"\$(?:[A-Za-z_][A-Za-z0-9_]*)?\$", sql[i:])
            if tag_match:
                tag = tag_match.group(0)
                end = sql.find(tag, i + len(tag))
                if end == -1:
                    out.append(sql[i:])
                    break
                out.append(sql[i : end + len(tag)])
                i = end + len(tag)
            else:
                out.append(ch)
                i += 1
        else:
            out.append(ch)
            i += 1
    return "".join(out)


def split_top_level_statements(sql):
    """Split comment-stripped SQL on semicolons outside quotes and dollar-quoted strings."""
    cleaned = strip_sql_comments(sql)
    statements = []
    buf = []
    i = 0
    n = len(cleaned)
    while i < n:
        ch = cleaned[i]
        if ch in ("'", '"'):
            quote = ch
            buf.append(ch)
            i += 1
            while i < n:
                buf.append(cleaned[i])
                if cleaned[i] == quote:
                    if i + 1 < n and cleaned[i + 1] == quote:
                        buf.append(cleaned[i + 1])
                        i += 2
                        continue
                    i += 1
                    break
                i += 1
        elif ch == "$":
            tag_match = re.match(r"\$(?:[A-Za-z_][A-Za-z0-9_]*)?\$", cleaned[i:])
            if tag_match:
                tag = tag_match.group(0)
                end = cleaned.find(tag, i + len(tag))
                if end == -1:
                    buf.append(cleaned[i:])
                    break
                buf.append(cleaned[i : end + len(tag)])
                i = end + len(tag)
            else:
                buf.append(ch)
                i += 1
        elif ch == ";":
            stmt = "".join(buf).strip()
            if stmt:
                statements.append(stmt)
            buf = []
            i += 1
        else:
            buf.append(ch)
            i += 1
    tail = "".join(buf).strip()
    if tail:
        statements.append(tail)
    return statements


def extract_ddl_objects(sql):
    objects = {}
    for stmt in split_top_level_statements(sql):
        normalized = " ".join(stmt.split())
        idx_match = CREATE_INDEX_RE.search(stmt)
        if idx_match:
            if idx_match.group(3):
                key = ("index", bare_name(idx_match.group(3)))
            else:
                key = ("table", bare_name(idx_match.group(4)))
            objects.setdefault(key, []).append(normalized)
            continue
        match = DDL_CREATE_OBJECT_RE.search(stmt) or ALTER_DROP_OBJECT_RE.search(stmt)
        if not match:
            continue
        kind = " ".join(match.group(1).lower().split())
        name = bare_name(match.group(2))
        objects.setdefault((kind, name), []).append(normalized)
    return objects


def is_watched_non_migration_sql(rel_path):
    if not rel_path.endswith(".sql"):
        return False
    if rel_path in WATCHED_SCHEMA_SQL:
        return True
    if rel_path in EXEMPT_SQL_FILES:
        return False
    if rel_path.startswith(EXEMPT_SQL_PREFIXES):
        return False
    parts = PurePosixPath(rel_path).parts
    if "tests" in parts or "fixtures" in parts:
        return False
    return True


def _git(root, *args):
    try:
        return subprocess.run(
            ["git", "-C", str(root), *args],
            capture_output=True,
            timeout=GIT_TIMEOUT_SECONDS,
        )
    except subprocess.TimeoutExpired as exc:
        raise LintError(f"git {' '.join(args)} timed out after {GIT_TIMEOUT_SECONDS}s") from exc
    except OSError as exc:
        raise LintError(f"failed to run git: {exc}") from exc


def base_tree_blobs(git_root, base_commit):
    if not base_commit:
        return {}
    result = _git(git_root, "ls-tree", "-r", "-z", base_commit)
    if result.returncode != 0:
        raise LintError(f"cannot list tree for baseline {base_commit}")
    blobs = {}
    for record in result.stdout.decode("utf-8", "surrogateescape").split("\0"):
        if not record:
            continue
        meta, path = record.split("\t", 1)
        parts = meta.split()
        if len(parts) >= 3 and parts[1] == "blob":
            blobs[path] = parts[2]
    return blobs


def read_base_file(git_root, base_commit, rel_path):
    if not base_commit:
        return ""
    result = _git(git_root, "show", f"{base_commit}:{rel_path}")
    if result.returncode != 0:
        return ""
    return result.stdout.decode("utf-8", "replace")


def load_manifest_targets(root):
    manifest_path = root / "migrations" / "manifest.toml"
    if not manifest_path.is_file():
        return {}
    try:
        data = tomllib.loads(manifest_path.read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError):
        return {}
    entries = data.get("migration", [])
    if not isinstance(entries, list):
        return {}
    return {
        f"migrations/{entry['file']}": entry.get("target")
        for entry in entries
        if isinstance(entry, dict) and isinstance(entry.get("file"), str)
    }


def tables_created_before(root, migration_rel):
    match = MIGRATION_PATH.fullmatch(migration_rel)
    target_num = int(match.group(1)) if match else 10**9
    tables = set()
    mig_dir = root / "migrations"
    if not mig_dir.is_dir():
        return tables
    for path in sorted(mig_dir.glob("*.sql")):
        rel = f"migrations/{path.name}"
        m = MIGRATION_PATH.fullmatch(rel)
        if not m or int(m.group(1)) >= target_num:
            continue
        cleaned = strip_sql_comments(path.read_text(encoding="utf-8", errors="replace"))
        for created in CREATE_TABLE_RE.finditer(cleaned):
            tables.add(bare_name(created.group(1)))
    return tables


def check_large_table_indexes(changed_migrations, root):
    targets = load_manifest_targets(root)
    problems = []
    for rel in changed_migrations:
        sql = (root / rel).read_text(encoding="utf-8", errors="replace")
        cleaned = strip_sql_comments(sql)
        if CONCURRENT_DDL_RE.search(cleaned):
            problems.append((
                "ban-concurrent-index-creation-in-transaction",
                rel,
                "CONCURRENTLY fails at deploy time because apply_migration.py runs every "
                "migration inside --single-transaction; build the index CONCURRENTLY out-of-band "
                "before a CREATE INDEX IF NOT EXISTS migration (with `-- concurrent-index-prebuilt: <name>`)",
            ))
        if targets.get(rel) == "mirror":
            continue
        prebuilt = {bare_name(m) for m in PREBUILT_INDEX_ACK.findall(sql)}
        prior_tables = tables_created_before(root, rel)
        created_fresh_here = set()
        for stmt in split_top_level_statements(cleaned):
            for created in CREATE_TABLE_RE.finditer(stmt):
                table = bare_name(created.group(1))
                if table not in prior_tables:
                    created_fresh_here.add(table)
            for idx in CREATE_INDEX_RE.finditer(stmt):
                if idx.group(1):
                    continue
                if_not_exists = bool(idx.group(2))
                idx_name = bare_name(idx.group(3)) if idx.group(3) else None
                table = bare_name(idx.group(4))
                if if_not_exists and idx_name and idx_name in prebuilt:
                    continue
                if table in LARGE_APP_TABLES and table not in created_fresh_here:
                    problems.append((
                        "large-table-index-not-concurrent",
                        rel,
                        f"CREATE INDEX on large table {table!r} without CONCURRENTLY blocks live writes; "
                        "prebuild the index CONCURRENTLY out-of-band, then record `CREATE INDEX IF NOT EXISTS` "
                        "with `-- concurrent-index-prebuilt: <index_name>`",
                    ))
    return problems


def check_unapplied_sql_files(changed_sql, changed_migrations, root, git_root, base_commit):
    problems = []
    if not changed_sql:
        return problems

    migration_bodies = []
    for rel in changed_migrations:
        text = strip_sql_comments((root / rel).read_text(encoding="utf-8", errors="replace"))
        if MIGRATION_DDL_VERB_RE.search(text):
            migration_bodies.append(text.lower())
    combined_migrations = "\n".join(migration_bodies)

    for rel in changed_sql:
        after_text = (root / rel).read_text(encoding="utf-8", errors="replace")
        before_text = read_base_file(git_root, base_commit, rel)
        before_objs = extract_ddl_objects(before_text)
        after_objs = extract_ddl_objects(after_text)

        changed_names = sorted({
            key[1]
            for key in (set(before_objs) | set(after_objs))
            if before_objs.get(key) != after_objs.get(key)
        })
        if not changed_names:
            if rel in WATCHED_SCHEMA_SQL:
                before_norm = [" ".join(s.split()) for s in split_top_level_statements(before_text)]
                after_norm = [" ".join(s.split()) for s in split_top_level_statements(after_text)]
                if before_norm != after_norm and not migration_bodies:
                    problems.append((
                        "unapplied-sql-file",
                        rel,
                        "changed SQL statements in watched schema file but no migration in this change "
                        "applies them; production deploys only apply numbered files in migrations/",
                    ))
            continue

        if not migration_bodies:
            listed = ", ".join(changed_names)
            problems.append((
                "unapplied-sql-file",
                rel,
                f"changed DDL definition(s) ({listed}) but no migration in this change applies them; "
                "production deploys only apply numbered files in migrations/",
            ))
            continue

        missing = [
            name
            for name in changed_names
            if not re.search(rf"\b{re.escape(name)}\b", combined_migrations)
        ]
        if missing:
            listed = ", ".join(missing)
            problems.append((
                "unapplied-sql-file",
                rel,
                f"changed DDL definition(s) ({listed}) are not applied by any migration in this change; "
                "production deploys only apply numbered files in migrations/",
            ))
    return problems


def _platform_key():
    sys_name = platform.system().lower()
    machine = platform.machine().lower()
    if machine in ("x86_64", "amd64"):
        arch = "x86_64"
    elif machine in ("aarch64", "arm64"):
        arch = "arm64" if sys_name == "darwin" else "aarch64"
    else:
        arch = machine
    return (sys_name, arch)


def _squawk_version_matches(binary):
    try:
        result = subprocess.run([str(binary), "--version"], capture_output=True, text=True, timeout=10)
    except (OSError, subprocess.TimeoutExpired):
        return False
    return result.returncode == 0 and result.stdout.strip().startswith(f"squawk {SQUAWK_VERSION}")


def _sha256_file(path):
    hasher = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(65536), b""):
            hasher.update(chunk)
    return hasher.hexdigest()


def resolve_squawk():
    override = os.environ.get("SQUAWK_BIN", "").strip()
    if override:
        return override

    on_path = shutil.which("squawk")
    if on_path and _squawk_version_matches(on_path):
        return on_path

    key = _platform_key()
    if key not in SQUAWK_RELEASES:
        raise LintError(f"unsupported platform for squawk {SQUAWK_VERSION}: {key[0]}/{key[1]}")
    asset, expected_sha = SQUAWK_RELEASES[key]

    cache_base = Path(
        os.environ.get("RUNNER_TEMP")
        or os.environ.get("XDG_CACHE_HOME")
        or (Path.home() / ".cache")
    )
    cached = cache_base / "squawk" / SQUAWK_VERSION / asset
    if cached.is_file() and _sha256_file(cached) == expected_sha:
        return str(cached)

    cached.parent.mkdir(parents=True, exist_ok=True)
    url = f"https://github.com/sbdchd/squawk/releases/download/v{SQUAWK_VERSION}/{asset}"
    fd, tmp_name = tempfile.mkstemp(prefix=f"{asset}.", dir=str(cached.parent))
    os.close(fd)
    tmp_path = Path(tmp_name)
    try:
        dl = subprocess.run(
            [
                "curl", "-fsSL", "--proto", "=https", "--tlsv1.2",
                "--connect-timeout", "15", "--max-time", "60",
                "-o", str(tmp_path), url,
            ],
            capture_output=True, text=True, timeout=DOWNLOAD_TIMEOUT_SECONDS,
        )
        if dl.returncode != 0:
            raise LintError(f"failed to download squawk {SQUAWK_VERSION}: {dl.stderr.strip()}")
        actual_sha = _sha256_file(tmp_path)
        if actual_sha != expected_sha:
            raise LintError(f"squawk {asset} SHA-256 mismatch: expected {expected_sha}, got {actual_sha}")
        os.chmod(tmp_path, 0o755)
        os.replace(tmp_path, cached)
    except subprocess.TimeoutExpired as exc:
        tmp_path.unlink(missing_ok=True)
        raise LintError(f"downloading squawk {SQUAWK_VERSION} timed out") from exc
    except OSError as exc:
        tmp_path.unlink(missing_ok=True)
        raise LintError(f"failed to install squawk {SQUAWK_VERSION}: {exc}") from exc
    except BaseException:
        tmp_path.unlink(missing_ok=True)
        raise
    return str(cached)


def run_squawk(changed_migrations, root):
    if not changed_migrations:
        return []
    config = root / ".squawk.toml"
    if not config.is_file():
        config = REPO_ROOT / ".squawk.toml"
    if not config.is_file():
        raise LintError("missing .squawk.toml configuration")

    squawk_bin = resolve_squawk()
    abs_files = [str(root / rel) for rel in changed_migrations]
    try:
        result = subprocess.run(
            [squawk_bin, "-c", str(config), "--reporter", "json", *abs_files],
            capture_output=True, text=True, timeout=SQUAWK_TIMEOUT_SECONDS,
        )
    except subprocess.TimeoutExpired as exc:
        raise LintError(f"squawk timed out after {SQUAWK_TIMEOUT_SECONDS}s") from exc
    except OSError as exc:
        raise LintError(f"failed to execute squawk: {exc}") from exc

    raw = result.stdout.strip()
    if not raw:
        if result.returncode != 0:
            raise LintError(f"squawk failed: {result.stderr.strip()}")
        return []

    try:
        findings = json.loads(raw)
    except ValueError as exc:
        raise LintError(f"invalid squawk JSON output: {exc}") from exc

    problems = []
    root_prefix = str(root.resolve()) + os.sep
    for item in findings:
        file_path = item.get("file", "")
        if file_path.startswith(root_prefix):
            file_path = file_path[len(root_prefix):]
        line = item.get("line", 0)
        rule = item.get("rule_name", "squawk")
        msg = item.get("message", "").strip()
        help_text = (item.get("help") or "").strip()
        suffix = f" ({help_text})" if help_text else ""
        problems.append((rule, file_path, f"line {line}: {msg}{suffix}"))
    return problems


def discover_changed_in_working_tree(root, base_commit):
    blobs = base_tree_blobs(root, base_commit)
    changed_migrations = []
    changed_sql = []

    mig_dir = root / "migrations"
    if mig_dir.is_dir() and not mig_dir.is_symlink():
        for path in sorted(mig_dir.glob("*.sql")):
            if not path.is_file() or path.is_symlink():
                continue
            rel = f"migrations/{path.name}"
            if not MIGRATION_PATH.fullmatch(rel):
                continue
            if blobs.get(rel) != git_blob_sha1(path.read_bytes()):
                changed_migrations.append(rel)

    diff = _git(root, "diff", "--no-renames", "--name-only", "--diff-filter=AM", "-z", base_commit, "--", "*.sql")
    candidates = set()
    if diff.returncode == 0:
        candidates.update(p for p in diff.stdout.decode("utf-8", "surrogateescape").split("\0") if p)
    untracked = _git(root, "ls-files", "--others", "--exclude-standard", "-z", "--", "*.sql")
    if untracked.returncode == 0:
        candidates.update(p for p in untracked.stdout.decode("utf-8", "surrogateescape").split("\0") if p)
    for rel in sorted(candidates):
        path = root / rel
        if is_watched_non_migration_sql(rel) and path.is_file() and not path.is_symlink():
            if blobs.get(rel) != git_blob_sha1(path.read_bytes()):
                changed_sql.append(rel)

    return changed_migrations, changed_sql


def check_working_tree(root, base_commit):
    changed_migrations, changed_sql = discover_changed_in_working_tree(root, base_commit)
    if not changed_migrations and not changed_sql:
        return []
    problems = []
    problems.extend(run_squawk(changed_migrations, root))
    problems.extend(check_large_table_indexes(changed_migrations, root))
    problems.extend(check_unapplied_sql_files(changed_sql, changed_migrations, root, root, base_commit))
    return problems


def _materialize_tree_files(git_root, tree, rel_paths, dest):
    for rel in rel_paths:
        res = _git(git_root, "cat-file", "blob", f"{tree}:{rel}")
        if res.returncode != 0:
            continue
        target = dest / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(res.stdout)


def check_staged(git_root, *, tree=None):
    """Check only staged new/changed migrations and schema SQL files against HEAD."""
    if not tree:
        wt = _git(git_root, "write-tree")
        if wt.returncode != 0:
            raise LintError(f"git write-tree failed: {wt.stderr.decode('utf-8', 'replace').strip()}")
        tree = wt.stdout.decode("utf-8", "replace").strip()

    head_res = _git(git_root, "rev-parse", "--verify", "--quiet", "HEAD^{commit}")
    base_commit = head_res.stdout.decode("utf-8", "replace").strip() if head_res.returncode == 0 else None
    diff_base = base_commit or _git(git_root, "hash-object", "-t", "tree", "/dev/null").stdout.decode().strip()

    diff = _git(git_root, "diff-tree", "-r", "--no-renames", "--name-only", "--diff-filter=AM", "-z", diff_base, tree)
    if diff.returncode != 0:
        raise LintError("cannot diff staged tree against HEAD")
    changed_paths = [p for p in diff.stdout.decode("utf-8", "surrogateescape").split("\0") if p]

    changed_migrations = sorted(p for p in changed_paths if MIGRATION_PATH.fullmatch(p))
    changed_sql = sorted(p for p in changed_paths if is_watched_non_migration_sql(p))
    if not changed_migrations and not changed_sql:
        return []

    with tempfile.TemporaryDirectory(prefix="nntune-sql-lint-") as tmp:
        stage = Path(tmp)
        tree_files = _git(git_root, "ls-tree", "-r", "--name-only", "-z", tree, "--", "migrations/", ".squawk.toml")
        to_copy = set(changed_migrations) | set(changed_sql)
        if tree_files.returncode == 0:
            for p in tree_files.stdout.decode("utf-8", "surrogateescape").split("\0"):
                if p:
                    to_copy.add(p)
        _materialize_tree_files(git_root, tree, sorted(to_copy), stage)

        problems = []
        problems.extend(run_squawk(changed_migrations, stage))
        problems.extend(check_large_table_indexes(changed_migrations, stage))
        problems.extend(check_unapplied_sql_files(changed_sql, changed_migrations, stage, git_root, base_commit))
        if base_commit and changed_migrations:
            for msg in rollback_safe.check_files(git_root, base_commit, changed_migrations, file_root=stage):
                problems.append(("production-read-incompatible", msg.split(":", 1)[0], msg.split(":", 1)[1].strip()))
        return problems


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=REPO_ROOT)
    parser.add_argument("--base-ref", default="")
    parser.add_argument("--staged", action="store_true")
    parser.add_argument("--tree", default="")
    parser.add_argument("files", nargs="*")
    args = parser.parse_args(argv)
    root = args.root.resolve()
    try:
        if args.staged:
            problems = check_staged(root, tree=args.tree or None)
        elif args.files:
            rels = [
                Path(f).resolve().relative_to(root).as_posix() if Path(f).is_absolute() else PurePosixPath(f).as_posix()
                for f in args.files
            ]
            problems = run_squawk(rels, root) + check_large_table_indexes(rels, root)
        else:
            ref = args.base_ref or "HEAD"
            rev = _git(root, "rev-parse", "--verify", f"{ref}^{{commit}}")
            if rev.returncode != 0:
                raise LintError(f"cannot resolve baseline ref {ref!r}")
            problems = check_working_tree(root, rev.stdout.decode("utf-8", "replace").strip())
    except (LintError, OSError) as exc:
        print(f"migration-sql-lint: {exc}", file=sys.stderr)
        return 1

    if problems:
        for rule, path, message in problems:
            print(f"migration-sql-lint: {rule}: {path}: {message}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
