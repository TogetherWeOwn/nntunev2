#!/usr/bin/env python3
"""Production probe of the music bot's live-play API path.

`start` issues a temporary key on the bot's service account, then for each
query takes the first catalogue recording the account can't play yet and
times the bot's calls: POST /v1/live-requests, POST /v1/plays, then the first
4 MiB range read the player decodes from. `verify` checks that the same
recordings now play from the library. The key is revoked on every exit.
Nothing secret or member-identifying is printed: recording MBIDs, titles and
timings only.
"""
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

ORIGIN = os.environ.get("NNTUNE_ORIGIN", "https://nntune.com")
RANGE = 4 * 1024 * 1024
AGENT = "nntune-live-play-probe"
MAX_ITEMS = 8
BUDGET_SECS = 600  # stop starting work well inside the job's 15-minute limit
MBID = re.compile(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")


class Empty:
    def read(self, *_):
        return b""


class Http:
    def __init__(self, bearer):
        self.bearer = bearer

    def call(self, method, url, body=None, headers=None):
        data = None if body is None else json.dumps(body).encode()
        req = urllib.request.Request(url if url.startswith("https://") else ORIGIN + url, data=data, method=method)
        req.add_header("user-agent", AGENT)
        req.add_header("authorization", f"Bearer {self.bearer}")
        if data is not None:
            req.add_header("content-type", "application/json")
        for name, value in (headers or {}).items():
            req.add_header(name, value)
        try:
            with urllib.request.urlopen(req, timeout=60) as resp:
                return resp.status, dict(resp.headers), resp
        except urllib.error.HTTPError as err:
            return err.code, dict(err.headers), err
        except (urllib.error.URLError, TimeoutError, OSError):
            return 0, {}, Empty()

    def json(self, method, path, body=None):
        status, _, resp = self.call(method, path, body)
        raw = resp.read()
        try:
            return status, json.loads(raw) if raw else None
        except ValueError:
            return status, None


def mask(value):
    print(f"::add-mask::{value}", flush=True)


def issue_key(seed, label):
    admin = Http(seed)
    status, listed = admin.json("GET", "/v1/internal/service-credentials")
    if status != 200 or not listed or len(listed.get("accounts", [])) != 1:
        sys.exit(f"expected exactly one service account, got status {status}")
    user_id = listed["accounts"][0]["user_id"]
    mask(user_id)
    status, issued = admin.json("POST", "/v1/internal/service-credentials", {"user_id": user_id, "label": label})
    if status != 201 or not issued:
        revoke_labelled(admin, user_id, label)
        sys.exit(f"key issue refused: {status}")
    mask(issued["secret"])
    return admin, user_id, issued["id"], issued["secret"]


def revoke_key(admin, user_id, key_id):
    status, _ = admin.json("POST", "/v1/internal/service-credentials/revoke", {"user_id": user_id, "id": key_id})
    if status not in (200, 204):
        sys.exit(f"probe key NOT revoked: HTTP {status}; revoke it by its label")
    print("probe key revoked")


def revoke_labelled(admin, user_id, label):
    """A timed-out issue may still have stored a key; find it by its unique label."""
    _, listed = admin.json("GET", "/v1/internal/service-credentials")
    for account in (listed or {}).get("accounts", []):
        for cred in account.get("credentials", []):
            if cred.get("label") == label and not cred.get("revoked_at"):
                revoke_key(admin, user_id, cred["id"])


def flac_info(head):
    if head[:4] != b"fLaC" or len(head) < 26:
        return None
    info = head[8:26]
    rate = (info[10] << 12) | (info[11] << 4) | (info[12] >> 4)
    channels = ((info[12] >> 1) & 0x7) + 1
    bits = (((info[12] & 0x1) << 4) | (info[13] >> 4)) + 1
    return f"{rate} Hz/{bits}-bit/{channels}ch"


def play(bot, mbid, session):
    """One player start: grant, first range, end. Returns (row fields, grant kind)."""
    t = time.monotonic()
    status, issued = bot.json("POST", "/v1/plays", {"track_id": mbid, "session_id": session})
    if status != 200 or not issued:
        return {"plays_status": status}, None
    mask(issued["grant"])
    plays_ms = round((time.monotonic() - t) * 1000)
    t = time.monotonic()
    status, headers, resp = Http(issued["grant"]).call("GET", issued["stream_url"], headers={"range": f"bytes=0-{RANGE - 1}"})
    first = resp.read(1)
    ttfb_ms = round((time.monotonic() - t) * 1000)
    body = first + resp.read()
    done = time.monotonic()
    range_ms = round((done - t) * 1000)
    total = (headers.get("Content-Range") or headers.get("content-range") or "").rpartition("/")[2]
    bot.json("POST", f"/v1/plays/{issued['play_id']}/end",
             {"session_id": session, "lease_epoch": issued["lease_epoch"]})
    row = {"plays_ms": plays_ms, "range_status": status, "ttfb_ms": ttfb_ms, "first_range_ms": range_ms,
           "bytes": len(body), "total": total, "flac": flac_info(body), "done": done}
    return row, issued["grant"].split(".", 1)[0]


def start(bot, queries, session):
    rows, deadline = [], time.monotonic() + BUDGET_SECS
    for query in queries:
        if time.monotonic() > deadline:
            rows.append({"query": query, "skipped": "time budget"})
            continue
        status, found = bot.json("GET", "/v1/search?" + urllib.parse.urlencode({"q": query, "type": "track", "limit": "10"}))
        candidates = [t for t in (found or {}).get("tracks", []) if t.get("available") is False][:3]
        row = {"query": query, "search_status": status}
        for track in candidates:
            mbid = track["mbid"].lower()
            t0 = time.monotonic()
            status, live = bot.json("POST", "/v1/live-requests", {"mbid": mbid})
            live_ms = round((time.monotonic() - t0) * 1000)
            row.update({"mbid": mbid, "title": track.get("title"), "artist": track.get("artist"),
                        "live_status": status, "live": (live or {}).get("status"), "live_ms": live_ms})
            if row["live"] == "live":
                played, kind = play(bot, mbid, session)
                done = played.pop("done", None)
                row.update(played, grant=kind)
                if done is not None and played.get("flac"):
                    row["play_to_audio_ms"] = round((done - t0) * 1000)
                break
        rows.append(row)
    return rows


def verify(bot, mbids, session):
    rows = []
    for mbid in mbids:
        status, track = bot.json("GET", f"/v1/tracks/{mbid}")
        played, kind = play(bot, mbid, session)
        played.pop("done", None)
        rows.append({"mbid": mbid, "track_status": status, "title": (track or {}).get("title"), **played, "grant": kind})
    status, requests = bot.json("GET", "/v1/me/track-requests")
    asked = {r.get("target_mbid") or r.get("mbid"): r for r in (requests or {}).get("requests", [])}
    for row in rows:
        req = asked.get(row["mbid"]) or {}
        row["request"] = {k: req.get(k) for k in ("status", "progress", "charged", "created_at") if k in req}
    return rows, {"requests_status": status, "quota": {k: v for k, v in (requests or {}).items() if k != "requests"}}


def main():
    mode = sys.argv[1]
    seed = os.environ["REQUEST_SEED_KEY"]
    admin, user_id, key_id, key = issue_key(seed, f"live-play-probe-{int(time.time())}")
    session = secrets.token_hex(32)
    try:
        bot = Http(key)
        if mode == "start":
            queries = [q.strip() for q in os.environ["PROBE_QUERIES"].split(";") if q.strip()][:MAX_ITEMS]
            rows = start(bot, queries, session)
            audio = [r["play_to_audio_ms"] for r in rows if "play_to_audio_ms" in r]
            summary = {"n": len(audio), "p50_ms": statistics.median(audio) if audio else None,
                       "max_ms": max(audio) if audio else None}
            report = {"mode": mode, "summary": summary, "rows": rows}
        else:
            mbids = [m.strip().lower() for m in os.environ["PROBE_MBIDS"].split(",") if m.strip()][:MAX_ITEMS]
            if not all(MBID.fullmatch(m) for m in mbids):
                sys.exit("mbids must be recording MBIDs")
            rows, extra = verify(bot, mbids, session)
            report = {"mode": mode, "rows": rows, **extra}
    finally:
        revoke_key(admin, user_id, key_id)
    with open(sys.argv[2], "w") as out:
        json.dump(report, out, indent=2)


if __name__ == "__main__":
    main()
