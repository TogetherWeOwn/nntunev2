#!/usr/bin/env python3
"""Production probe of the music bot's live-play API path.

`start` issues a temporary key on the bot's service account, then for each
query takes the first catalogue recordings the account can't play yet and
times the bot's NNTune calls: POST /v1/live-requests, POST /v1/plays, then
the player's first 4 MiB range read, accepted only on the bot's own rules
(206, exact range, full body, retries within 15 s). `verify` checks that the
same recordings now play from the library. `lyrics` follows the bot's /play
then lyrics: for each query it takes the first track the account can play, or
else asks for the first hit live (which admits a library track at no charge),
and reads its lyrics. The key is revoked on every exit;
a failed revoke fails the run. The timings cover the API path only (no
search, gateway, decode or voice), so they are named `api_*` and are not the
bot's own play_to_audio_ms. Nothing secret or member-identifying is printed:
recording MBIDs, titles, request states and timings only.
"""
import http.client
import json
import os
import re
import secrets
import statistics
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid

ORIGIN = os.environ.get("NNTUNE_ORIGIN", "https://nntune.com")
RANGE = 4 * 1024 * 1024
RANGE_BUDGET_SECS = 15  # the bot's per-range budget, retries included
RANGE_TRIES = 3
LIVE_TIMEOUT_SECS, CALL_TIMEOUT_SECS = 15, 10  # the bot's own client timeouts
AGENT = "nntune-live-play-probe"
LABEL = "live-play-probe-"
MAX_ITEMS = 8
BUDGET_SECS = 600  # stop starting work well inside the job's 15-minute limit
MBID = re.compile(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")


class Reply:
    def __init__(self, status, headers=None, body=b"", first_byte_at=None):
        self.status, self.headers, self.body, self.first_byte_at = status, headers or {}, body, first_byte_at

    def json(self):
        try:
            return json.loads(self.body) if self.body else None
        except ValueError:
            return None

    def header(self, name):
        return next((v for k, v in self.headers.items() if k.lower() == name), None)


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *_):
        return None  # a redirect would resend the bearer, maybe to another host


OPENER = urllib.request.build_opener(NoRedirect)


def call(bearer, method, url, body=None, headers=None, timeout=CALL_TIMEOUT_SECS):
    """One request, fully read inside the connection. Network errors are status 0."""
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(url if url.startswith("https://") else ORIGIN + url, data=data, method=method)
    req.add_header("user-agent", AGENT)
    req.add_header("authorization", f"Bearer {bearer}")
    if data is not None:
        req.add_header("content-type", "application/json")
    for name, value in (headers or {}).items():
        req.add_header(name, value)
    try:
        with OPENER.open(req, timeout=timeout) as resp:
            first = resp.read(1)
            at = time.monotonic()
            return Reply(resp.status, dict(resp.headers), first + resp.read(), at)
    except urllib.error.HTTPError as err:
        return Reply(err.code, dict(err.headers), err.read())
    except (urllib.error.URLError, http.client.HTTPException, OSError):
        return Reply(0)


def mask(value):
    print(f"::add-mask::{value}", flush=True)


def issue_key(seed, label):
    listed = call(seed, "GET", "/v1/internal/service-credentials")
    accounts = (listed.json() or {}).get("accounts", [])
    if listed.status != 200 or len(accounts) != 1:
        sys.exit(f"expected exactly one service account, got HTTP {listed.status} with {len(accounts)}")
    user_id = accounts[0]["user_id"]
    mask(user_id)
    sweep(seed)
    issued = call(seed, "POST", "/v1/internal/service-credentials", {"user_id": user_id, "label": label})
    key = issued.json() or {}
    if issued.status != 201 or "secret" not in key or "id" not in key:
        sweep(seed)
        sys.exit(f"key issue refused: HTTP {issued.status}")
    mask(key["secret"])
    return user_id, key["id"], key["secret"], label


def revoke_key(seed, user_id, key_id, label):
    reply = call(seed, "POST", "/v1/internal/service-credentials/revoke", {"user_id": user_id, "id": key_id})
    if reply.status not in (200, 204):
        sys.exit(f"probe key NOT revoked (HTTP {reply.status}); revoke the key labelled {label}")
    print("probe key revoked")


def sweep(seed):
    """Revokes every live probe key: one left by a cancelled run or a timed-out issue."""
    listed = call(seed, "GET", "/v1/internal/service-credentials")
    if listed.status != 200:
        sys.exit(f"could not list keys (HTTP {listed.status}); a {LABEL}* key may still be live")
    for account in (listed.json() or {}).get("accounts", []):
        for cred in account.get("credentials", []):
            label = str(cred.get("label") or "")
            if label.startswith(LABEL) and not cred.get("revoked_at"):
                revoke_key(seed, account["user_id"], cred["id"], label)


def flac_info(head):
    if head[:4] != b"fLaC" or len(head) < 26:
        return None
    info = head[8:26]
    rate = (info[10] << 12) | (info[11] << 4) | (info[12] >> 4)
    channels = ((info[12] >> 1) & 0x7) + 1
    bits = (((info[12] & 0x1) << 4) | (info[13] >> 4)) + 1
    return f"{rate} Hz/{bits}-bit/{channels}ch"


def first_range(grant, url):
    """The player's first read: retried like the bot, accepted only on its rules.
    Returns the reply, attempts, when the last attempt began, and any refusal."""
    deadline, attempts = time.monotonic() + RANGE_BUDGET_SECS, 0
    while True:
        attempts += 1
        began = time.monotonic()
        reply = call(grant, "GET", url, headers={"range": f"bytes=0-{RANGE - 1}"},
                     timeout=max(deadline - began, 0.1))
        if time.monotonic() > deadline:
            return reply, attempts, began, f"over the bot's {RANGE_BUDGET_SECS} s budget"
        if reply.status in (0, 500, 502, 503, 504):
            try:
                wait = float(reply.header("retry-after") or 0.1 * attempts)
            except ValueError:
                wait = 0.1 * attempts
            if attempts < RANGE_TRIES and time.monotonic() + wait < deadline:
                time.sleep(wait)
                continue
            return reply, attempts, began, f"gave up after HTTP {reply.status}"
        match = re.fullmatch(r"bytes 0-(\d+)/(\d+)", reply.header("content-range") or "")
        if reply.status != 206 or not match:
            return reply, attempts, began, f"HTTP {reply.status} without a 0- range"
        end, total = int(match[1]), int(match[2])
        if end != min(RANGE, total) - 1 or len(reply.body) != end + 1:
            return reply, attempts, began, "short or wrong range"
        return reply, attempts, began, None


def play(bot, mbid, session):
    """One player start; returns fields plus the time the first range was usable."""
    started = time.monotonic()
    issued = call(bot, "POST", "/v1/plays", {"track_id": mbid, "session_id": session})
    grant = issued.json() or {}
    plays_ms = round((time.monotonic() - started) * 1000)
    if issued.status != 200 or not {"grant", "stream_url", "play_id", "lease_epoch"} <= grant.keys():
        code = grant.get("code") if isinstance(grant, dict) else None
        return {"plays_status": issued.status, "plays_ms": plays_ms,
                "plays_error": code if isinstance(code, str) else None}, None
    mask(grant["grant"])
    t = time.monotonic()
    reply, attempts, began, refused = first_range(grant["grant"], grant["stream_url"])
    done = time.monotonic()
    row = {"plays_ms": plays_ms, "grant": grant["grant"].split(".", 1)[0], "range_status": reply.status,
           "range_attempts": attempts, "range_ms": round((done - t) * 1000),
           "total": (reply.header("content-range") or "").rpartition("/")[2], "flac": flac_info(reply.body)}
    if reply.first_byte_at:
        row["ttfb_ms"] = round((reply.first_byte_at - began) * 1000)
    if refused:
        row["refused"] = refused
    call(bot, "POST", f"/v1/plays/{grant['play_id']}/end", {"session_id": session, "lease_epoch": grant["lease_epoch"]})
    return row, done if not refused and row["flac"] else None


def start(bot, queries, session, rows, deadline):
    for query in queries:
        if time.monotonic() > deadline:
            rows.append({"query": query, "skipped": "time budget"})
            continue
        found = call(bot, "GET", "/v1/search?" + urllib.parse.urlencode({"q": query, "type": "track", "limit": "10"}))
        candidates = [t for t in (found.json() or {}).get("tracks", []) if t.get("available") is False][:3]
        row = {"query": query, "search_status": found.status, "candidates": len(candidates)}
        rows.append(row)
        for track in candidates:
            mbid = str(track.get("mbid", "")).lower()
            if not MBID.fullmatch(mbid):
                continue
            t0 = time.monotonic()
            live = call(bot, "POST", "/v1/live-requests", {"mbid": mbid}, timeout=LIVE_TIMEOUT_SECS)
            row.update({"mbid": mbid, "title": track.get("title"), "artist": track.get("artist"),
                        "live_status": live.status, "live": (live.json() or {}).get("status"),
                        "live_ms": round((time.monotonic() - t0) * 1000)})
            if row["live"] == "live":
                played, usable_at = play(bot, mbid, session)
                row.update(played)
                if usable_at:
                    row["api_live_to_first_range_ms"] = round((usable_at - t0) * 1000)
                break


def verify(bot, mbids, session, rows, deadline):
    for mbid in mbids:
        if time.monotonic() > deadline:
            rows.append({"mbid": mbid, "skipped": "time budget"})
            continue
        track = call(bot, "GET", f"/v1/tracks/{mbid}")
        played, usable_at = play(bot, mbid, session)
        rows.append({"mbid": mbid, "track_status": track.status, "title": (track.json() or {}).get("title"),
                     "playable": usable_at is not None, **played})
    mine = call(bot, "GET", "/v1/me/track-requests")
    body = mine.json() or {}
    asked = {r.get("mbid"): r for r in body.get("requests", [])}
    for row in rows:
        req = asked.get(row["mbid"]) or {}
        row["request"] = {k: req.get(k) for k in ("status", "progress", "fulfilment", "created_at", "resolved_at")
                          if k in req}
    return {"requests_status": mine.status, "quota": body.get("quota")}


def lyrics(bot, queries, rows, deadline):
    for query in queries:
        if time.monotonic() > deadline:
            rows.append({"query": query, "skipped": "time budget"})
            continue
        found = call(bot, "GET", "/v1/search?" + urllib.parse.urlencode({"q": query, "type": "track", "limit": "10"}))
        tracks = (found.json() or {}).get("tracks", [])
        track = next((t for t in tracks if t.get("available") is True), tracks[0] if tracks else None)
        row = {"query": query, "search_status": found.status}
        rows.append(row)
        mbid = str((track or {}).get("mbid", "")).lower()
        if MBID.fullmatch(mbid):
            if track.get("available") is False:
                live = call(bot, "POST", "/v1/live-requests", {"mbid": mbid}, timeout=LIVE_TIMEOUT_SECS)
                said = live.json()
                row["live"] = said.get("status") if isinstance(said, dict) else live.status
            reply = call(bot, "GET", f"/v1/tracks/{mbid}/lyrics")
            body = reply.json()
            row.update({"mbid": mbid, "title": track.get("title"), "artist": track.get("artist"),
                        "lyrics_status": reply.status,
                        "lyrics_fields": sorted(body) if isinstance(body, dict) else None})


def main():
    mode, seed = sys.argv[1], os.environ["REQUEST_SEED_KEY"]
    if mode == "sweep":
        return sweep(seed)
    out = sys.argv[2]
    if mode in ("start", "lyrics"):
        items = [q.strip() for q in os.environ.get("PROBE_QUERIES", "").split(";") if q.strip()][:MAX_ITEMS]
    else:
        items = [m.strip().lower() for m in os.environ.get("PROBE_MBIDS", "").split(",") if m.strip()][:MAX_ITEMS]
        if not all(MBID.fullmatch(m) for m in items):
            sys.exit("mbids must be recording MBIDs")
    if not items:
        sys.exit("nothing to probe")
    user_id, key_id, key, label = issue_key(seed, f"{LABEL}{int(time.time())}")
    deadline = time.monotonic() + BUDGET_SECS
    session, rows, report = secrets.token_hex(32), [], {"mode": mode}
    try:
        if mode == "start":
            # A recording nobody requested and no library holds should be refused (403), not 503.
            report["control"] = play(key, str(uuid.uuid4()), session)[0]
            start(key, items, session, rows, deadline)
        elif mode == "lyrics":
            lyrics(key, items, rows, deadline)
        else:
            report.update(verify(key, items, session, rows, deadline))
    except Exception as err:  # the type only: exception text could carry a URL or header
        report["error"] = type(err).__name__
    finally:
        try:
            timed = [r["api_live_to_first_range_ms"] for r in rows if "api_live_to_first_range_ms" in r]
            if mode == "start":
                report.update({"attempted": len(rows), "played": len(timed),
                               "api_live_to_first_range_p50_ms": statistics.median(timed) if timed else None,
                               "api_live_to_first_range_max_ms": max(timed) if timed else None})
            report["rows"] = rows
            with open(out, "w") as fh:
                json.dump(report, fh, indent=2)
        finally:
            revoke_key(seed, user_id, key_id, label)


if __name__ == "__main__":
    main()
