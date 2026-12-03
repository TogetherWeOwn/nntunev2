"""Apply and require the protected production web Worker's non-versioned observability settings."""

from decimal import Decimal
import http.client
import json
import os
from pathlib import Path
import re
import sys
import tomllib

sys.path.insert(0, str(Path(__file__).resolve().parent))

from staging_api_identity import HOST, Unavailable, decode, field, provider_result, read_response, require, valid

NAME = "nntune-web"
HEX_ID = re.compile(r"[0-9a-f]{32}")
WRANGLER = Path(__file__).resolve().parents[2] / "apps/web/wrangler.toml"


def reviewed_observability(path=WRANGLER):
    """The reviewed `[env.production.observability]` block; versions upload omits it."""
    settings = tomllib.loads(Path(path).read_text())["env"]["production"]["observability"]
    if not isinstance(settings, dict) or settings.get("redact_query_string") is not True:
        raise ValueError("production observability must redact query strings")
    return settings


class OutcomeUnknown(Unavailable):
    """The write may have committed: only the transport failed."""


def provider_patch(path, token, body):
    # Fixed TLS origin, one JSON PATCH, no redirects, proxy, retries or response logs.
    conn, sent = http.client.HTTPSConnection(HOST, timeout=10), False
    try:
        conn.connect()  # A refused connection or failed handshake sent nothing: never reconcile it.
        sent = True
        conn.request("PATCH", path, body=json.dumps(body).encode(), headers={
            "Authorization": f"Bearer {token}", "Content-Type": "application/json",
            "Cache-Control": "no-cache, no-store",
        })
        with conn.sock.makefile("rb") as stream:
            raw = read_response(stream, "settings")
    except (http.client.HTTPException, OSError, ValueError, Unavailable) as error:
        if isinstance(error, Unavailable) and str(error) != "provider-transport":
            raise  # Denied or a non-200 status: the write was refused.
        if not sent:
            raise Unavailable("provider-transport") from None
        # Only a timeout or reset may hide a committed write; a malformed reply is never reconciled.
        lost = isinstance(error, (http.client.HTTPException, OSError))
        raise OutcomeUnknown("provider-transport" if lost else "settings-unverified") from None
    finally:
        conn.close()
    payload = decode(raw, "provider-response-shape")
    result = field(payload, "result")
    require(field(payload, "success") is True and field(payload, "errors") == [] and isinstance(result, dict),
            "provider-response-shape")
    return result


def pinned(env, read):
    """Return the account Workers path and token once the immutable Worker ID names nntune-web."""
    account, worker, token = (env.get(key) for key in (
        "CLOUDFLARE_ACCOUNT_ID", "WORKER_ID", "CLOUDFLARE_API_TOKEN",
    ))
    if not (valid(HEX_ID, account) and valid(HEX_ID, worker)
            and valid(re.compile(r"[\x21-\x7e]{1,512}"), token)):
        return None
    workers = f"/client/v4/accounts/{account}/workers"
    identity = read(f"{workers}/workers/{worker}", token)
    if field(identity, "id") != worker or field(identity, "name") != NAME:
        return None
    return workers, token


def includes(actual, expected):
    if isinstance(expected, dict):
        return isinstance(actual, dict) and all(includes(actual.get(key), value) for key, value in expected.items())
    if isinstance(actual, bool) or isinstance(expected, bool):
        return actual is expected
    if isinstance(actual, (int, float, Decimal)) and isinstance(expected, (int, float, Decimal)):
        # The response decoder yields Decimal; TOML yields float. Compare decimal text.
        return Decimal(str(actual)) == Decimal(str(expected))
    return actual == expected


def verify(env, read=provider_result):
    target = pinned(env, read)
    if target is None:
        return False
    workers, token = target
    settings = read(f"{workers}/scripts/{NAME}/settings", token)
    return field(field(settings, "observability"), "redact_query_string") is True


def apply(env, read=provider_result, patch=provider_patch, settings=None):
    settings = reviewed_observability() if settings is None else settings
    target = pinned(env, read)
    if target is None:
        return False
    workers, token = target
    path = f"{workers}/scripts/{NAME}/script-settings"
    try:
        result = patch(path, token, {"observability": settings})
    except OutcomeUnknown as error:
        if str(error) != "provider-transport":
            raise
        # A sent write whose response was lost may have committed: decide from a fresh read.
        try:
            result = read(path, token)
        except Unavailable:
            raise OutcomeUnknown("settings-unverified") from None
    return includes(field(result, "observability"), settings)


if __name__ == "__main__":
    mode = sys.argv[1:] or ["verify"]
    if mode not in (["verify"], ["apply"]):
        raise SystemExit("usage: production_web_redaction.py [verify|apply]")
    try:
        ok = (apply if mode == ["apply"] else verify)(os.environ)
    except OutcomeUnknown:
        print("::error::Production Worker observability write unverified; read its settings before retrying")
        raise SystemExit(1)
    except Exception:
        ok = False
    if mode == ["apply"]:
        print("Reviewed production Worker observability applied" if ok
              else "::error::Reviewed production Worker observability not applied")
    else:
        print("Production Worker redaction verified" if ok else "::error::Production Worker redaction unverified")
    raise SystemExit(not ok)
