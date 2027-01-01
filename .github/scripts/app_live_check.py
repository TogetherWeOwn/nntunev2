"""Check serving Workers and replay the app ledger in the workflow's disposable PostgreSQL."""

import argparse
import hashlib
import re
import subprocess
from pathlib import Path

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
    psql = ["docker", "exec", "-i", container, "psql", "-Xq", "-v", "ON_ERROR_STOP=1", "-U", "postgres"]
    subprocess.run(psql, input=setup + "\n", text=True, check=True)
    for path in applied + pending:
        result = subprocess.run([*psql, "-d", "nntunev2_production"], input=path.read_bytes(),
                                stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, check=False)
        if result.returncode or (path in pending and b"already exists, skipping" in result.stderr):
            raise ValueError(f"Replay failed or skipped an existing object in {path.name}: {result.stderr.decode()}")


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
    for commit in sorted(commits):
        subprocess.run(["git", "merge-base", "--is-ancestor", commit, "HEAD"], cwd=root, check=True)
        problems = check(root, commit)
        if problems:
            raise SystemExit("\n".join(problems))
    replay(args.container, args.setup, applied, pending)


if __name__ == "__main__":
    main()
