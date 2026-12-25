#!/usr/bin/env python3
"""Report cover-art errors, art edge cache hits, API latency and Worker errors from Cloudflare."""

import argparse
from collections import Counter
from collections.abc import Callable, Mapping
from datetime import datetime, timedelta, timezone
import json
import os
from pathlib import Path
import sys
from typing import TypedDict
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

_SCRIPTS_DIR = str(Path(__file__).resolve().parents[1] / ".github" / "scripts")
if _SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, _SCRIPTS_DIR)

from json_boundary import (
    JsonObject,
    decode_json,
    expect_list,
    expect_object,
    has_field,
    object_keys,
    optional_list,
    optional_value,
    require_field,
    require_int,
    require_list,
    require_nullable_number,
    require_object,
    require_str,
)

API = "https://api.cloudflare.com/client/v4"
ENV = ("CLOUDFLARE_API_TOKEN", "CLOUDFLARE_ACCOUNT_ID", "NNTUNE_ZONE_ID")
WORKERS = ("nntune-api", "nntune-stream", "nntune-mb-production", "nntune-web")
ART_PATHS = ("/v1/art/%", "/v1/release-groups/%/art", "/v1/releases/%/art", "/v1/artists/%/image")
CACHEABLE = {"hit", "miss", "expired", "revalidated", "updating", "stale"}
ART_ROUTE = r"(/artwork$|/v1/art/)"
NOT_MEMBER = ("/internal/", "unknown", "/healthz")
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


class WorkerScriptStats(TypedDict):
    requests: int
    errors: int
    p50_ms: float | None
    p95_ms: float | None
    statuses: dict[str, int]


class WorkersReport(TypedDict):
    errors: int
    scripts: dict[str, WorkerScriptStats]


def post(url: str, body: dict[str, object]) -> JsonObject:
    request = Request(
        url,
        json.dumps(body).encode(),
        {
            "Authorization": "Bearer " + os.environ["CLOUDFLARE_API_TOKEN"],
            "Content-Type": "application/json",
        },
    )
    try:
        with urlopen(request, timeout=90) as response:
            raw = decode_json(response.read())
    except HTTPError as error:
        try:
            err_data = expect_object(decode_json(error.read()), label="Cloudflare error", error=Unavailable)
        except (Unavailable, ValueError, RecursionError):
            err_data = JsonObject({})
        raise Unavailable(f"HTTP {error.code} {message(err_data)}".strip()) from None
    except (URLError, TimeoutError, ValueError, RecursionError) as error:
        raise Unavailable(type(error).__name__) from None
    data = expect_object(raw, label="Cloudflare response", error=Unavailable)
    if optional_value(data, "errors"):
        raise Unavailable(message(data))
    return data


def message(data: object) -> str:
    try:
        obj = expect_object(data, label="Cloudflare response")
        errors = optional_list(obj, "errors", label="Cloudflare response")
    except ValueError:
        return ""
    if not errors:
        return ""
    first = errors[0]
    try:
        first_obj = expect_object(first, label="Cloudflare error")
    except ValueError:
        return str(first)[:120]
    raw_msg = optional_value(first_obj, "message")
    return "" if raw_msg is None else str(raw_msg)[:120]


def graphql(query: str, variables: dict[str, object]) -> JsonObject:
    payload = post(API + "/graphql", {"query": query, "variables": variables})
    data = require_object(payload, "data", label="GraphQL response", error=Unavailable)
    return require_object(data, "viewer", label="GraphQL response.data", error=Unavailable)


def telemetry(
    name: str,
    now: datetime,
    hours: int,
    filters: list[dict[str, object]],
    calculations: list[dict[str, object]],
    group_by: tuple[tuple[str, str], ...] = (),
) -> JsonObject:
    body: dict[str, object] = {
        "queryId": "cf-health-" + name,
        "view": "calculations",
        "limit": 500,
        "timeframe": {
            "from": int((now - timedelta(hours=hours)).timestamp() * 1000),
            "to": int(now.timestamp() * 1000),
        },
        "parameters": {
            "filters": [
                string_filter("eq", "$metadata.service", "nntune-api"),
                string_filter("eq", "event", "api.request.served"),
            ]
            + filters,
            "calculations": calculations,
            "groupBys": [{"type": kind, "value": key} for kind, key in group_by],
        },
    }
    url = f"{API}/accounts/{os.environ['CLOUDFLARE_ACCOUNT_ID']}/workers/observability/telemetry/query"
    payload = post(url, body)
    return require_object(payload, "result", label="Telemetry response", error=Unavailable)


def string_filter(operation: str, key: str, value: str) -> dict[str, object]:
    return {"key": key, "operation": operation, "type": "string", "value": value}


def ratio(part: int, whole: int) -> float | None:
    return part / whole if whole else None


def groups(aggregate: JsonObject) -> JsonObject:
    raw_groups = require_list(aggregate, "groups", label="telemetry aggregate", error=Unavailable)
    result: dict[str, object] = {}
    for item in raw_groups:
        entry = expect_object(item, label="telemetry group", error=Unavailable)
        key = require_str(entry, "key", label="telemetry group", non_empty=True, error=Unavailable)
        result[key] = require_field(entry, "value", label="telemetry group", error=Unavailable)
    return JsonObject(result)


def parse_edge(rows: object) -> dict[str, object]:
    # Visitors are `eyeball`; the Worker's edge cache is `edgeWorkerCacheAPI`.
    status: Counter[int] = Counter()
    cache: Counter[str] = Counter()
    for item in expect_list(rows, label="edge rows", error=Unavailable):
        row = expect_object(item, label="edge row", error=Unavailable)
        dims = require_object(row, "dimensions", label="edge row", error=Unavailable)
        source = require_str(dims, "requestSource", label="edge row.dimensions", error=Unavailable)
        count = require_int(row, "count", label="edge row", low=0, error=Unavailable)
        if source == "eyeball":
            code = require_int(dims, "edgeResponseStatus", label="edge row.dimensions", error=Unavailable)
            status[code] += count
        elif source == "edgeWorkerCacheAPI":
            state = require_str(dims, "cacheStatus", label="edge row.dimensions", error=Unavailable)
            cache[state] += count
    total, errors = sum(status.values()), sum(n for s, n in status.items() if s >= 500)
    cacheable = sum(n for k, n in cache.items() if k in CACHEABLE)
    return {
        "requests": total,
        "5xx": errors,
        "rate_5xx": ratio(errors, total),
        "cache": dict(sorted(cache.items())),
        "cacheable": cacheable,
        "cache_hit_rate": ratio(cache["hit"], cacheable),
    }


def parse_art_api(result: object) -> dict[str, object]:
    res = expect_object(result, label="art API telemetry", error=Unavailable)
    calcs = require_list(res, "calculations", label="art API telemetry", error=Unavailable)
    if not calcs:
        raise Unavailable("art API telemetry.calculations is empty")
    first = expect_object(calcs[0], label="art API telemetry.calculations[0]", error=Unavailable)
    aggregates = require_list(first, "aggregates", label="art API telemetry.calculations[0]", error=Unavailable)
    status: Counter[int] = Counter()
    for item in aggregates:
        aggregate = expect_object(item, label="art API aggregate", error=Unavailable)
        grouped = groups(aggregate)
        code = require_int(grouped, "fields.status_code", label="art API groups", error=Unavailable)
        value = require_int(aggregate, "value", label="art API aggregate", low=0, error=Unavailable)
        status[code] += value
    total, errors = sum(status.values()), sum(n for s, n in status.items() if s >= 500)
    return {"requests": total, "5xx": errors, "rate_5xx": ratio(errors, total)}


def parse_latency(result: object) -> dict[str, object]:
    res = expect_object(result, label="latency telemetry", error=Unavailable)
    calcs = require_list(res, "calculations", label="latency telemetry", error=Unavailable)
    values: dict[str, int | float | None] = {}
    for item in calcs:
        calc = expect_object(item, label="latency calculation", error=Unavailable)
        name = require_str(calc, "calculation", label="latency calculation", non_empty=True, error=Unavailable)
        aggs = require_list(calc, "aggregates", label="latency calculation", error=Unavailable)
        if aggs:
            first = expect_object(aggs[0], label="latency aggregate", error=Unavailable)
            val = require_nullable_number(first, "value", label="latency aggregate", error=Unavailable)
        else:
            val = None
        values[name.split("(")[0]] = val
    for required in ("count", "median", "p95"):
        if required not in values:
            raise Unavailable(f"latency telemetry missing required calculation {required!r}")
    return {"requests": values["count"] or 0, "p50_ms": values["median"], "p95_ms": values["p95"]}


def parse_workers(overall: object, by_status: object) -> WorkersReport:
    scripts: dict[str, WorkerScriptStats] = {
        name: {"requests": 0, "errors": 0, "p50_ms": None, "p95_ms": None, "statuses": {}}
        for name in WORKERS
    }
    for item in expect_list(overall, label="workers overall", error=Unavailable):
        row = expect_object(item, label="worker overall row", error=Unavailable)
        dims = require_object(row, "dimensions", label="worker overall row", error=Unavailable)
        name = require_str(dims, "scriptName", label="worker overall row.dimensions", non_empty=True, error=Unavailable)
        if name not in scripts:
            raise Unavailable(f"worker overall row.dimensions.scriptName unexpected: {name!r}")
        totals = require_object(row, "sum", label="worker overall row", error=Unavailable)
        quantiles = require_object(row, "quantiles", label="worker overall row", error=Unavailable)
        p50 = require_nullable_number(quantiles, "wallTimeP50", label="worker overall row.quantiles", error=Unavailable)
        p95 = require_nullable_number(quantiles, "wallTimeP95", label="worker overall row.quantiles", error=Unavailable)
        script = scripts[name]
        script["requests"] = require_int(totals, "requests", label="worker overall row.sum", low=0, error=Unavailable)
        script["errors"] = require_int(totals, "errors", label="worker overall row.sum", low=0, error=Unavailable)
        script["p50_ms"] = None if p50 is None else p50 / 1000
        script["p95_ms"] = None if p95 is None else p95 / 1000
    for item in expect_list(by_status, label="workers byStatus", error=Unavailable):
        row = expect_object(item, label="worker status row", error=Unavailable)
        dims = require_object(row, "dimensions", label="worker status row", error=Unavailable)
        name = require_str(dims, "scriptName", label="worker status row.dimensions", non_empty=True, error=Unavailable)
        if name not in scripts:
            raise Unavailable(f"worker status row.dimensions.scriptName unexpected: {name!r}")
        status = require_str(dims, "status", label="worker status row.dimensions", non_empty=True, error=Unavailable)
        if status != "success":
            totals = require_object(row, "sum", label="worker status row", error=Unavailable)
            scripts[name]["statuses"][status] = require_int(
                totals, "requests", label="worker status row.sum", low=0, error=Unavailable
            )
    return {"errors": sum(s["errors"] for s in scripts.values()), "scripts": scripts}


def fetch_edge(now: datetime, hours: int) -> dict[str, object]:
    query = """query($z: String!, $f: ZoneHttpRequestsAdaptiveGroupsFilter_InputObject!) {
      viewer { zones(filter: {zoneTag: $z}) {
        httpRequestsAdaptiveGroups(limit: 1000, filter: $f) {
          count dimensions { requestSource cacheStatus edgeResponseStatus } } } } }"""
    window: dict[str, object] = {
        "datetime_geq": iso(now - timedelta(hours=hours)),
        "datetime_leq": iso(now),
        "OR": [{"clientRequestPath_like": path} for path in ART_PATHS],
    }
    viewer = graphql(query, {"z": os.environ["NNTUNE_ZONE_ID"], "f": window})
    zones = require_list(viewer, "zones", label="GraphQL viewer", error=Unavailable)
    if not zones:
        raise Unavailable("GraphQL viewer.zones is empty")
    zone = expect_object(zones[0], label="GraphQL viewer.zones[0]", error=Unavailable)
    return parse_edge(require_field(zone, "httpRequestsAdaptiveGroups", label="GraphQL zone", error=Unavailable))


def fetch_workers(now: datetime, hours: int) -> WorkersReport:
    query = """query($a: String!, $f: AccountWorkersInvocationsAdaptiveFilter_InputObject!) {
      viewer { accounts(filter: {accountTag: $a}) {
        overall: workersInvocationsAdaptive(limit: 100, filter: $f, orderBy: [scriptName_ASC]) {
          dimensions { scriptName } sum { requests errors } quantiles { wallTimeP50 wallTimeP95 } }
        byStatus: workersInvocationsAdaptive(limit: 500, filter: $f, orderBy: [scriptName_ASC, status_ASC]) {
          dimensions { scriptName status } sum { requests } } } } }"""
    window: dict[str, object] = {
        "datetime_geq": iso(now - timedelta(hours=hours)),
        "datetime_leq": iso(now),
        "scriptName_in": list(WORKERS),
    }
    viewer = graphql(query, {"a": os.environ["CLOUDFLARE_ACCOUNT_ID"], "f": window})
    accounts = require_list(viewer, "accounts", label="GraphQL viewer", error=Unavailable)
    if not accounts:
        raise Unavailable("GraphQL viewer.accounts is empty")
    account = expect_object(accounts[0], label="GraphQL viewer.accounts[0]", error=Unavailable)
    return parse_workers(
        require_field(account, "overall", label="GraphQL account", error=Unavailable),
        require_field(account, "byStatus", label="GraphQL account", error=Unavailable),
    )


def fetch_art_api(now: datetime, hours: int) -> dict[str, object]:
    result = telemetry(
        "art",
        now,
        hours,
        [string_filter("regex", "fields.route", ART_ROUTE)],
        [{"operator": "count"}],
        (("string", "fields.route"), ("number", "fields.status_code")),
    )
    return parse_art_api(result)


def fetch_latency(now: datetime, hours: int) -> dict[str, object]:
    duration: dict[str, object] = {"key": "fields.duration_ms", "keyType": "number"}
    result = telemetry(
        "member",
        now,
        hours,
        [string_filter("not_includes", "fields.route", part) for part in NOT_MEMBER],
        [{"operator": "count"}, {"operator": "median", **duration}, {"operator": "p95", **duration}],
    )
    return parse_latency(result)


def iso(moment: datetime) -> str:
    return moment.strftime("%Y-%m-%dT%H:%M:%SZ")


def collect(now: datetime, hours: int) -> dict[str, object]:
    fetchers: dict[str, Callable[[datetime, int], object]] = {
        "art_edge": fetch_edge,
        "art_api": fetch_art_api,
        "latency_member": fetch_latency,
        "workers": fetch_workers,
    }
    report: dict[str, object] = {"window_hours": hours, "generated_at": iso(now)}
    for name, fetch in fetchers.items():
        try:
            report[name] = fetch(now, hours)
        except Unavailable as error:
            reason = str(error)
            for variable in ENV:
                secret = os.environ.get(variable)
                if secret:
                    reason = reason.replace(secret, "***")
            report[name] = {"unavailable": reason}
    return report


def breaches(report: Mapping[str, object], limits: Mapping[str, float | int | None]) -> list[str]:
    found: list[str] = []
    for flag, section, key, kind in LIMITS:
        limit = limits.get(flag)
        if limit is None:
            continue
        data = expect_object(report[section], label=f"report.{section}")
        if has_field(data, "unavailable"):
            found.append(f"{flag}: {section} unavailable")
            continue
        raw_value = require_field(data, key, label=f"report.{section}")
        if raw_value is None and kind == "max":
            continue
        if raw_value is None:
            found.append(f"{flag}: {section}.{key} n/a vs limit {limit:g}")
            continue
        if isinstance(raw_value, bool) or not isinstance(raw_value, (int, float)):
            raise ValueError(f"report.{section}.{key} must be numeric")
        if raw_value > limit if kind == "max" else raw_value < limit:
            found.append(f"{flag}: {section}.{key} {raw_value:.4g} vs limit {limit:g}")
    return found


def pct(value: object) -> str:
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        return f"{value * 100:.1f}%"
    return "n/a"


def ms(value: object) -> str:
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        return f"{value:.0f} ms"
    return "n/a"


def render(report: Mapping[str, object]) -> str:
    lines = [f"Cloudflare health, last {report['window_hours']}h to {report['generated_at']}"]

    def section(title: str, name: str, describe: Callable[[JsonObject], str]) -> None:
        data = expect_object(report[name], label=f"report.{name}")
        lines.append(
            f"{title}: unavailable: {require_field(data, 'unavailable', label=f'report.{name}')}"
            if has_field(data, "unavailable")
            else f"{title}: {describe(data)}"
        )

    def describe_cache(data: JsonObject) -> str:
        cache = require_object(data, "cache", label="report.art_edge")
        pairs = ", ".join(
            f"{k}={require_int(cache, k, label='report.art_edge.cache')}"
            for k in sorted(object_keys(cache))
        )
        return (
            f"{pct(optional_value(data, 'cache_hit_rate'))} of "
            f"{require_int(data, 'cacheable', label='report.art_edge')} lookups; cacheStatus "
            + (pairs or "none seen")
        )

    section(
        "Art 5xx, edge ",
        "art_edge",
        lambda d: (
            f"{pct(optional_value(d, 'rate_5xx'))} "
            f"({require_int(d, '5xx', label='report.art_edge')}/{require_int(d, 'requests', label='report.art_edge')})"
        ),
    )
    section(
        "Art 5xx, API  ",
        "art_api",
        lambda d: (
            f"{pct(optional_value(d, 'rate_5xx'))} "
            f"({require_int(d, '5xx', label='report.art_api')}/{require_int(d, 'requests', label='report.art_api')})"
        ),
    )
    section("Art cache hit ", "art_edge", describe_cache)
    section(
        "Member latency",
        "latency_member",
        lambda d: (
            f"p50 {ms(optional_value(d, 'p50_ms'))}, p95 {ms(optional_value(d, 'p95_ms'))} "
            f"({require_field(d, 'requests', label='report.latency_member')} requests)"
        ),
    )
    workers = expect_object(report["workers"], label="report.workers")
    if has_field(workers, "unavailable"):
        lines.append(f"Workers: unavailable: {require_field(workers, 'unavailable', label='report.workers')}")
    else:
        lines.append(f"Workers: {require_int(workers, 'errors', label='report.workers')} errors")
        scripts = require_object(workers, "scripts", label="report.workers")
        for name in object_keys(scripts):
            s = require_object(scripts, name, label="report.workers.scripts")
            statuses = require_object(s, "statuses", label=f"report.workers.scripts.{name}")
            states = " ".join(
                f"{k}={require_int(statuses, k, label=f'report.workers.scripts.{name}.statuses')}"
                for k in sorted(object_keys(statuses))
            ) or "-"
            lines.append(
                f"  {name:<22} {require_int(s, 'requests', label=f'report.workers.scripts.{name}'):>6} req  "
                f"wall p50 {ms(optional_value(s, 'p50_ms'))}, "
                f"p95 {ms(optional_value(s, 'p95_ms'))}  "
                f"errors {require_int(s, 'errors', label=f'report.workers.scripts.{name}')}  {states}"
            )
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=(__doc__ or "").splitlines()[0])
    parser.add_argument("--hours", type=int, default=24)
    parser.add_argument("--json", action="store_true")
    for flag, kind, text in (
        ("max-art-5xx", float, "art 5xx fraction, edge and API"),
        ("min-art-hit-rate", float, "art edge cache hit fraction"),
        ("max-p50-ms", float, "member-facing API p50"),
        ("max-p95-ms", float, "member-facing API p95"),
        ("max-worker-errors", int, "Worker errors across the four scripts"),
    ):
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
