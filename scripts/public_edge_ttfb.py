#!/usr/bin/env python3
"""Measure fresh-connection public TTFB against the same-host Cloudflare control."""

import argparse
from collections import Counter
from dataclasses import dataclass
from datetime import datetime, timezone
import math
import re
import subprocess
from urllib.parse import urlsplit


ORIGIN = "https://nntune.com"
CONTROL = "/cdn-cgi/trace"
ROUTES = {
    CONTROL: {"text/plain"},
    "/": {"text/html"},
    "/login": {"text/html"},
    "/fonts/figtree-latin-wght-normal.woff2": {"font/woff2", "application/font-woff2"},
}
WRITE_OUT = "\t".join((
    "%{http_code}", "%{time_pretransfer}", "%{time_starttransfer}",
    "%header{content-type}", "%header{cf-ray}", "%header{cf-cache-status}",
    "%header{location}",
))
CACHE_STATUSES = {
    "HIT", "MISS", "EXPIRED", "STALE", "BYPASS", "REVALIDATED", "UPDATING", "DYNAMIC",
}


@dataclass(frozen=True)
class Sample:
    status: int = 0
    ready_ms: float = 0
    ttfb_ms: float = 0
    media_type: str = ""
    colo: str = "-"
    cache: str = "-"
    access_redirect: bool = False

    def valid(self, path):
        return (self.status == 200 and self.media_type in ROUTES[path] and
                self.colo != "-" and 0 < self.ready_ms <= self.ttfb_ms < math.inf)


def fetch(path):
    # Each invocation uses a fresh connection, without curlrc, proxies or redirects.
    result = subprocess.run(
        ["curl", "--disable", "--noproxy", "*", "--proto", "=https", "--http2",
         "--connect-timeout", "4", "--max-time", "8", "--silent",
         "--output", "/dev/null", "--write-out", WRITE_OUT, ORIGIN + path],
        capture_output=True, check=False, encoding="utf-8", errors="replace",
    )
    if result.returncode:
        return Sample()
    try:
        status, ready, ttfb, content_type, ray, cache, location = result.stdout.split("\t")
        status = int(status)
        host = urlsplit(location).hostname if 300 <= status < 400 else None
        access_redirect = bool(host and (
            host == "cloudflareaccess.com" or host.endswith(".cloudflareaccess.com")
        ))
        colo = re.fullmatch(r"[a-fA-F0-9]+-([A-Z]{3})", ray)
        return Sample(status, float(ready) * 1000, float(ttfb) * 1000,
                      content_type.split(";", 1)[0].strip().lower(),
                      colo[1] if colo else "-", cache if cache in CACHE_STATUSES else "-",
                      access_redirect)
    except ValueError:
        return Sample()


def percentile(ordered, fraction):
    return ordered[math.ceil(fraction * len(ordered)) - 1]


def distribution(values):
    ordered = sorted(values)
    if not ordered:
        return "-"
    return "/".join(f"{value:.2f}" for value in (
        ordered[0], percentile(ordered, 0.50), percentile(ordered, 0.95),
    ))


def readback(samples):
    control = samples.get(CONTROL, [])
    target = (min(sample.ttfb_ms for sample in control) + 5
              if len(control) >= 30 and all(sample.valid(CONTROL) for sample in control)
              else None)
    print(f"TTFB targets (ms)  p50 <= {target:.2f}  p95 <= 80" if target is not None
          else "TTFB targets unavailable: incomplete Cloudflare control")
    passed = target is not None
    for path in ROUTES:
        group = samples.get(path, [])
        good = sum(sample.valid(path) for sample in group)
        timings = [sample for sample in group if 0 < sample.ready_ms <= sample.ttfb_ms < math.inf]
        ttfb = sorted(sample.ttfb_ms for sample in timings)
        after_setup = [sample.ttfb_ms - sample.ready_ms for sample in timings]
        statuses = dict(sorted(Counter(sample.status for sample in group).items()))
        colos = dict(sorted(Counter(sample.colo for sample in group).items()))
        cache = dict(sorted(Counter(sample.cache for sample in group).items()))
        access = sum(sample.access_redirect for sample in group)
        print(f"{path}  expected={good}/{len(group)}  HTTP={statuses}  Access={access}")
        print(f"  colos={colos}  cache={cache}  min/p50/p95 TTFB={distribution(ttfb)} ms"
              f"  post-setup={distribution(after_setup)} ms")
        if good != len(group) or len(group) != len(control) or len(group) < 30:
            passed = False
        elif path != CONTROL and target is not None and (
            percentile(ttfb, 0.50) > target or percentile(ttfb, 0.95) > 80
        ):
            passed = False
    print("PASS" if passed else "FAIL")
    return 0 if passed else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--samples", type=int, default=40, help="requests per path (30–200)")
    args = parser.parse_args()
    if not 30 <= args.samples <= 200:
        parser.error("--samples must be between 30 and 200")
    print(f"{datetime.now(timezone.utc).isoformat()}  {ORIGIN}", flush=True)
    samples = {path: [] for path in ROUTES}
    for _ in range(args.samples):
        for path, group in samples.items():
            group.append(fetch(path))
    return readback(samples)


if __name__ == "__main__":
    raise SystemExit(main())
