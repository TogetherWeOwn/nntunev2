#!/usr/bin/env python3
"""Report cover-art errors, art edge cache hits, API latency and Worker errors from Cloudflare.

Reads CLOUDFLARE_API_TOKEN, CLOUDFLARE_ACCOUNT_ID and NNTUNE_ZONE_ID from the environment.
Exit 0 when no threshold is breached, 1 on a breach, 2 on bad usage.
"""

import argparse
from collections import Counter
from datetime import datetime, timedelta, timezone
import json
import os
import sys
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

API = "https://api.cloudflare.com/client/v4"
ENV = ("CLOUDFLARE_API_TOKEN", "CLOUDFLARE_ACCOUNT_ID", "NNTUNE_ZONE_ID")
WORKERS = ("nntune-api", "nntune-stream", "nntune-mb-production", "nntune-web")
ART_PATHS = ("/v1/art/%", "/v1/release-groups/%/art", "/v1/releases/%/art", "/v1/artists/%/image")
CACHEABLE = {"hit", "miss", "expired", "revalidated", "updating", "stale"}
ART_ROUTE = r"(/artwork$|/v1/art/)"
NOT_MEMBER = ("/internal/", "unknown", "/healthz")
# (flag, section, key, "max" or "min"); a missing value passes a max and fails a min.
LIMITS = (
    ("max_art_5xx", "art_edge", "rate_5xx", "max"),
    ("max_art_5xx", "art_api", "rate_5xx", "max"),
    ("min_art_hit_rate", "art_edge", "cache_hit_rate", "min"),
    ("max_p50_ms", "latency_member", "p50_ms", "max"),
    ("max_p95_ms", "latency_member", "p95_ms", "max"),
    ("max_worker_errors", "workers", "errors", "max"),
)


class Unavailable(Exception):
    pass


def post(url, body):
    request = Request(url, json.dumps(body).encode(), {
        "Authorization": "Bearer " + os.environ["CLOUDFLARE_API_TOKEN"],
        "Content-Type": "application/json"})
    try:
        with urlopen(request, timeout=90) as response:
            data = json.load(response)
    except HTTPError as error:
        try:
            data = json.load(error)
        except ValueError:
            data = {}
        raise Unavailable(f"HTTP {error.code} {message(data)}".strip()) from None
    except (URLError, TimeoutError, ValueError) as error:
        raise Unavailable(type(error).__name__) from None
    if data.get("errors"):
        raise Unavailable(message(data))
    return data


def message(data):
    errors = data.get("errors") or [{}]
    return str(errors[0].get("message", ""))[:120]


def graphql(query, variables):
    return post(API + "/graphql", {"query": query, "variables": variables})["data"]["viewer"]


def telemetry(name, now, hours, filters, calculations, group_by=()):
    body = {
        "queryId": "cf-health-" + name, "view": "calculations", "limit": 500,
        "timeframe": {"from": int((now - timedelta(hours=hours)).timestamp() * 1000),
                      "to": int(now.timestamp() * 1000)},
        "parameters": {
            "filters": [string_filter("eq", "$metadata.service", "nntune-api"),
                        string_filter("eq", "event", "api.request.served")] + filters,
            "calculations": calculations,
            "groupBys": [{"type": kind, "value": key} for kind, key in group_by],
        },
    }
    url = f"{API}/accounts/{os.environ['CLOUDFLARE_ACCOUNT_ID']}/workers/observability/telemetry/query"
    return post(url, body)["result"]


def string_filter(operation, key, value):
    return {"key": key, "operation": operation, "type": "string", "value": value}


def ratio(part, whole):
    return part / whole if whole else None


def groups(aggregate):
    return {g["key"]: g["value"] for g in aggregate["groups"]}


def parse_edge(rows):
    # The zone dataset also logs the Worker's own Cache API calls, where a lookup miss is a 504
    # and a store is a 204. Visitors are `eyeball`; the Worker's edge cache is `edgeWorkerCacheAPI`.
    status, cache = Counter(), Counter()
    for row in rows:
        source = row["dimensions"]["requestSource"]
        if source == "eyeball":
            status[row["dimensions"]["edgeResponseStatus"]] += row["count"]
        elif source == "edgeWorkerCacheAPI":
            cache[row["dimensions"]["cacheStatus"]] += row["count"]
    total, errors = sum(status.values()), sum(n for s, n in status.items() if s >= 500)
    cacheable = sum(n for k, n in cache.items() if k in CACHEABLE)
    return {"requests": total, "5xx": errors, "rate_5xx": ratio(errors, total),
            "cache": dict(sorted(cache.items())), "cacheable": cacheable,
            "cache_hit_rate": ratio(cache["hit"], cacheable)}


def parse_art_api(result):
    status = Counter()
    for aggregate in result["calculations"][0]["aggregates"]:
        status[groups(aggregate)["fields.status_code"]] += aggregate["value"]
    total, errors = sum(status.values()), sum(n for s, n in status.items() if s >= 500)
    return {"requests": total, "5xx": errors, "rate_5xx": ratio(errors, total)}


def parse_latency(result):
    value = {c["calculation"].split("(")[0]: (c["aggregates"] or [{"value": None}])[0]["value"]
             for c in result["calculations"]}
    return {"requests": value["count"] or 0, "p50_ms": value["median"], "p95_ms": value["p95"]}


def parse_workers(overall, by_status):
    scripts = {name: {"requests": 0, "errors": 0, "p50_ms": None, "p95_ms": None, "statuses": {}}
               for name in WORKERS}
    for row in overall:
        script = scripts[row["dimensions"]["scriptName"]]
        script.update(requests=row["sum"]["requests"], errors=row["sum"]["errors"],
                      p50_ms=row["quantiles"]["wallTimeP50"] / 1000,
                      p95_ms=row["quantiles"]["wallTimeP95"] / 1000)
    for row in by_status:
        status = row["dimensions"]["status"]
        if status != "success":
            scripts[row["dimensions"]["scriptName"]]["statuses"][status] = row["sum"]["requests"]
    return {"errors": sum(s["errors"] for s in scripts.values()), "scripts": scripts}


def fetch_edge(now, hours):
    query = """query($z: String!, $f: ZoneHttpRequestsAdaptiveGroupsFilter_InputObject!) {
      viewer { zones(filter: {zoneTag: $z}) {
        httpRequestsAdaptiveGroups(limit: 1000, filter: $f) {
          count dimensions { requestSource cacheStatus edgeResponseStatus } } } } }"""
    window = {"datetime_geq": iso(now - timedelta(hours=hours)), "datetime_leq": iso(now),
              "OR": [{"clientRequestPath_like": path} for path in ART_PATHS]}
    zone = graphql(query, {"z": os.environ["NNTUNE_ZONE_ID"], "f": window})["zones"][0]
    return parse_edge(zone["httpRequestsAdaptiveGroups"])


def fetch_workers(now, hours):
    query = """query($a: String!, $f: AccountWorkersInvocationsAdaptiveFilter_InputObject!) {
      viewer { accounts(filter: {accountTag: $a}) {
        overall: workersInvocationsAdaptive(limit: 100, filter: $f, orderBy: [scriptName_ASC]) {
          dimensions { scriptName } sum { requests errors } quantiles { wallTimeP50 wallTimeP95 } }
        byStatus: workersInvocationsAdaptive(limit: 500, filter: $f, orderBy: [scriptName_ASC, status_ASC]) {
          dimensions { scriptName status } sum { requests } } } } }"""
    window = {"datetime_geq": iso(now - timedelta(hours=hours)), "datetime_leq": iso(now),
              "scriptName_in": list(WORKERS)}
    account = graphql(query, {"a": os.environ["CLOUDFLARE_ACCOUNT_ID"], "f": window})["accounts"][0]
    return parse_workers(account["overall"], account["byStatus"])


def fetch_art_api(now, hours):
    result = telemetry("art", now, hours, [string_filter("regex", "fields.route", ART_ROUTE)],
                       [{"operator": "count"}],
                       [("string", "fields.route"), ("number", "fields.status_code")])
    return parse_art_api(result)


def fetch_latency(now, hours):
    duration = {"key": "fields.duration_ms", "keyType": "number"}
    result = telemetry("member", now, hours,
                       [string_filter("not_includes", "fields.route", part) for part in NOT_MEMBER],
                       [{"operator": "count"}, {"operator": "median", **duration},
                        {"operator": "p95", **duration}])
    return parse_latency(result)


def iso(moment):
    return moment.strftime("%Y-%m-%dT%H:%M:%SZ")


def collect(now, hours):
    fetchers = {"art_edge": fetch_edge, "art_api": fetch_art_api,
                "latency_member": fetch_latency, "workers": fetch_workers}
    report = {"window_hours": hours, "generated_at": iso(now)}
    for name, fetch in fetchers.items():
        try:
            report[name] = fetch(now, hours)
        except Unavailable as error:
            reason = str(error)
            for variable in ENV:
                reason = reason.replace(os.environ[variable], "***")
            report[name] = {"unavailable": reason}
    return report


def breaches(report, limits):
    found = []
    for flag, section, key, kind in LIMITS:
        limit = limits.get(flag)
        if limit is None:
            continue
        data = report[section]
        if "unavailable" in data:
            found.append(f"{flag}: {section} unavailable")
            continue
        value = data[key]
        if value is None and kind == "max":
            continue
        if value is None or (value > limit if kind == "max" else value < limit):
            shown = "n/a" if value is None else f"{value:.4g}"
            found.append(f"{flag}: {section}.{key} {shown} vs limit {limit:g}")
    return found


def pct(value):
    return "n/a" if value is None else f"{value * 100:.1f}%"


def ms(value):
    return "n/a" if value is None else f"{value:.0f} ms"


def render(report):
    lines = [f"Cloudflare health, last {report['window_hours']}h to {report['generated_at']}"]

    def section(title, name, describe):
        data = report[name]
        lines.append(f"{title}: unavailable: {data['unavailable']}" if "unavailable" in data
                     else f"{title}: {describe(data)}")

    section("Art 5xx, edge ", "art_edge", lambda d: f"{pct(d['rate_5xx'])} ({d['5xx']}/{d['requests']})")
    section("Art 5xx, API  ", "art_api", lambda d: f"{pct(d['rate_5xx'])} ({d['5xx']}/{d['requests']})")
    section("Art cache hit ", "art_edge", lambda d: (
        f"{pct(d['cache_hit_rate'])} of {d['cacheable']} lookups; cacheStatus "
        + (", ".join(f"{k}={v}" for k, v in d["cache"].items()) or "none seen")))
    section("Member latency", "latency_member",
            lambda d: f"p50 {ms(d['p50_ms'])}, p95 {ms(d['p95_ms'])} ({d['requests']} requests)")
    workers = report["workers"]
    if "unavailable" in workers:
        lines.append(f"Workers: unavailable: {workers['unavailable']}")
    else:
        lines.append(f"Workers: {workers['errors']} errors")
        for name, s in workers["scripts"].items():
            states = " ".join(f"{k}={v}" for k, v in sorted(s["statuses"].items())) or "-"
            lines.append(f"  {name:<22} {s['requests']:>6} req  wall p50 {ms(s['p50_ms'])}, "
                         f"p95 {ms(s['p95_ms'])}  errors {s['errors']}  {states}")
    return "\n".join(lines)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--hours", type=int, default=24)
    parser.add_argument("--json", action="store_true")
    for flag, kind, text in (("max-art-5xx", float, "art 5xx fraction, edge and API"),
                             ("min-art-hit-rate", float, "art edge cache hit fraction"),
                             ("max-p50-ms", float, "member-facing API p50"),
                             ("max-p95-ms", float, "member-facing API p95"),
                             ("max-worker-errors", int, "Worker errors across the four scripts")):
        parser.add_argument("--" + flag, type=kind, help="breach above/below this " + text)
    args = parser.parse_args(argv)
    missing = [name for name in ENV if not os.environ.get(name)]
    if missing or args.hours < 1:
        print("need " + ", ".join(missing) if missing else "--hours must be at least 1", file=sys.stderr)
        return 2
    report = collect(datetime.now(timezone.utc), args.hours)
    found = breaches(report, vars(args))
    report["breaches"] = found
    print(json.dumps(report, indent=2, sort_keys=True) if args.json else render(report))
    if found and not args.json:
        print("BREACH: " + "\nBREACH: ".join(found))
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
