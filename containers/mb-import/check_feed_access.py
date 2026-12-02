#!/usr/bin/env python3
"""Check Live Data Feed access without fetching replication packets."""

import fcntl
import http.client
import os
import shlex
import sys
import time
from pathlib import Path
from urllib.parse import urlencode

TOKEN_FILE = Path("/home/ubuntu/secure-drop/metabrainz.env")
REPLAY_TOKEN_CREDENTIAL = Path("/run/credentials/nntunev2-mb-replay.service/feed-token")
STATE_DIR = Path("/var/lib/nntunev2-mb-feed-check")
TOKEN_VAR = "METABRAINZ_TOKEN"
REQUEST_INTERVAL_NS = 3600 * 10**9
USER_AGENT = "nntune/2.0 ( https://github.com/TogetherWeOwn/nntunev2/issues )"


def read_token(path):
    token = os.environ.get(TOKEN_VAR)
    if token is None:
        with path.open() as source:
            mode = os.fstat(source.fileno()).st_mode & 0o777
            # systemd can grant the service read access through a named ACL.
            if mode not in (0o400, 0o600) and (mode != 0o440 or path != REPLAY_TOKEN_CREDENTIAL):
                raise ValueError("private token file required")
            fields = [shlex.split(line.partition("=")[2], comments=True)
                      for line in source if line.partition("=")[0].strip() == TOKEN_VAR]
        if len(fields) != 1 or len(fields[0]) != 1:
            raise ValueError("one token value required")
        token = fields[0][0]
    if len(token) > 256 or not token or not token.isascii() or not token.isprintable():
        raise ValueError("invalid token value")
    return token


def probe(token):
    # Use a direct connection with redirects and debug logging disabled.
    conn = http.client.HTTPSConnection("metabrainz.org", timeout=15)
    conn.set_debuglevel(0)
    try:
        query = urlencode({"token": token})
        conn.request("GET", f"/api/musicbrainz/replication-info?{query}",
                     headers={"User-Agent": USER_AGENT})
        return conn.getresponse().status == 200
    finally:
        conn.close()


def main(state_dir=STATE_DIR, token_file=TOKEN_FILE):
    try:
        with (state_dir / "last-attempt").open("a+") as state:
            fcntl.flock(state, fcntl.LOCK_EX)
            state.seek(0)
            previous = int(state.read() or 0)
            now = time.time_ns()
            if now - previous < REQUEST_INTERVAL_NS:
                print("metabrainz feed access check deferred")
                return 0
            token = read_token(token_file)
            state.seek(0)
            state.truncate()
            state.write(str(now))
            state.flush()
            os.fsync(state.fileno())
            if probe(token):
                print("metabrainz feed access verified")
                return 0
    except Exception:
        # Transport exceptions and response details can contain the URL.
        # Report only a fixed message at the process boundary.
        pass
    print("metabrainz feed access check failed", file=sys.stderr)
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
