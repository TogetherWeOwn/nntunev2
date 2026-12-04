#!/usr/bin/env python3
"""Generic `ntk_` key acceptance client for headless playback (N1/N2/N3/N5/N6).

Drives docs/playback-leases.md and the paged GET /v1/tracks contract with one
`stream:read` + `library:read` key. Without a base URL and key it prints SKIP and
exits 0. Secrets come from the environment and are never printed. Staging:
    NNTUNE_ACCEPTANCE_BASE_URL=https://staging.nntune.com NNTUNE_ACCEPTANCE_KEY=ntk_... \\
    NNTUNE_ACCEPTANCE_TRACK_ID=<own-library recording MBID> CF_ACCESS_CLIENT_ID=... CF_ACCESS_CLIENT_SECRET=... \\
    python3 -I workers/api/tests/api_acceptance.py --max-streams <plan cap> --require-stream
"""
import argparse, contextlib, json, os, sys, urllib.error, urllib.parse, urllib.request, uuid

# Mirrors workers/api/src/handlers.rs STREAM_PUBLIC_ORIGINS: a grant goes
# only to the stream origin paired with the API origin under test.
STREAM_ORIGINS = {"https://nntune.com": "https://stream.nntune.com",
                  "https://staging.nntune.com": "https://stream-staging.nntune.com"}
RANGE = 1024
USER_AGENT = "nntune-api-acceptance/1"


class Failure(Exception):
    pass


def check(cond, message):
    if not cond:
        raise Failure(message)


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a, **k):
        return None


class Client:
    def __init__(self, base, key, access=None, stream_origins=None, timeout=20):
        self.base, self.key, self.access, self.timeout = base.rstrip("/"), key, access or {}, timeout
        url = urllib.parse.urlsplit(self.base)
        check(url.scheme == "https" or url.hostname == "127.0.0.1", "credentials go only to https or 127.0.0.1")
        origins = STREAM_ORIGINS if stream_origins is None else stream_origins
        self.stream_origin = origins.get(self.base)
        self.opener = urllib.request.build_opener(NoRedirect, urllib.request.ProxyHandler({}))  # never via a proxy

    def send(self, method, url, token, body=None, headers=None):
        """Access headers belong to the API origin only; stream requests carry just the grant."""
        data = None if body is None else json.dumps(body).encode()
        access = self.access if url.startswith(self.base + "/") else {}
        # A named client: the edge refuses urllib's default User-Agent (error 1010).
        h = {"user-agent": USER_AGENT, "authorization": f"Bearer {token}", **access, **(headers or {}),
             **({} if data is None else {"content-type": "application/json"})}
        req = urllib.request.Request(url, data=data, method=method, headers=h)
        try:
            with self.opener.open(req, timeout=self.timeout) as r:
                return r.status, r.headers, r.read()
        except urllib.error.HTTPError as e:
            return e.code, e.headers, e.read()

    def api(self, method, path, body=None):
        status, headers, raw = self.send(method, self.base + path, self.key, body)
        try:
            doc = json.loads(raw) if raw else None
        except ValueError:
            doc = None
        return status, headers, doc


def tracks_sweep(c, limit=100, max_pages=20):
    """N3: keyset sweep, every row once in order. Returns (rows, complete); stops after max_pages (rate budget)."""
    seen, cursor = [], None
    for _ in range(max_pages):
        q = {"limit": str(limit), **({"cursor": cursor} if cursor else {})}
        status, _, doc = c.api("GET", "/v1/tracks?" + urllib.parse.urlencode(q))
        check(status == 200 and isinstance(doc, dict), f"GET /v1/tracks page answered {status}")
        items, cursor = doc.get("items"), doc.get("next_cursor", "")
        check(isinstance(items, list) and len(items) <= limit, "page items missing or over limit")
        seen += [(i["release_mbid"], i["medium_no"], i["track_no"], i["mbid"]) for i in items]
        if cursor is None:
            break
        check(isinstance(cursor, str) and cursor, "page needs next_cursor: null or a cursor")
    check(len({row[:3] for row in seen}) == len(seen), "cursor sweep repeated a keyset position")
    check(seen == sorted(seen), "cursor sweep is not in keyset order")
    status, _, _ = c.api("GET", "/v1/tracks?limit=0")
    check(status == 422, f"limit=0 answered {status}, want 422")
    return seen, cursor is None


def track_read(c, recording_mbid):
    """N3: per-track read, uppercase accepted, unknown id 404."""
    status, _, doc = c.api("GET", f"/v1/tracks/{recording_mbid.upper()}")
    check(status == 200 and isinstance(doc, dict), f"GET /v1/tracks/{{mbid}} answered {status}")
    check(str(doc.get("mbid")).lower() == recording_mbid.lower(), "per-track read returned another row")
    status, _, _ = c.api("GET", f"/v1/tracks/{uuid.uuid4()}")
    check(status == 404, f"unknown recording answered {status}, want 404")


def start(c, track_id, session_id, **extra):
    return c.api("POST", "/v1/plays", {"track_id": track_id, "session_id": session_id, **extra})


def started(c, track_id, session_id, **extra):
    status, _, doc = start(c, track_id, session_id, **extra)
    check(status == 200 and isinstance(doc, dict), f"POST /v1/plays answered {status}")
    for field in ("grant", "play_id", "lease_epoch", "expires_at", "lease_expires_at", "heartbeat_interval_secs",
                  "stream_url"):
        check(field in doc, f"play response lacks {field}")
    check(isinstance(doc["grant"], str) and doc["grant"] and isinstance(doc["play_id"], str), "play has no grant")
    return doc


def heartbeat(c, sid, play):
    status, _, doc = c.api("POST", "/v1/plays/heartbeat",
                           {"session_id": sid, "play_id": play["play_id"], "lease_epoch": play["lease_epoch"]})
    check(status == 200 and isinstance(doc, dict), f"heartbeat answered {status}")
    return doc.get("lease")


def end(c, sid, play):
    status, _, doc = c.api("POST", f"/v1/plays/{urllib.parse.quote(play['play_id'], safe='')}/end",
                           {"session_id": sid, "lease_epoch": play["lease_epoch"]})
    check(status == 200 and isinstance(doc, dict), f"end answered {status}")
    return doc.get("lease")


def stream_ranges(c, track_id, play):
    """N5 + Range: the grant goes only to the paired origin's /play/{track_id}."""
    url = play["stream_url"]
    if url is None:
        return "unavailable"
    check(c.stream_origin is not None, "stream_url advertised for an API origin with no paired stream origin")
    want = f"{c.stream_origin}/play/{urllib.parse.quote(track_id, safe='')}"
    check(url == want, "stream_url is not the paired stream origin's /play/{track_id}")
    sizes = set()
    for lo in (0, RANGE):
        status, headers, body = c.send("GET", url, play["grant"], headers={"range": f"bytes={lo}-{lo + RANGE - 1}"})
        check(status == 206, f"Range read answered {status}, want 206")
        unit, _, rest = (headers.get("content-range") or "").partition(" ")
        span, _, size = rest.partition("/")
        check(unit == "bytes" and span == f"{lo}-{lo + len(body) - 1}" and size.isdigit() and 0 < len(body) <= RANGE
              and int(size) >= lo + len(body) and (len(body) == RANGE or int(size) == lo + len(body)),
              "Content-Range does not match the requested range and body")
        cache = {t.strip().lower() for t in (headers.get("cache-control") or "").split(",")}
        check("no-store" in cache, "stream response is cacheable")
        sizes.add(size)
    check(len(sizes) == 1, "Range responses disagree on the total length")
    return "streamed"


def plays_suite(c, track_id, max_streams, live):
    """N1 heartbeat, N6 release/handoff, N2 concurrent leases. `live` holds plays for cleanup."""
    a = f"acceptance-{uuid.uuid4()}"
    first = live[a] = started(c, track_id, a)
    stream = stream_ranges(c, track_id, first)
    check(heartbeat(c, a, first) == "active", "heartbeat on a live play is not active")
    renewed = started(c, track_id, a, play_id=first["play_id"])
    check(renewed["play_id"] == first["play_id"] and renewed["lease_epoch"] == first["lease_epoch"],
          "renewal did not continue the play")
    check(end(c, a, first) == "released", "end of a live play did not release it")
    check(end(c, a, first) == "expired", "repeated end is not idempotent")
    check(heartbeat(c, a, first) == "expired", "heartbeat after end is not expired")
    status, _, _ = start(c, track_id, a, play_id=first["play_id"])
    check(status == 409, f"renewal of an ended play answered {status}, want 409")
    second = live[a] = started(c, track_id, a)
    third = live[a] = started(c, track_id, a)
    check(heartbeat(c, a, second) == "superseded", "same-session start did not supersede")
    for sid in (f"acceptance-{uuid.uuid4()}" for _ in range(max_streams - 1)):
        live[sid] = started(c, track_id, sid)
    check(heartbeat(c, a, third) == "active", "other sessions displaced the first")
    over = f"acceptance-{uuid.uuid4()}"
    status, headers, doc = start(c, track_id, over)
    if status == 200 and isinstance(doc, dict) and "play_id" in doc:
        live[over] = doc  # an unexpected grant still gets ended
    check(status == 429 and headers.get("retry-after") and headers.get("x-plan-limit") == f"concurrent_streams={max_streams}",
          f"start over the concurrent-stream cap answered {status}, want 429 with x-plan-limit")
    for sid, play in list(live.items()):
        check(end(c, sid, play) == "released", "cleanup end did not release")
        del live[sid]
    return stream


def run(base, key, track_id, max_streams, access=None, stream_origins=None, require_stream=False, page_limit=100):
    c = Client(base, key, access, stream_origins)
    rows, complete = tracks_sweep(c, page_limit)
    check(rows, "the key's library has no tracks to sweep")
    check(not complete or track_id.lower() in {row[3] for row in rows}, "a complete sweep omitted the playback track")
    if page_limit > 1 and len(rows) > 1:
        # A small fixture can fit on the default page. Force a cursor round trip
        # and compare both rows to the same catalogue's wider sweep.
        first_two, _ = tracks_sweep(c, limit=1, max_pages=2)
        check(first_two == rows[:2], "track cursor did not return the next row from the catalogue sweep")
    track_read(c, max(rows, key=lambda row: any(ch.isalpha() for ch in row[3]))[3])  # prefer a lettered MBID
    live = {}
    try:
        stream = plays_suite(c, track_id, max_streams, live)
    finally:
        for sid, play in live.items():  # best effort: free leases a failed check left behind
            with contextlib.suppress(Failure, OSError, ValueError):
                end(c, sid, play)
    check(stream == "streamed" or not require_stream, "stream_url is null; Range leg required")
    return {"tracks": len(rows), "stream": stream, "max_streams": max_streams}


def main(argv=None, env=None):
    env = os.environ if env is None else env
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--max-streams", type=int, default=1, help="the key's plan max_concurrent_streams")
    ap.add_argument("--require-stream", action="store_true", help="fail when stream_url is null")
    args = ap.parse_args(argv)
    base, key = env.get("NNTUNE_ACCEPTANCE_BASE_URL"), env.get("NNTUNE_ACCEPTANCE_KEY")
    if not base or not key:
        print("SKIP: set NNTUNE_ACCEPTANCE_BASE_URL and NNTUNE_ACCEPTANCE_KEY to run")
        return 0
    access = {}
    if env.get("CF_ACCESS_CLIENT_ID"):
        access = {"cf-access-client-id": env["CF_ACCESS_CLIENT_ID"],
                  "cf-access-client-secret": env.get("CF_ACCESS_CLIENT_SECRET", "")}
    try:
        check(key.startswith("ntk_"), "NNTUNE_ACCEPTANCE_KEY must be an ntk_ key")
        check(env.get("NNTUNE_ACCEPTANCE_TRACK_ID"), "NNTUNE_ACCEPTANCE_TRACK_ID is required")
        out = run(base, key, env["NNTUNE_ACCEPTANCE_TRACK_ID"], args.max_streams, access,
                  require_stream=args.require_stream)
    except (Failure, OSError, KeyError, TypeError, ValueError) as err:
        detail = f": {err}" if isinstance(err, (Failure, KeyError)) else ""  # others may echo a header value
        print(f"FAIL: {type(err).__name__}{detail}", file=sys.stderr)
        return 1
    print("api acceptance: PASS " + json.dumps(out, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
