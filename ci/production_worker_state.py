import http.client
import json
import os
import sys
import time
import urllib.request
from collections.abc import Callable
from typing import NotRequired, TypedDict, cast

WORKERS = ("nntune-api", "nntune-stream")
API = "https://api.cloudflare.com/client/v4"
# Cloudflare's settings read can omit secrets for a few seconds after a version goes live (run 48441102416).
READ_ATTEMPTS = 5
READ_DELAY_SECONDS = 3


class WorkerState(TypedDict):
    vars: dict[str, str]
    secrets: list[str]


class WorkerConfig(TypedDict):
    vars: dict[str, str]
    name: NotRequired[str]
    hyperdrive: NotRequired[list[dict[str, str]]]
    triggers: NotRequired[dict[str, list[str]]]


WorkerSettings = dict[str, dict[str, list[dict[str, str]]]]
FetchSettings = Callable[[str], WorkerSettings]


def live_state(fetch: FetchSettings | None = None) -> dict[str, WorkerState]:
    fetch = fetch or _fetch
    state: dict[str, WorkerState] = {}
    for worker in WORKERS:
        bindings = fetch(worker)["result"]["bindings"]
        state[worker] = {
            "secrets": sorted(b["name"] for b in bindings if b["type"] == "secret_text"),
            "vars": {b["name"]: b["text"] for b in bindings if b["type"] == "plain_text"},
        }
    return state


def _fetch(worker: str) -> WorkerSettings:
    request = urllib.request.Request(
        f"{API}/accounts/{os.environ['CLOUDFLARE_ACCOUNT_ID']}/workers/scripts/{worker}/settings",
        headers={"Authorization": f"Bearer {os.environ['CLOUDFLARE_API_TOKEN']}"})
    with urllib.request.urlopen(request, timeout=30) as response:
        return cast(WorkerSettings, json.load(cast(http.client.HTTPResponse, response)))


OMIT_TO_DISABLE_VARS = {
    "ART_ENABLED", "ART_PUBLIC_ORIGIN", "PRIVATE_PLAYBACK_PIPELINED_FIRST_BYTE",
}


def dropped_vars(snapshot: dict[str, WorkerState], worker: str, rendered_vars: dict[str, str]) -> list[str]:
    return sorted(set(snapshot[worker]["vars"]) - set(rendered_vars) - OMIT_TO_DISABLE_VARS)


FULFILMENT_VARS = {
    "REQUEST_FULFILMENT_ENABLED", "REQUEST_FULFILMENT_SOURCE_AUDIO",
    "MUSIC_SOURCE_MAX_CONCURRENT_JOBS", "SERVICE_ACCOUNT_MONTHLY_REQUESTS", "REQUEST_FULFILMENT_START_IMPORTS",
}
FULFILMENT_SWITCH = "REQUEST_FULFILMENT_PRODUCTION_ENABLED"


def planned_fulfilment_shutdown_vars(
    snapshot: dict[str, WorkerState], worker: str, config: WorkerConfig, switch: str | None,
) -> set[str]:
    """Identify a complete on-to-off transition that needs Environment authorization."""
    rendered = config["vars"]
    # The music-P1 fixture shares fulfilment's catalogue writer, so its var and database stay while it is on.
    fixture = rendered.get("MUSIC_P1_FIXTURE_ENABLED") == "1"
    stays: set[str] = {"REQUEST_FULFILMENT_SOURCE_AUDIO"} if fixture else set()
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


def production_fulfilment_pause_is_authorized() -> bool:
    token = os.environ.get("PRODUCTION_ACTIONS_ENVIRONMENTS_READ_TOKEN")
    if not token:
        return False
    connection = http.client.HTTPSConnection("api.github.com", timeout=15)
    try:
        connection.request(
            "GET", f"/repos/TogetherWeOwn/nntunev2/environments/production/variables/{FULFILMENT_SWITCH}",
            headers={
                "Authorization": f"Bearer {token}",
                "Accept": "application/vnd.github+json",
                "X-GitHub-Api-Version": "2022-11-28",
                "User-Agent": "nntunev2-production-deploy",
            },
        )
        response = connection.getresponse()
        if response.status != 200:
            return False
        payload = cast(object, json.loads(response.read()))
    except (OSError, http.client.HTTPException, ValueError):
        return False
    finally:
        connection.close()
    if not isinstance(payload, dict):
        return False
    variable = cast(dict[str, object], payload)
    return variable.get("name") == FULFILMENT_SWITCH and variable.get("value") == "false"


def lost_secrets(snapshot: dict[str, WorkerState], live: dict[str, WorkerState]) -> dict[str, list[str]]:
    return {w: sorted(set(snapshot[w]["secrets"]) - set(live[w]["secrets"])) for w in WORKERS
            if set(snapshot[w]["secrets"]) - set(live[w]["secrets"])}


def read_until_secrets_present(
    snapshot: dict[str, WorkerState], fetch: FetchSettings | None = None, attempts: int = READ_ATTEMPTS,
    delay: int = READ_DELAY_SECONDS, sleep: Callable[[int], None] | None = None,
) -> tuple[dict[str, WorkerState], int]:
    for read in range(1, attempts + 1):
        live = live_state(fetch)
        if not lost_secrets(snapshot, live) or read == attempts:
            return live, read
        (sleep or time.sleep)(delay)
    raise ValueError("At least one Worker state read is required")


def stale_builds(live: dict[str, WorkerState], sha: str) -> list[str]:
    return [w for w in WORKERS if live[w]["vars"].get("BUILD_SHA") != sha]


def main(argv: list[str], fetch: FetchSettings | None = None):
    command = argv[0]
    if command == "snapshot":
        with open(argv[1], "w", encoding="utf-8") as output:
            json.dump(live_state(fetch), output)
    elif command == "check":
        with open(argv[1], encoding="utf-8") as source:
            snapshot = cast(dict[str, WorkerState], json.load(source))
        with open(argv[3], encoding="utf-8") as source:
            config = cast(WorkerConfig, json.load(source))
        shutdown = planned_fulfilment_shutdown_vars(snapshot, argv[2], config, os.environ.get(FULFILMENT_SWITCH))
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
            if not production_fulfilment_pause_is_authorized():
                sys.exit(f"Cannot pause request fulfilment: GitHub did not confirm {FULFILMENT_SWITCH}=false "
                         "in the production Environment. Check the Environment variable and read credential.")
            print(f"Request fulfilment goes off with this deploy, which removes {', '.join(dropped)}")
    elif command == "verify":
        with open(argv[1], encoding="utf-8") as source:
            previous = cast(dict[str, WorkerState], json.load(source))
        live, reads = read_until_secrets_present(previous, fetch)
        if lost_secrets(previous, live):
            sys.exit(f"Secrets lost by the deploy after {reads} reads: {lost_secrets(previous, live)}")
        if stale_builds(live, os.environ["DEPLOY_SHA"]):
            sys.exit(f"Not serving {os.environ['DEPLOY_SHA']}: {stale_builds(live, os.environ['DEPLOY_SHA'])}")
        print("Live Workers kept every secret and serve the deployed build.")
    else:
        sys.exit("usage: production_worker_state.py snapshot FILE | check FILE WORKER CONFIG | verify FILE")


if __name__ == "__main__":
    main(sys.argv[1:])
