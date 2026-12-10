"""Prove a code-only production deploy keeps what the live Workers already hold.

The deploy never uploads runtime secrets, so it must not lose them. `snapshot` records the
live secret names and plain vars, `check` refuses a rendered config that would drop a live
var, and `verify` confirms the secrets survived and the new build is serving.
"""

import json
import os
import sys
import time
import urllib.request

WORKERS = ("nntune-api", "nntune-stream")
API = "https://api.cloudflare.com/client/v4"
# Cloudflare's settings read can omit secrets for a few seconds after a version goes live (run 48441102416).
READ_ATTEMPTS = 5
READ_DELAY_SECONDS = 3


def live_state(fetch=None):
    fetch = fetch or _fetch
    state = {}
    for worker in WORKERS:
        bindings = fetch(worker)["result"]["bindings"]
        state[worker] = {
            "secrets": sorted(b["name"] for b in bindings if b["type"] == "secret_text"),
            "vars": {b["name"]: b["text"] for b in bindings if b["type"] == "plain_text"},
        }
    return state


def _fetch(worker):
    request = urllib.request.Request(
        f"{API}/accounts/{os.environ['CLOUDFLARE_ACCOUNT_ID']}/workers/scripts/{worker}/settings",
        headers={"Authorization": f"Bearer {os.environ['CLOUDFLARE_API_TOKEN']}"})
    with urllib.request.urlopen(request, timeout=30) as response:
        return json.load(response)


# Artwork and the Stream pipelined first byte are switched off by omitting these, so withdrawing them is not a dropped var.
OMIT_TO_DISABLE_VARS = {
    "ART_ENABLED", "ART_PUBLIC_ORIGIN", "PRIVATE_PLAYBACK_PIPELINED_FIRST_BYTE",
}


def dropped_vars(snapshot, worker, rendered_vars):
    return sorted(set(snapshot[worker]["vars"]) - set(rendered_vars) - OMIT_TO_DISABLE_VARS)


def lost_secrets(snapshot, live):
    return {w: sorted(set(snapshot[w]["secrets"]) - set(live[w]["secrets"])) for w in WORKERS
            if set(snapshot[w]["secrets"]) - set(live[w]["secrets"])}


def read_until_secrets_present(snapshot, fetch=None, attempts=READ_ATTEMPTS, delay=READ_DELAY_SECONDS, sleep=None):
    for read in range(1, attempts + 1):
        live = live_state(fetch)
        if not lost_secrets(snapshot, live) or read == attempts:
            return live, read
        (sleep or time.sleep)(delay)


def stale_builds(live, sha):
    return [w for w in WORKERS if live[w]["vars"].get("BUILD_SHA") != sha]


def main(argv, fetch=None):
    command = argv[0]
    if command == "snapshot":
        with open(argv[1], "w", encoding="utf-8") as output:
            json.dump(live_state(fetch), output)
    elif command == "check":
        snapshot = json.load(open(argv[1], encoding="utf-8"))
        rendered = json.load(open(argv[3], encoding="utf-8"))["vars"]
        missing = dropped_vars(snapshot, argv[2], rendered)
        if missing:
            sys.exit(f"The {argv[2]} config would drop live vars: {', '.join(missing)}")
    elif command == "verify":
        snapshot = json.load(open(argv[1], encoding="utf-8"))
        live, reads = read_until_secrets_present(snapshot, fetch)
        if lost_secrets(snapshot, live):
            sys.exit(f"Secrets lost by the deploy after {reads} reads: {lost_secrets(snapshot, live)}")
        if stale_builds(live, os.environ["DEPLOY_SHA"]):
            sys.exit(f"Not serving {os.environ['DEPLOY_SHA']}: {stale_builds(live, os.environ['DEPLOY_SHA'])}")
        print("Live Workers kept every secret and serve the deployed build.")
    else:
        sys.exit("usage: production_worker_state.py snapshot FILE | check FILE WORKER CONFIG | verify FILE")


if __name__ == "__main__":
    main(sys.argv[1:])
