#!/usr/bin/env python3
"""Delete finished parallel test sites on Cloudflare. No AI, stdlib only.

Owner rule 2026-12-04 (via MausBot): test sites live on *.workers.dev only and
are cleaned up automatically. Vendored from the shared test-site-sweep tool.

Owner tag = name prefix. Every test-site resource is named
    ts-<project>-<key>[-<role>]
where <key> is `pr<N>` for a pull request or a row slug of lower-case
letters and digits only (no hyphens: the first hyphen after the key starts
the role). The Worker
and its D1 databases, R2 buckets, queues, KV namespaces and Hyperdrive configs
share the `ts-<project>-<key>` prefix, so deleting a key deletes all of it
(Worker secrets go with the Worker).

A key is deleted when ANY of:
  * its PR is merged or closed;
  * nothing under it changed for --idle-hours (default 24);
  * it is older than --max-hours (default 72), counted from first creation;
    a longer-lived site is deleted and recreated, never kept.
A ts- Worker with a custom domain breaks the workers.dev-only rule: the domain
is detached, the site deleted, and the run exits 2 so it shows red.

Env: CLOUDFLARE_API_TOKEN, CLOUDFLARE_ACCOUNT_ID, GITHUB_TOKEN (PR lookups),
GITHUB_REPOSITORY. Dry run unless --apply (a dry run still writes the
first-seen marker key `__ts_sweep_seen` into ts- KV namespaces).
"""
import argparse
from collections.abc import Callable, Iterable, Mapping, Sequence
from dataclasses import dataclass
import datetime as dt
import json
import os
from pathlib import Path
import re
import sys
from typing import Protocol
import urllib.error
import urllib.parse
import urllib.request

_SCRIPTS_DIR = str(Path(__file__).resolve().parents[2])
if _SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, _SCRIPTS_DIR)

from json_boundary import (
    JsonObject,
    JsonValue,
    canonical_json,
    decode_json,
    expect_list,
    expect_object,
    is_object,
    optional_bool,
    optional_int,
    optional_object,
    optional_str,
    optional_value,
    require_field,
    require_str,
)

CF = "https://api.cloudflare.com/client/v4"


@dataclass(frozen=True)
class SweepItem:
    kind: str
    name: str
    id: str | int | None
    created: dt.datetime | None
    modified: dt.datetime | None
    extra_payload: object = None


@dataclass(frozen=True)
class DomainBreach:
    id: str
    service: str
    hostname: str | None


class CloudflareClient(Protocol):
    @property
    def a(self) -> str: ...
    @property
    def t(self) -> str: ...
    @property
    def http(self) -> Callable[..., tuple[int, object]]: ...
    def get_all(self, path: str, key: str | None = None) -> Sequence[object]: ...
    def kv_seen(self, ns_id: str, now: dt.datetime) -> dt.datetime | None: ...
    def delete(self, path: str) -> tuple[bool, int, object]: ...


def http(
    method: str,
    url: str,
    token: str,
    body: object = None,
    ctype: str = "application/json",
) -> tuple[int, object]:
    data = None if body is None else (body if isinstance(body, bytes) else json.dumps(body).encode())
    req = urllib.request.Request(url, data=data, method=method)
    req.add_header("Authorization", f"Bearer {token}")
    if data is not None:
        req.add_header("Content-Type", ctype)
    try:
        with urllib.request.urlopen(req, timeout=60) as r:
            raw = r.read()
            try:
                return r.status, (decode_json(raw) if raw else {})
            except (ValueError, RecursionError):
                return r.status, {"raw": raw[:300].decode(errors="replace")}
    except urllib.error.HTTPError as e:
        raw = e.read()
        try:
            return e.code, decode_json(raw)
        except Exception:
            return e.code, {"raw": raw[:300].decode(errors="replace")}


def ts(s: str | None) -> dt.datetime | None:
    if not s:
        return None
    s = s.replace("Z", "+00:00")
    s = re.sub(r"\.(\d{6})\d+", r".\1", s)
    d = dt.datetime.fromisoformat(s)
    return d if d.tzinfo else d.replace(tzinfo=dt.timezone.utc)


def _as_item(raw: SweepItem | object) -> SweepItem:
    if isinstance(raw, SweepItem):
        return raw
    obj = expect_object(raw, label="extra sweep item")
    kind = require_str(obj, "kind", label="extra sweep item", non_empty=True)
    name = require_str(obj, "name", label="extra sweep item", non_empty=True)
    raw_id = require_field(obj, "id", label="extra sweep item")
    if raw_id is not None and (isinstance(raw_id, bool) or not isinstance(raw_id, (str, int))):
        raise ValueError("extra sweep item.id must be a string, integer, or null")
    created = optional_value(obj, "created")
    if created is not None and not isinstance(created, dt.datetime):
        raise ValueError("extra sweep item.created must be a datetime or null")
    modified = optional_value(obj, "modified")
    if modified is not None and not isinstance(modified, dt.datetime):
        raise ValueError("extra sweep item.modified must be a datetime or null")
    return SweepItem(kind=kind, name=name, id=raw_id, created=created, modified=modified, extra_payload=raw)


class Cloudflare:
    def __init__(
        self,
        token: str,
        account: str,
        http: Callable[..., tuple[int, object]] = http,
    ) -> None:
        self.t, self.a, self.http = token, account, http

    def get_all(self, path: str, key: str | None = None) -> list[JsonObject]:
        out: list[JsonObject] = []
        page = 1
        cursor: str | None = None
        seen: set[str] = set()
        while True:
            sep = "&" if "?" in path else "?"
            q = f"cursor={urllib.parse.quote(cursor)}" if cursor else f"page={page}"
            code, body = self.http("GET", f"{CF}/accounts/{self.a}/{path}{sep}{q}&per_page=100", self.t)
            if code != 200:
                raise RuntimeError(f"GET {path}: {code} {str(body)[:200]}")
            body_obj = expect_object(body, label=f"Cloudflare GET {path} response")
            if optional_bool(body_obj, "success", label=f"Cloudflare GET {path} response") is False:
                raise RuntimeError(f"GET {path}: Cloudflare returned success=false")
            raw_res = require_field(body_obj, "result", label=f"Cloudflare GET {path} response")
            if raw_res is None:
                entries: list[JsonValue] = []
            elif is_object(raw_res):
                # R2 buckets wrap the list inside a result object.
                nested_key = key or "buckets"
                nested = require_field(
                    expect_object(raw_res, label=f"Cloudflare GET {path}.result"),
                    nested_key,
                    label=f"Cloudflare GET {path}.result",
                )
                entries = [] if nested is None else expect_list(nested, label=f"Cloudflare GET {path}.result.{nested_key}")
            else:
                entries = expect_list(raw_res, label=f"Cloudflare GET {path}.result")
            rows = [expect_object(row, label=f"Cloudflare GET {path}.result[]") for row in entries]
            first = canonical_json(rows[0]) if rows else None
            if not rows or first is None or first in seen:
                return out
            seen.add(first)
            out.extend(rows)
            info = optional_object(body_obj, "result_info", label=f"Cloudflare GET {path} response") or JsonObject({})
            cursor = optional_str(info, "cursor", label=f"Cloudflare GET {path}.result_info")
            if cursor:
                continue
            total_count = optional_int(info, "total_count", label=f"Cloudflare GET {path}.result_info", low=0)
            if len(rows) < 100 or (total_count is not None and len(out) >= total_count):
                return out
            page += 1

    def kv_seen(self, ns_id: str, now: dt.datetime) -> dt.datetime | None:
        """KV namespaces carry no timestamps: keep a first-seen marker inside the
        namespace itself, so age and idle rules apply to it with no outside state."""
        url = f"{CF}/accounts/{self.a}/storage/kv/namespaces/{ns_id}/values/__ts_sweep_seen"
        code, body = self.http("GET", url, self.t)
        if code == 200:
            try:
                marker = expect_object(body, label="KV seen marker")
                seen = require_str(marker, "seen", label="KV seen marker", non_empty=True)
                return ts(seen)
            except ValueError:
                pass
        elif code != 404:
            return None
        c, _ = self.http(
            "PUT",
            url,
            self.t,
            json.dumps({"seen": now.strftime("%Y-%m-%dT%H:%M:%SZ")}).encode(),
            "text/plain",
        )
        return now if c == 200 else None

    def delete(self, path: str) -> tuple[bool, int, object]:
        code, body = self.http("DELETE", f"{CF}/accounts/{self.a}/{path}", self.t)
        return code in (200, 204, 404), code, body


def inventory(cf: CloudflareClient, prefix: str, now: dt.datetime | None = None) -> list[SweepItem]:
    """All ts- resources as typed SweepItem entries."""
    items: list[SweepItem] = []
    for raw_w in cf.get_all("workers/scripts"):
        w = expect_object(raw_w, label="Cloudflare worker")
        worker_id = require_str(w, "id", label="Cloudflare worker", non_empty=True)
        if worker_id.startswith(prefix):
            items.append(
                SweepItem(
                    kind="worker",
                    name=worker_id,
                    id=worker_id,
                    created=ts(optional_str(w, "created_on", label="Cloudflare worker")),
                    modified=ts(optional_str(w, "modified_on", label="Cloudflare worker")),
                )
            )
    for raw_d in cf.get_all("d1/database"):
        d = expect_object(raw_d, label="Cloudflare D1 database")
        name = require_str(d, "name", label="Cloudflare D1 database", non_empty=True)
        if name.startswith(prefix):
            items.append(
                SweepItem(
                    kind="d1",
                    name=name,
                    id=require_str(d, "uuid", label="Cloudflare D1 database", non_empty=True),
                    created=ts(optional_str(d, "created_at", label="Cloudflare D1 database")),
                    modified=None,
                )
            )
    for raw_b in cf.get_all("r2/buckets"):
        b = expect_object(raw_b, label="Cloudflare R2 bucket")
        name = require_str(b, "name", label="Cloudflare R2 bucket", non_empty=True)
        if name.startswith(prefix):
            items.append(
                SweepItem(
                    kind="r2",
                    name=name,
                    id=name,
                    created=ts(optional_str(b, "creation_date", label="Cloudflare R2 bucket")),
                    modified=None,
                )
            )
    for raw_q in cf.get_all("queues"):
        q = expect_object(raw_q, label="Cloudflare queue")
        q_name = require_str(q, "queue_name", label="Cloudflare queue", non_empty=True)
        if q_name.startswith(prefix):
            items.append(
                SweepItem(
                    kind="queue",
                    name=q_name,
                    id=require_str(q, "queue_id", label="Cloudflare queue", non_empty=True),
                    created=ts(optional_str(q, "created_on", label="Cloudflare queue")),
                    modified=ts(optional_str(q, "modified_on", label="Cloudflare queue")),
                )
            )
    for raw_k in cf.get_all("storage/kv/namespaces"):
        k = expect_object(raw_k, label="Cloudflare KV namespace")
        title = require_str(k, "title", label="Cloudflare KV namespace", non_empty=True)
        if title.startswith(prefix):
            ns_id = require_str(k, "id", label="Cloudflare KV namespace", non_empty=True)
            seen = cf.kv_seen(ns_id, now or dt.datetime.now(dt.timezone.utc))
            items.append(SweepItem(kind="kv", name=title, id=ns_id, created=seen, modified=None))
    for raw_h in cf.get_all("hyperdrive/configs"):
        h = expect_object(raw_h, label="Cloudflare Hyperdrive config")
        name = require_str(h, "name", label="Cloudflare Hyperdrive config", non_empty=True)
        if name.startswith(prefix):
            items.append(
                SweepItem(
                    kind="hyperdrive",
                    name=name,
                    id=require_str(h, "id", label="Cloudflare Hyperdrive config", non_empty=True),
                    created=ts(optional_str(h, "created_on", label="Cloudflare Hyperdrive config")),
                    modified=ts(optional_str(h, "modified_on", label="Cloudflare Hyperdrive config")),
                )
            )
    return items


def site_key(name: str, prefix: str) -> str:
    return prefix + name[len(prefix):].split("-")[0]


def pr_state(
    repo: str,
    number: int,
    token: str,
    http: Callable[..., tuple[int, object]] = http,
) -> str | None:
    code, body = http("GET", f"https://api.github.com/repos/{repo}/pulls/{number}", token)
    if code != 200:
        return None
    obj = expect_object(body, label="GitHub pull request response")
    return "merged" if optional_str(obj, "merged_at", label="GitHub pull request response") else optional_str(
        obj, "state", label="GitHub pull request response"
    )


def decide(
    groups: Mapping[str, list[SweepItem]],
    now: dt.datetime,
    idle_h: float,
    max_h: float,
    pr_lookup: Callable[[int], str | None],
    only: str | None = None,
) -> dict[str, str]:
    """groups: key -> items. Returns key -> reason for keys to delete."""
    out: dict[str, str] = {}
    for key, items in groups.items():
        if only and key != only and not any(i.name == only for i in items):
            continue
        times_c = [i.created for i in items if i.created is not None]
        times_m = [t for i in items if (t := i.modified or i.created) is not None]
        m = re.search(r"-pr(\d+)$", key)
        state = pr_lookup(int(m.group(1))) if m else None
        if state in ("merged", "closed"):
            out[key] = f"PR {state}"
        elif times_c and now - min(times_c) > dt.timedelta(hours=max_h):
            out[key] = f"older than {max_h} h"
        elif times_m and now - max(times_m) > dt.timedelta(hours=idle_h):
            out[key] = f"idle over {idle_h} h"
    return out


ORDER = {"worker": 0, "queue": 1, "hyperdrive": 2, "kv": 3, "d1": 4, "r2": 5}


def remove(cf: CloudflareClient, item: SweepItem) -> tuple[bool, int, object]:
    k = item.kind
    if k == "worker":
        return cf.delete(f"workers/scripts/{item.id}?force=true")
    if k == "d1":
        return cf.delete(f"d1/database/{item.id}")
    if k == "queue":
        return cf.delete(f"queues/{item.id}")
    if k == "kv":
        return cf.delete(f"storage/kv/namespaces/{item.id}")
    if k == "hyperdrive":
        return cf.delete(f"hyperdrive/configs/{item.id}")
    if k == "r2":
        ok, code, body = cf.delete(f"r2/buckets/{item.id}")
        if not ok:
            cf.http(
                "PUT",
                f"{CF}/accounts/{cf.a}/r2/buckets/{item.id}/lifecycle",
                cf.t,
                {
                    "rules": [
                        {
                            "id": "ts-sweep-expire",
                            "enabled": True,
                            "conditions": {"prefix": ""},
                            "deleteObjectsTransition": {"condition": {"type": "Age", "maxAge": 86400}},
                            "abortMultipartUploadsTransition": {"condition": {"type": "Age", "maxAge": 86400}},
                        }
                    ]
                },
            )
        return ok, code, body
    raise ValueError(k)


def custom_domain_breaches(cf: CloudflareClient, prefix: str) -> list[DomainBreach]:
    try:
        doms = cf.get_all("workers/domains")
    except RuntimeError as e:
        print(f"::warning::custom-domain check could not run: {e}")
        return []
    breaches: list[DomainBreach] = []
    for raw_d in doms:
        d = expect_object(raw_d, label="Cloudflare custom domain")
        service = optional_str(d, "service", label="Cloudflare custom domain") or ""
        if service.startswith(prefix):
            breaches.append(
                DomainBreach(
                    id=require_str(d, "id", label="Cloudflare custom domain", non_empty=True),
                    service=service,
                    hostname=optional_str(d, "hostname", label="Cloudflare custom domain"),
                )
            )
    return breaches


def main(
    argv: list[str] | None = None,
    cf: CloudflareClient | None = None,
    now: dt.datetime | None = None,
    pr_lookup: Callable[[int], str | None] | None = None,
    extra_inventory: Callable[[dt.datetime], Iterable[object]] | None = None,
    remove_extra: Callable[[object], tuple[bool, object, object]] | None = None,
) -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--project", required=True)
    ap.add_argument("--apply", action="store_true")
    ap.add_argument("--idle-hours", type=float, default=24)
    ap.add_argument("--max-hours", type=float, default=72)
    ap.add_argument("--only", help="limit to one site key or resource name")
    a = ap.parse_args(argv)
    if not re.fullmatch(r"[a-z0-9]{2,20}", a.project):
        raise SystemExit("project must be 2-20 lower-case letters/digits")
    prefix = f"ts-{a.project}-"
    cf = cf or Cloudflare(os.environ["CLOUDFLARE_API_TOKEN"], os.environ["CLOUDFLARE_ACCOUNT_ID"])
    now = now or dt.datetime.now(dt.timezone.utc)
    if pr_lookup is None:
        repo, gh = os.environ.get("GITHUB_REPOSITORY", ""), os.environ.get("GITHUB_TOKEN", "")
        pr_lookup = (lambda n: pr_state(repo, n, gh)) if repo and gh else (lambda n: None)
    rc = 0
    for d in custom_domain_breaches(cf, prefix):
        if a.only and site_key(d.service, prefix) != site_key(a.only, prefix):
            continue
        print(f"BREACH workers.dev-only: {d.service} has custom domain {d.hostname}; detaching")
        if a.apply:
            cf.delete(f"workers/domains/{d.id}")
        rc = 2
    items = inventory(cf, prefix, now)
    if extra_inventory:
        extra_items = [_as_item(raw) for raw in extra_inventory(now)]
        if extra_items and remove_extra is None:
            raise ValueError("extra_inventory returned items without remove_extra")
        items.extend(extra_items)
    groups: dict[str, list[SweepItem]] = {}
    for i in items:
        groups.setdefault(site_key(i.name, prefix), []).append(i)
    doomed = decide(groups, now, a.idle_hours, a.max_hours, pr_lookup, a.only)
    for key in sorted(groups):
        print(f"{key}: {len(groups[key])} resources, " + (f"DELETE ({doomed[key]})" if key in doomed else "keep"))
    deleted = failed = 0
    for key in doomed:
        cloud_incomplete = False
        for it in sorted(groups[key], key=lambda i: ORDER.get(i.kind, len(ORDER))):
            if not a.apply:
                print(f"  would delete {it.kind} {it.name}")
                continue
            if it.kind in ORDER:
                ok, code, _body = remove(cf, it)
                cloud_incomplete |= not ok
            elif cloud_incomplete:
                print(f"  pending {it.kind} {it.name}: Cloudflare cleanup incomplete")
                continue
            else:
                if remove_extra is None:
                    raise ValueError(f"extra item {it.kind!r} requires remove_extra")
                payload = it.extra_payload if it.extra_payload is not None else it
                ok, code, _body = remove_extra(payload)
            if not ok and it.kind == "r2" and code == 409:
                print(f"  pending r2 {it.name}: not empty, set to expire in 1 day; next sweep deletes it")
                continue
            print(f"  {'deleted' if ok else 'FAILED'} {it.kind} {it.name} ({code})")
            deleted += int(bool(ok))
            failed += int(not ok)
    print(f"summary: {len(groups)} test sites, {len(doomed)} due, {deleted} resources deleted, {failed} failed")
    if failed:
        rc = rc or 1
    return rc


if __name__ == "__main__":
    sys.exit(main())
