#!/usr/bin/env python3
"""Read-only release-search benchmark and plan check for the MB mirror.

Connects with PGHOST, PGUSER, ... (no service files; verified TLS), read-only by
`PGOPTIONS`, an asserted `transaction_read_only` and one READ ONLY snapshot per query that
ends in ROLLBACK. Each query replays `PgRepo::search` (`SEARCH_SIMILARITY_TIERS`, stop at the
first full page) and records wall `ms`, an index-only plan check per tier, `--baseline`
parity with the pre-change SQL in the same snapshot, and `--analyze N` buffers plus an
artist-lookup loop bound. Exits non-zero if any check failed or a step errored.
"""

import argparse
import json
import math
import os
import queue
import random
import re
import statistics
import subprocess
import sys
import threading
import time
import unicodedata
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
RELEASE_SQL = (ROOT / "src" / "release_search.sql").read_text(encoding="utf-8").rstrip()
LIB_RS = (ROOT / "src" / "lib.rs").read_text(encoding="utf-8")
DEADLINE_MS = 1500
REPLY_TIMEOUT_S = 60  # over the 30 s server statement_timeout
MARK = "__search_bench_done__"
RUST_WS = "".join(c for c in map(chr, range(0x3001)) if c.isspace() and c not in "\x1c\x1d\x1e\x1f")

# The release search before Rank 157, verbatim: it probes mb_artist for every trigram match.
PRE_CHANGE_RELEASE_SQL = """SELECT r.mbid::text AS mbid, r.title AS label, similarity(r.title, $1) AS score,
       r.artist_mbid::text AS artist_mbid, a.name AS artist_name
FROM mb_release r LEFT JOIN mb_artist a ON a.mbid = r.artist_mbid
WHERE r.title % $1
ORDER BY score DESC, label ASC, r.mbid ASC"""


def tiers() -> list[str]:  # read from the Worker source so the bench cannot drift
    match = re.search(r"SEARCH_SIMILARITY_TIERS: \[&str; \d+\] = \[([^\]]*)\]", LIB_RS)
    floors = re.findall(r'"([0-9.]+)"', match.group(1)) if match else []
    if not floors or floors[-1] != "0.3":
        raise SystemExit("SEARCH_SIMILARITY_TIERS in workers/mb/src/lib.rs must end on 0.3")
    return floors


def admitted(q: str) -> bool:  # the Worker's trim, 2..=100 chars and no control characters
    t = q.strip(RUST_WS)
    return 2 <= len(t) <= 100 and not any(unicodedata.category(c) == "Cc" for c in t)


def normalize(q: str) -> str:
    return " ".join(q.split()).lower()


def literal(value: str) -> str:
    """A SQL literal that cannot terminate early: hex-encoded, decoded server-side."""
    return f"convert_from(decode('{value.encode('utf-8').hex()}', 'hex'), 'UTF8')"


def pg_env() -> dict[str, str]:
    env = {k: v for k, v in os.environ.items() if k.startswith("PG")}
    if env.keys() & {"PGSERVICE", "PGSERVICEFILE", "PGSYSCONFDIR"}:
        raise SystemExit("unset PGSERVICE/PGSERVICEFILE/PGSYSCONFDIR; connect with PGHOST, PGUSER, ...")
    env.update(PGSSLMODE="verify-full", PGSSLROOTCERT=env.get("PGSSLROOTCERT", "system"),  # ignored on sockets
               PGGSSENCMODE="disable", PATH=os.environ["PATH"], PGCONNECT_TIMEOUT="10",
               PGOPTIONS="-c default_transaction_read_only=on -c statement_timeout=30000")
    return env


class Psql:
    """One `psql` session driven statement by statement, so the tier loop can stop early."""

    def __init__(self, env: dict[str, str]):
        self.proc = subprocess.Popen(["psql", "-XAtq", "--no-password", "-F", "\t"], stdin=subprocess.PIPE,
                                     stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, env=env, bufsize=1)
        self.lines: queue.Queue = queue.Queue()
        threading.Thread(target=self._pump, daemon=True).start()

    def _pump(self) -> None:
        for line in self.proc.stdout:
            self.lines.put(line)
        self.lines.put(None)

    def send(self, sql: str) -> tuple[list[str], list[float], list[str]]:
        assert self.proc.stdin and self.proc.stdout
        self.proc.stdin.write(f"\\set LAST_ERROR_SQLSTATE 00000\n{sql}\n\\echo {MARK} :LAST_ERROR_SQLSTATE\n")  # not localized
        self.proc.stdin.flush()
        rows, times, errors = [], [], []
        deadline = time.monotonic() + REPLY_TIMEOUT_S
        while True:
            try:
                line = self.lines.get(timeout=max(0.0, deadline - time.monotonic()))
                if time.monotonic() > deadline:  # a line queued after the deadline is still late
                    raise queue.Empty
            except queue.Empty:
                self.proc.kill()
                raise SystemExit(f"no psql reply in {REPLY_TIMEOUT_S} s")
            if line is None:
                break
            line = line.rstrip("\n")
            if line.startswith(MARK + " "):
                failed = line.split()[-1] != "00000"  # a failed send's output is diagnostics, never rows
                return ([] if failed else rows), times, errors + [f"SQLSTATE {line.split()[-1]}"] * failed
            if timing := re.match(r"^Time: ([0-9.]+) ms", line):
                times.append(float(timing.group(1)))
            elif line.startswith(("ERROR:", "FATAL:", "psql:")):
                errors.append(line)
            elif line:
                rows.append(line)
        raise SystemExit("psql exited")


def plan_nodes(plan: dict) -> list[dict]:
    return [plan] + [node for child in plan.get("Plans", []) for node in plan_nodes(child)]


def plan_violations(plan: dict, limit: int, analyzed: bool) -> list[str]:
    nodes = plan_nodes(plan)
    problems = [f"sequential scan on {n.get('Relation Name')}" for n in nodes if "Seq Scan" in n["Node Type"]]
    if not any(n["Node Type"] in ("Bitmap Index Scan", "Index Scan", "Index Only Scan")
               and n.get("Index Name", "").startswith("mb_release_") for n in nodes):
        problems.append("mb_release is not read through an index")
    artist = [n for n in nodes if n.get("Relation Name") == "mb_artist"]
    if any(n["Node Type"] not in ("Index Scan", "Index Only Scan") for n in artist):
        problems.append("mb_artist is not read through an index")
    return problems + [f"artist lookup ran {n['Actual Loops']} times, over limit {limit}"
                       for n in artist if analyzed and n.get("Actual Loops", 0) > limit]


def page_sql(sql: str, limit: int) -> str:  # one JSON line per row: text cannot fake rows or MARK
    return f"SELECT to_json(p) FROM ({sql} LIMIT {limit} OFFSET 0) p"


def pct(values: list[float], p: float) -> float | None:  # nearest rank, for tiered and baseline
    ordered = sorted(values)
    return round(ordered[max(0, math.ceil(p * len(ordered)) - 1)], 1) if ordered else None


def load_sample(paths: list[str], sample: int, seed: int) -> list[str]:
    data = [json.loads(Path(path).read_text(encoding="utf-8")) for path in paths]
    queries = [q for d in data for q in (d["searches"] if isinstance(d, dict) else d)]
    unique = sorted({normalize(q) for q in queries if admitted(q)})
    random.Random(seed).shuffle(unique)
    if not (unique := unique[:sample or None]):
        raise SystemExit("no usable queries; refusing to report an empty run")
    return unique


def explain(psql: Psql, floor: str, options: str, lit: str, record: dict) -> dict | None:
    rows, _, errors = psql.send(f"SET LOCAL pg_trgm.similarity_threshold = {floor};\nEXPLAIN ({options}FORMAT JSON) EXECUTE tier_page({lit});")
    record["errors"].extend(errors)
    if errors or not rows:
        record["plan_violations"].append(f"no plan at floor {floor}")
        return None
    return json.loads("\n".join(rows))[0]


def record_failed(record: dict) -> bool:
    return bool(record["errors"] or record["plan_violations"] or record.get("baseline_errors")) or record.get("parity") is False


def run(args: argparse.Namespace) -> int:
    floors = tiers()
    sample = load_sample(args.queries, args.sample, args.seed)
    (out := Path(args.out)).mkdir(mode=0o700, parents=True)  # fresh and private: never clobber earlier reports
    psql = Psql(pg_env())
    try:
        psql.send("\\timing on")
        return bench(psql, floors, sample, args, out)
    finally:
        psql.proc.kill()
        psql.proc.wait()


def bench(psql: Psql, floors: list[str], sample: list[str], args: argparse.Namespace, out: Path) -> int:
    rows, _, errors = psql.send("SHOW default_transaction_read_only;")
    if errors or rows != ["on"]:
        raise SystemExit("session is not read-only; refusing to run")
    probes = [psql.send("SELECT 1;") for _ in range(5)]
    if any(rows != ["1"] or len(times) != 1 or errors for rows, times, errors in probes):
        raise SystemExit("round-trip probe failed")

    results, plans, failures = [], [], 0
    with (out / "queries.jsonl").open("w", encoding="utf-8") as log:
        for index, q in enumerate(sample):
            lit = literal(q)
            record: dict = {"q": q, "tiers": [], "errors": [], "plan_violations": []}
            rows, _, errors = psql.send(
                "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;\nSHOW transaction_read_only;\n"
                f"PREPARE tier_page(text) AS {page_sql(RELEASE_SQL, args.limit)};"
                + (f"\nPREPARE pre_change(text) AS {page_sql(PRE_CHANGE_RELEASE_SQL, args.limit)};"
                   if args.baseline else "")
            )
            if errors or rows != ["on"]:
                raise SystemExit("transaction is not read-only; refusing to run")
            elapsed = 0.0
            page: list[str] = []
            for floor in floors:
                rows, times, errors = psql.send(
                    f"SET LOCAL pg_trgm.similarity_threshold = {floor};\nEXECUTE tier_page({lit});"
                )
                elapsed += sum(times)
                errors += [f"unframed row: {r[:80]}" for r in rows if not r.startswith("{")]
                record["tiers"].append({"floor": floor, "rows": len(rows), "ms": round(sum(times), 2)})
                record["errors"].extend(errors)
                page = rows
                if errors or len(rows) >= args.limit:
                    break
            record.update(ms=round(elapsed, 2), rows=len(page))
            if args.baseline and not record["errors"]:
                rows, times, errors = psql.send(
                    f"SET LOCAL pg_trgm.similarity_threshold = 0.3;\nEXECUTE pre_change({lit});"
                )
                record["baseline_ms"] = round(sum(times), 2)
                record.update({"baseline_errors": errors} if errors else {"parity": rows == page})
            if not record["errors"] and not record.get("baseline_errors"):
                record["errors"].extend(psql.send("SET LOCAL plan_cache_mode = force_custom_plan;")[2])  # as the Worker's <=4 runs
                for tier in record["tiers"]:
                    plan = explain(psql, tier["floor"], "", lit, record)
                    if plan:
                        record["plan_violations"].extend(plan_violations(plan["Plan"], args.limit, False))
                if index < args.analyze:
                    floor = record["tiers"][-1]["floor"]
                    analyzed = explain(psql, floor, "ANALYZE, BUFFERS, ", lit, record)
                    if analyzed:
                        plans.append({"q": q, "floor": floor, "explain": analyzed})
                        record["plan_violations"].extend(plan_violations(analyzed["Plan"], args.limit, True))
            record["errors"].extend(psql.send("ROLLBACK;\nDEALLOCATE ALL;")[2])
            failed = record_failed(record)
            failures += failed
            results.append(record)
            log.write(json.dumps(record, ensure_ascii=False) + "\n")
            log.flush()
            print(f"{index + 1}/{len(sample)} {record['ms']:.0f} ms tiers={len(record['tiers'])}"
                  f"{' FAIL' if failed else ''}", file=sys.stderr)

    ms = [r["ms"] for r in results if not r["errors"]]
    summary = {
        "queries": len(results), "limit": args.limit, "tiers": floors,
        "rtt_ms_median": round(statistics.median(times[0] for _, times, _ in probes), 2),
        "p50_ms": pct(ms, 0.50), "p95_ms": pct(ms, 0.95), "p99_ms": pct(ms, 0.99), "max_ms": max(ms, default=None),
        "over_deadline": sum(1 for r in results if r["errors"] or r["ms"] > DEADLINE_MS),
        "errors": sum(1 for r in results if r["errors"]), "failed": failures,
        "plan_violations": sum(1 for r in results if r["plan_violations"]),
        "tier_used": {f: sum(r["tiers"][-1]["floor"] == f for r in results) for f in floors},
    }
    if args.baseline:
        base = [r["baseline_ms"] for r in results if "baseline_ms" in r and "baseline_errors" not in r]
        summary.update({
            "parity_checked": sum(1 for r in results if "parity" in r),
            "parity_mismatches": sum(1 for r in results if r.get("parity") is False),
            "baseline_errors": sum(1 for r in results if "baseline_errors" in r),
            "baseline_p50_ms": pct(base, 0.50), "baseline_p95_ms": pct(base, 0.95),
        })
    (out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    (out / "plans.json").write_text(json.dumps(plans, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    print(json.dumps(summary, indent=2))
    return 1 if failures else 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--queries", action="append", required=True)
    parser.add_argument("--sample", type=int, default=0)
    parser.add_argument("--seed", type=int, default=157)
    parser.add_argument("--limit", type=int, default=25)
    parser.add_argument("--baseline", action="store_true")
    parser.add_argument("--analyze", type=int, default=0)
    parser.add_argument("--out", required=True)
    args = parser.parse_args()
    if not 1 <= args.limit <= 25:
        parser.error("--limit must be 1..=25 like the Worker")
    return run(args)


if __name__ == "__main__":
    sys.exit(main())
