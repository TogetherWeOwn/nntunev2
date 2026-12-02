#!/usr/bin/env python3
"""Read-only release-search benchmark and plan check for the MB mirror.

Usage:
    search_bench.py run --queries FILE [--queries FILE ...] [--sample N]
        [--seed S] [--limit 25] [--baseline] [--analyze N] --out DIR

Connection: standard libpq environment (`PGHOST`, `PGUSER`, ...), or
`--dsn-file PATH` holding a `postgresql://` URL (read here, never printed).
Use a read-only role. The script also forces read-only three ways:
`PGOPTIONS=-c default_transaction_read_only=on`, an asserted
`transaction_read_only = on`, and `BEGIN READ ONLY ... ROLLBACK` around
every query. It never issues DDL or DML.

Each `--queries` file is a JSON list of strings, or an object with a
`searches` list. Queries are normalized like the Worker
(`normalize_query`: whitespace-collapsed, lowercase), deduplicated, and
sampled with `--seed`.

Per query the script replays the Worker's search (`PgRepo::search`):
one read-only transaction, the release `search_sql` page prepared once,
then `SET LOCAL pg_trgm.similarity_threshold` to each tier floor in
`SEARCH_SIMILARITY_TIERS` order, stopping at the first full page.
It records:

- `ms`: client wall time from the first floor to the final page (SET
  and EXECUTE round trips included). `rtt_ms` in the summary is the
  median `SELECT 1` round trip from this host, so a reader can subtract
  the network distance between this host and the database.
- `plan`: `EXPLAIN (FORMAT JSON)` of every tier the query ran. The check
  fails if any node is a sequential scan, if `mb_release` is read
  without an index, or if the artist name is not read through an index.
- `parity` (`--baseline`): the pre-change release SQL (artist join, no
  tiers, `pg_trgm` default floor) under the same `LIMIT`/`OFFSET`. The
  check fails unless both return the same `(mbid, score, artist)` rows
  in the same order.
- `--analyze N`: `EXPLAIN (ANALYZE, BUFFERS)` for the first N queries'
  final tier, kept verbatim in `plans.json`. It also asserts that the
  artist subquery ran at most `limit` times, so the artist lookup stays
  after the top-N sort.

The `summary.json` file holds p50/p95/p99 over `ms`, the count over the
Worker's 1500 ms deadline (a 503 in production), errors, and any parity
or plan violations. The exit status is non-zero if any check failed.
"""

from __future__ import annotations

import argparse
import json
import os
import random
import re
import statistics
import subprocess
import sys
import time
from pathlib import Path
from urllib.parse import parse_qsl, unquote, urlsplit

ROOT = Path(__file__).resolve().parents[1]
RELEASE_SQL = (ROOT / "src" / "release_search.sql").read_text(encoding="utf-8").rstrip()
LIB_RS = (ROOT / "src" / "lib.rs").read_text(encoding="utf-8")
DEADLINE_MS = 1500

# The release search before Rank 157, verbatim: every trigram match probes
# mb_artist before the top-N sort, at the pg_trgm default floor.
PRE_CHANGE_RELEASE_SQL = """SELECT r.mbid::text AS mbid, r.title AS label, similarity(r.title, $1) AS score,
       r.artist_mbid::text AS artist_mbid, a.name AS artist_name
FROM mb_release r LEFT JOIN mb_artist a ON a.mbid = r.artist_mbid
WHERE r.title % $1
ORDER BY score DESC, label ASC, r.mbid ASC"""


def tiers() -> list[str]:
    """`SEARCH_SIMILARITY_TIERS` read from the Worker source, so the bench
    can never drift from what the Worker runs."""
    match = re.search(r"SEARCH_SIMILARITY_TIERS: \[&str; \d+\] = \[([^\]]*)\]", LIB_RS)
    if not match:
        raise SystemExit("SEARCH_SIMILARITY_TIERS not found in workers/mb/src/lib.rs")
    floors = re.findall(r'"([0-9.]+)"', match.group(1))
    if not floors or floors[-1] != "0.3":
        raise SystemExit("tiers must end on the pg_trgm default 0.3")
    return floors


def normalize(q: str) -> str:
    return " ".join(q.split()).lower()


def literal(value: str) -> str:
    """A SQL string literal that cannot terminate early: the query is
    hex-encoded and decoded server-side."""
    return f"convert_from(decode('{value.encode('utf-8').hex()}', 'hex'), 'UTF8')"


def dsn_env(path: str | None) -> dict[str, str]:
    env = {"PATH": os.environ["PATH"]}
    for key, value in os.environ.items():
        if key.startswith("PG"):
            env[key] = value
    if path:
        url = urlsplit(Path(path).read_text(encoding="utf-8").strip())
        options = dict(parse_qsl(url.query))
        env.update({
            "PGHOST": url.hostname or "",
            "PGPORT": str(url.port or 5432),
            "PGUSER": unquote(url.username or ""),
            "PGPASSWORD": unquote(url.password or ""),
            "PGDATABASE": unquote(url.path.lstrip("/")),
            "PGSSLMODE": options.get("sslmode", "verify-full"),
            "PGSSLROOTCERT": options.get("sslrootcert", "system"),
        })
    env["PGOPTIONS"] = "-c default_transaction_read_only=on -c statement_timeout=30000"
    env.setdefault("PGCONNECT_TIMEOUT", "10")
    return env


class Psql:
    """One long-lived `psql` session driven statement by statement, so the
    tier loop can stop on a full page like the Worker does."""

    MARK = "__search_bench_done__"

    def __init__(self, env: dict[str, str]):
        self.proc = subprocess.Popen(
            ["psql", "-XAtq", "--no-password", "-F", "\t"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            text=True, env=env, bufsize=1,
        )
        self.send("\\timing on")

    def send(self, sql: str) -> tuple[list[str], list[float], list[str]]:
        assert self.proc.stdin and self.proc.stdout
        self.proc.stdin.write(sql + "\n\\echo " + self.MARK + "\n")
        self.proc.stdin.flush()
        rows, times, errors = [], [], []
        for line in self.proc.stdout:
            line = line.rstrip("\n")
            if line == self.MARK:
                return rows, times, errors
            timing = re.match(r"^Time: ([0-9.]+) ms", line)
            if timing:
                times.append(float(timing.group(1)))
            elif line.startswith(("ERROR:", "FATAL:", "psql:")):
                errors.append(line)
            elif line:
                rows.append(line)
        raise SystemExit("psql exited")

    def close(self) -> None:
        assert self.proc.stdin
        self.proc.stdin.close()
        self.proc.wait(timeout=30)


def plan_nodes(plan: dict) -> list[dict]:
    nodes = [plan]
    for child in plan.get("Plans", []):
        nodes.extend(plan_nodes(child))
    return nodes


def plan_violations(plan: dict, limit: int, analyzed: bool) -> list[str]:
    nodes = plan_nodes(plan)
    problems = []
    for node in nodes:
        if "Seq Scan" in node["Node Type"]:
            problems.append(f"sequential scan on {node.get('Relation Name')}")
    release_index = any(
        node["Node Type"] in ("Bitmap Index Scan", "Index Scan", "Index Only Scan")
        and node.get("Index Name", "").startswith("mb_release_")
        for node in nodes
    )
    if not release_index:
        problems.append("mb_release is not read through an index")
    artist = [node for node in nodes if node.get("Relation Name") == "mb_artist"]
    if any(node["Node Type"] not in ("Index Scan", "Index Only Scan") for node in artist):
        problems.append("mb_artist is not read through an index")
    if analyzed:
        for node in artist:
            if node.get("Actual Loops", 0) > limit:
                problems.append(f"artist lookup ran {node['Actual Loops']} times, over limit {limit}")
    return problems


def page_sql(limit: int, offset: int) -> str:
    return f"{RELEASE_SQL} LIMIT {limit} OFFSET {offset}"


def run(args: argparse.Namespace) -> int:
    floors = tiers()
    queries: list[str] = []
    for path in args.queries:
        data = json.loads(Path(path).read_text(encoding="utf-8"))
        queries.extend(data["searches"] if isinstance(data, dict) else data)
    unique = sorted({normalize(q) for q in queries if 2 <= len(normalize(q)) <= 100})
    random.Random(args.seed).shuffle(unique)
    sample = unique[: args.sample] if args.sample else unique

    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    psql = Psql(dsn_env(args.dsn_file))
    rows, _, errors = psql.send("SHOW default_transaction_read_only;")
    if errors or rows != ["on"]:
        raise SystemExit("session is not read-only; refusing to run")

    rtts = [psql.send("SELECT 1;")[1][0] for _ in range(5)]
    psql.send(f"PREPARE tier_page(text) AS {page_sql(args.limit, 0)};")
    if args.baseline:
        psql.send(f"PREPARE pre_change(text) AS {PRE_CHANGE_RELEASE_SQL} LIMIT {args.limit} OFFSET 0;")

    results, plans = [], []
    failures = 0
    with (out / "queries.jsonl").open("w", encoding="utf-8") as log:
        for index, q in enumerate(sample):
            lit = literal(q)
            record: dict = {"q": q, "tiers": [], "errors": [], "plan_violations": []}
            rows, _, errors = psql.send("BEGIN READ ONLY;\nSHOW transaction_read_only;")
            if rows != ["on"]:
                raise SystemExit("transaction is not read-only; refusing to run")
            elapsed = 0.0
            page: list[str] = []
            for floor in floors:
                rows, times, errors = psql.send(
                    f"SET LOCAL pg_trgm.similarity_threshold = {floor};\nEXECUTE tier_page({lit});"
                )
                elapsed += sum(times)
                record["tiers"].append({"floor": floor, "rows": len(rows), "ms": round(sum(times), 2)})
                record["errors"].extend(errors)
                page = rows
                if errors or len(rows) >= args.limit:
                    break
            record["ms"] = round(elapsed, 2)
            record["rows"] = len(page)
            for tier in record["tiers"]:
                explain, _, errors = psql.send(
                    f"SET LOCAL pg_trgm.similarity_threshold = {tier['floor']};\n"
                    f"EXPLAIN (FORMAT JSON) EXECUTE tier_page({lit});"
                )
                record["errors"].extend(errors)
                if explain:
                    plan = json.loads("\n".join(explain))[0]["Plan"]
                    record["plan_violations"].extend(plan_violations(plan, args.limit, False))
            if index < args.analyze and record["tiers"]:
                floor = record["tiers"][-1]["floor"]
                explain, _, errors = psql.send(
                    f"SET LOCAL pg_trgm.similarity_threshold = {floor};\n"
                    f"EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) EXECUTE tier_page({lit});"
                )
                if explain:
                    analyzed = json.loads("\n".join(explain))[0]
                    plans.append({"q": q, "floor": floor, "explain": analyzed})
                    record["plan_violations"].extend(
                        plan_violations(analyzed["Plan"], args.limit, True)
                    )
            psql.send("ROLLBACK;")
            if args.baseline and not record["errors"]:
                rows, times, errors = psql.send(
                    f"BEGIN READ ONLY;\nEXECUTE pre_change({lit});\nROLLBACK;"
                )
                record["baseline_ms"] = round(sum(times), 2)
                if errors:
                    record["baseline_errors"] = errors
                else:
                    record["parity"] = rows == page
            failed = bool(record["errors"] or record["plan_violations"]) or record.get("parity") is False
            failures += failed
            results.append(record)
            log.write(json.dumps(record, ensure_ascii=False) + "\n")
            log.flush()
            print(f"{index + 1}/{len(sample)} {record['ms']:.0f} ms tiers={len(record['tiers'])}"
                  f"{' FAIL' if failed else ''}", file=sys.stderr)
    psql.close()

    ms = sorted(r["ms"] for r in results if not r["errors"])

    def pct(p: float) -> float | None:
        return round(ms[min(len(ms) - 1, int(p * len(ms)))], 1) if ms else None

    summary = {
        "queries": len(results),
        "limit": args.limit,
        "tiers": floors,
        "rtt_ms_median": round(statistics.median(rtts), 2),
        "p50_ms": pct(0.50),
        "p95_ms": pct(0.95),
        "p99_ms": pct(0.99),
        "max_ms": ms[-1] if ms else None,
        "over_deadline": sum(1 for r in results if r["errors"] or r["ms"] > DEADLINE_MS),
        "errors": sum(1 for r in results if r["errors"]),
        "plan_violations": sum(1 for r in results if r["plan_violations"]),
        "tier_used": {f: sum(1 for r in results if r["tiers"] and r["tiers"][-1]["floor"] == f)
                      for f in floors},
    }
    if args.baseline:
        base = sorted(r["baseline_ms"] for r in results if "baseline_ms" in r and "baseline_errors" not in r)
        summary.update({
            "parity_checked": sum(1 for r in results if "parity" in r),
            "parity_mismatches": sum(1 for r in results if r.get("parity") is False),
            "baseline_errors": sum(1 for r in results if "baseline_errors" in r),
            "baseline_p50_ms": round(base[len(base) // 2], 1) if base else None,
            "baseline_p95_ms": round(base[min(len(base) - 1, int(0.95 * len(base)))], 1) if base else None,
        })
    (out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    (out / "plans.json").write_text(json.dumps(plans, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    print(json.dumps(summary, indent=2))
    return 1 if failures else 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = parser.add_subparsers(dest="command", required=True)
    bench = sub.add_parser("run")
    bench.add_argument("--queries", action="append", required=True)
    bench.add_argument("--sample", type=int, default=0)
    bench.add_argument("--seed", type=int, default=157)
    bench.add_argument("--limit", type=int, default=25)
    bench.add_argument("--baseline", action="store_true")
    bench.add_argument("--analyze", type=int, default=0)
    bench.add_argument("--dsn-file")
    bench.add_argument("--out", required=True)
    args = parser.parse_args()
    if not 1 <= args.limit <= 25:
        parser.error("--limit must be 1..=25 like the Worker")
    return run(args)


if __name__ == "__main__":
    sys.exit(main())
