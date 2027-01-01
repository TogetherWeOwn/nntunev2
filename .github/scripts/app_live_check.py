"""Check serving Workers and replay the app ledger in the workflow's disposable PostgreSQL."""

import argparse
import hashlib
import re
import subprocess
from pathlib import Path

from apply_migration import SESSION_OPTIONS, transaction_body
from json_boundary import JsonObject, decode_json, expect_object, require_list
from migration_rollback_safe import check
from mirror_live_check import cloudflare, serving_commits
from staging_api_schema_gate import load_expected


def migrations(root: Path, ledger: Path) -> tuple[list[Path], list[Path]]:
    entries: list[tuple[str, str]] = [(name, sha) for name, sha, _ in load_expected(root / "migrations/manifest.toml")]
    data = expect_object(decode_json(ledger.read_bytes()))
    count = len(require_list(data, "applied"))
    expected = JsonObject({
        "applied": [list(row) for row in entries[:count]],
        "pending": [name for name, _ in entries[count:]],
    })
    if not count or data != expected:
        raise ValueError("Production ledger does not match the app manifest")
    paths: list[Path] = []
    for name, sha in entries:
        path = root / "migrations" / name
        if path.is_symlink() or hashlib.sha256(path.read_bytes()).hexdigest() != sha:
            raise ValueError(f"Migration checksum mismatch: {name}")
        paths.append(path)
    return paths[:count], paths[count:]


def replay(container: str, setup: str, applied: list[Path], pending: list[Path]) -> None:
    if not re.fullmatch("[0-9a-f]{64}", container):
        raise ValueError("Missing disposable PostgreSQL container")
    subprocess.run(
        ["docker", "exec", "-i", "--user", "postgres", container, "psql", "-X", "-v", "ON_ERROR_STOP=1", "-U", "postgres"],
        input=setup + "\n", text=True, check=True, timeout=120,
    )
    for path in applied + pending:
        body = transaction_body(path.read_text(encoding="utf-8"))
        result = subprocess.run(
            ["docker", "exec", "-i", "--user", "postgres", "-e", f"PGOPTIONS={SESSION_OPTIONS}", container,
             "psql", "-X", "-v", "ON_ERROR_STOP=1", "-U", "nntune_launch_migrator", "-d", "nntunev2_production",
             "--single-transaction", "-f", "-"],
            input=body.encode(), stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, check=False, timeout=120,
        )
        if result.returncode or (path in pending and b"already exists, skipping" in result.stderr):
            raise ValueError(f"Replay failed or skipped an existing object in {path.name}: {result.stderr.decode()}")


def check_app(root: Path, commits: set[str], paths: list[Path]) -> None:
    app = {path.relative_to(root).as_posix() for path in paths}
    for commit in sorted(commits):
        subprocess.run(["git", "merge-base", "--is-ancestor", commit, "HEAD"], cwd=root, check=True)
        problems = check(root, commit, only=app)
        if problems:
            raise SystemExit("\n".join(problems))


class Options(argparse.Namespace):
    worker: list[str]
    known: list[str]
    ledger: Path
    setup: str
    container: str


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker", action="append", required=True)
    parser.add_argument("--known", action="append", default=[])
    parser.add_argument("--ledger", type=Path, required=True)
    parser.add_argument("--setup", required=True)
    parser.add_argument("--container", required=True)
    args = parser.parse_args(namespace=Options())
    known: dict[str, str] = {}
    for pair in args.known:
        version, _, commit = pair.partition("=")
        if not version or version in known or not re.fullmatch("[0-9a-f]{40}", commit):
            parser.error("Invalid or repeated version mapping")
        known[version] = commit
    root = Path(__file__).resolve().parents[2]
    applied, pending = migrations(root, args.ledger)
    commits = {sha for worker in args.worker for sha in serving_commits(worker, cloudflare, known)}
    check_app(root, commits, applied + pending)
    replay(args.container, args.setup, applied, pending)


if __name__ == "__main__":
    main()
