#!/usr/bin/env python3
"""Stop a mirror migration that the Workers now in production cannot work with. `main` can be ahead of them."""

import argparse
import json
import os
import re
import subprocess
import sys
import tomllib
import urllib.request
from pathlib import Path

import migration_rollback_safe

# Every production Worker with the mirror's Hyperdrive binding, `MB_DB`.
WORKERS = ("nntune-mb-production", "nntune-api")
API = "https://api.cloudflare.com/client/v4/accounts"


def cloudflare(path):
    account, token = os.environ["CLOUDFLARE_ACCOUNT_ID"], os.environ["CLOUDFLARE_API_TOKEN"]
    request = urllib.request.Request(f"{API}/{account}/workers/scripts/{path}", headers={"Authorization": f"Bearer {token}"})
    with urllib.request.urlopen(request, timeout=20) as response:
        return json.load(response)["result"]


def serving_commits(worker, read):
    """The commit of each version that serves now. A deploy writes it in RELEASE_SHA and in the version tag."""
    commits = set()
    for version in read(f"{worker}/deployments")["deployments"][0]["versions"]:
        name = version["version_id"]
        found = read(f"{worker}/versions/{name}")
        marks = [b["text"] for b in found["resources"]["bindings"] if b["name"] == "RELEASE_SHA" and b["type"] == "plain_text"]
        marks.append((found.get("annotations") or {}).get("workers/tag"))
        if len(marks) != 2 or marks[0] != marks[1] or not re.fullmatch(r"[0-9a-f]{40}", marks[0]):
            raise ValueError(f"{worker} serves version {name}, which no deploy marked with its commit. Deploy production first.")
        commits.add(marks[0])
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
