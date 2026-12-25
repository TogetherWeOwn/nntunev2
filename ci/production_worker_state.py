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


OMIT_TO_DISABLE_VARS = {
    "ART_ENABLED", "ART_PUBLIC_ORIGIN", "PRIVATE_PLAYBACK_PIPELINED_FIRST_BYTE",
}


def dropped_vars(snapshot, worker, rendered_vars):
    return sorted(set(snapshot[worker]["vars"]) - set(rendered_vars) - OMIT_TO_DISABLE_VARS)


FULFILMENT_VARS = {
    "REQUEST_FULFILMENT_ENABLED", "REQUEST_FULFILMENT_SOURCE_AUDIO",
    "MUSIC_SOURCE_MAX_CONCURRENT_JOBS", "SERVICE_ACCOUNT_MONTHLY_REQUESTS", "REQUEST_FULFILMENT_START_IMPORTS",
}


def fulfilment_shutdown_vars(snapshot, worker, config, switch):
    """The vars a requested fulfilment shutdown may remove: none unless the API goes from on to wholly off."""
    rendered = config["vars"]
    # The music-P1 fixture shares fulfilment's catalogue writer, so its var and database stay while it is on.
    fixture = rendered.get("MUSIC_P1_FIXTURE_ENABLED") == "1"
    stays = {"REQUEST_FULFILMENT_SOURCE_AUDIO"} if fixture else set()
    bound = {b["binding"] for b in config.get("hyperdrive", [])}
    writer = "REQUEST_FULFILMENT_INGEST_DB" in bound
    # Wrangler keeps the live cron when a config names none, so only an empty list stops it. With the
    # record of source starts it must go on instead: only a run closes the starts still open.
    crons = config.get("triggers", {}).get("crons")
    cron = bool(crons) if "SOURCE_RECORD" in bound else crons == []
    off = (FULFILMENT_VARS & set(rendered) == stays and writer == fixture and "MB_PLACEMENT_DB" not in bound
           and cron)
    requested = (worker == "nntune-api" and switch == "false"
                 and snapshot[worker]["vars"].get("REQUEST_FULFILMENT_ENABLED") == "1")
    return FULFILMENT_VARS if requested and off else set()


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
        config = json.load(open(argv[3], encoding="utf-8"))
        shutdown = fulfilment_shutdown_vars(
            snapshot, argv[2], config, os.environ.get("REQUEST_FULFILMENT_PRODUCTION_ENABLED"))
        dropped = dropped_vars(snapshot, argv[2], config["vars"])
        allowed = set(shutdown)
        if (argv[2] == "nntune-api" and os.environ.get("REQUEST_FULFILMENT_PRODUCTION_ENABLED") == "true"
                and config["vars"].get("REQUEST_FULFILMENT_ENABLED") == "1"
                and os.environ.get("REQUEST_FULFILMENT_PRODUCTION_START_IMPORTS", "") in ("", "false")):
            allowed.add("REQUEST_FULFILMENT_START_IMPORTS")
        missing = [name for name in dropped if name not in allowed]
        if missing:
            sys.exit(f"The {argv[2]} config would drop live vars: {', '.join(missing)}")
        if config.get("name") != argv[2]:
            sys.exit(f"Rendered Worker name does not match {argv[2]}")
        sha = os.environ.get("DEPLOY_SHA")
        if not sha or config["vars"].get("BUILD_SHA") != sha:
            sys.exit(f"Rendered build does not match the deployment for {argv[2]}")
        if shutdown:
            print(f"Request fulfilment goes off with this deploy, which removes {', '.join(dropped)}")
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
