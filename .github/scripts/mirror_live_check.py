#!/usr/bin/env python3
"""Stop a mirror migration that the Workers now in production cannot work with. `main` can be ahead of them."""

import argparse
from collections.abc import Callable
import os
import re
import subprocess
import sys
import tomllib
import urllib.request
from pathlib import Path
from typing import IO, cast

import migration_rollback_safe
from json_boundary import (
    JsonObject, expect_object, load_json_stream, optional_object, optional_str, require_list, require_object, require_str,
)

# Every production Worker with the mirror's Hyperdrive binding, `MB_DB`.
WORKERS = ("nntune-mb-production", "nntune-api")
API = "https://api.cloudflare.com/client/v4/accounts"


def cloudflare(path: str) -> JsonObject:
    account, token = os.environ["CLOUDFLARE_ACCOUNT_ID"], os.environ["CLOUDFLARE_API_TOKEN"]
    request = urllib.request.Request(f"{API}/{account}/workers/scripts/{path}", headers={"Authorization": f"Bearer {token}"})
    with urllib.request.urlopen(request, timeout=20) as response:
        return require_object(expect_object(load_json_stream(cast(IO[bytes], response))), "result")


def serving_commits(worker: str, read: Callable[[str], object], known: dict[str, str] | None = None) -> set[str]:
    """The commit of each version that serves now. A deploy writes it in RELEASE_SHA and in the version tag."""
    commits: set[str] = set()
    deployments = require_list(expect_object(read(f"{worker}/deployments")), "deployments")
    if not deployments:
        raise ValueError(f"{worker} has no deployment")
    for version in require_list(expect_object(deployments[0]), "versions"):
        name = require_str(expect_object(version), "version_id", non_empty=True)
        found = expect_object(read(f"{worker}/versions/{name}"))
        bindings = require_list(require_object(found, "resources"), "bindings")
        marks = [require_str(b, "text") for b in map(expect_object, bindings)
                 if require_str(b, "name") == "RELEASE_SHA" and require_str(b, "type") == "plain_text"]
        annotations = optional_object(found, "annotations")
        tag = optional_str(annotations, "workers/tag") if annotations else None
        if known and name in known:
            legacy = known[name]
            if marks not in ([], [legacy]) or (tag is not None and not re.fullmatch(rf"{legacy}(?:-[0-9]+-[0-9]+)?", tag)):
                raise ValueError(f"{worker} version {name} conflicts with its recorded commit")
            commits.add(legacy)
            continue
        if not tag or marks != [tag] or not re.fullmatch(r"[0-9a-f]{40}", tag):
            raise ValueError(f"{worker} serves version {name}, which no deploy marked with its commit. Deploy production first.")
        commits.add(tag)
    if not commits:
        raise ValueError(f"{worker} serves no version")
    return commits


def problems(root, read=cloudflare):
    manifest = tomllib.loads((Path(root) / "migrations/manifest.toml").read_text(encoding="utf-8"))
    mirror = {f"migrations/{entry['file']}" for entry in manifest["migration"] if entry["target"] == "mirror"}
    found = []
    for commit in sorted(set().union(*(serving_commits(worker, read) for worker in WORKERS))):
        subprocess.run(["git", "-C", str(root), "merge-base", "--is-ancestor", commit, "HEAD"], check=True)
        found += migration_rollback_safe.check(root, commit, only=mirror)
    return sorted(set(found))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", default=".")
    found = problems(parser.parse_args(argv).root)
    for problem in found:
        print(f"::error::{problem}")
    if found:
        sys.exit("Nothing was applied. Deploy code that no longer uses the old name, then plan again.")
    print("The Workers in production can work with every mirror migration on main.")


if __name__ == "__main__":
    main()
