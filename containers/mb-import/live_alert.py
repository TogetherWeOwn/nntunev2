#!/usr/bin/env python3
"""Send a secret-free Rank 164 event to the NNTune ops Discord destination."""

import http.client
import json
import re
import sys
from pathlib import Path

CREDENTIAL = Path("/run/credentials/nntunev2-mb-replay.service/ops-webhook")


def main(stream, credential=CREDENTIAL):
    try:
        event = json.loads(stream.read(4097))
        reason = event["event"]
        if not isinstance(reason, str) or not re.fullmatch(r"[a-z][a-z0-9_]{0,47}", reason):
            return 1
        with credential.open() as source:
            hook = source.read(2049).strip()
        if len(hook) > 2048:
            return 1
        match = re.fullmatch(r"https://discord\.com(/api/webhooks/[0-9]+/[A-Za-z0-9_-]+)", hook)
        if not match:
            return 1
        content = f"NNTune MusicBrainz incremental sync: {reason}"
        for key in ("sequence", "lag_seconds"):
            if type(event.get(key)) is int:
                content += f" | {key} {event[key]}"
        body = json.dumps({"content": content, "allowed_mentions": {"parse": []}})
        conn = http.client.HTTPSConnection("discord.com", timeout=5)
        try:
            conn.request("POST", match[1], body=body, headers={"Content-Type": "application/json"})
            return 0 if 200 <= conn.getresponse().status < 300 else 1
        finally:
            conn.close()
    except (OSError, http.client.HTTPException, TypeError, ValueError, KeyError):
        return 1


if __name__ == "__main__":
    raise SystemExit(main(sys.stdin))
