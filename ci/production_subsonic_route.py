"""Publish a route to the production API Worker: `nntune.com/rest/*` by default, or the pattern
given as the one argument (the public artwork path on the Stream host).

`wrangler deploy` of the API renders no routes and a `routes` key would replace every route the
API holds (`/v1/*`, `/healthz`, the artwork patterns), so this adds the one Subsonic route alone.
Re-running it is a no-op. It never removes a route; withdraw one in the dashboard.
"""

import json
import os
import sys
import urllib.error
import urllib.request

API = "https://api.cloudflare.com/client/v4"
PATTERN = "nntune.com/rest/*"
SCRIPT = "nntune-api"


def call(method, path, body=None):
    request = urllib.request.Request(
        f"{API}{path}", method=method, data=None if body is None else json.dumps(body).encode(),
        headers={"Authorization": f"Bearer {os.environ['CLOUDFLARE_API_TOKEN']}",
                 "Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            return json.load(response)["result"]
    except urllib.error.HTTPError as error:
        sys.exit(f"Cloudflare refused {method} {path.rsplit('/', 1)[-1]}: HTTP {error.code}")


def ensure_route(zone, send=call, pattern=PATTERN):
    path = f"/zones/{zone}/workers/routes"
    held = [row for row in send("GET", path) if row["pattern"] == pattern]
    if any(row["script"] != SCRIPT for row in held):
        sys.exit(f"{pattern} already belongs to another Worker")
    if held:
        return "present"
    send("POST", path, {"pattern": pattern, "script": SCRIPT})
    return "created"


if __name__ == "__main__":
    route = sys.argv[1] if len(sys.argv) > 1 else PATTERN
    print(f"{route} -> {SCRIPT}: {ensure_route(os.environ['PRODUCTION_ZONE_ID'], pattern=route)}")
