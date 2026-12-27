#!/usr/bin/env python3
"""Run one MusicBrainz import and report its peak memory, stage by stage.

Each stage runs in its own cgroup with no swap. The PostgreSQL server is outside it,
because production's database is a separate machine. Two numbers come back per stage:

  anon  peak anonymous memory of every process in the stage at one instant. The kernel
        cannot drop these pages, so this is what a smaller machine has to hold.
  rss   peak sum of VmRSS over the same processes. It also counts shared libraries,
        once per process, and file pages the kernel may drop.

Sampling can miss a short spike, so --limit proves the result: the stage then runs
under that hard memory limit and is killed if it needs more.
"""

import argparse
import json
import os
import subprocess
import sys
import time
from pathlib import Path

INTERVAL = 0.004


def cgroup_of(pid):
    return Path("/sys/fs/cgroup") / Path(f"/proc/{pid}/cgroup").read_text().split(":")[-1].strip().lstrip("/")


def processes(group):
    for pid in (group / "cgroup.procs").read_text().split():
        try:
            status = Path(f"/proc/{pid}/status").read_text()
            fields = dict(line.split(":", 1) for line in status.splitlines())
            yield fields["Name"].strip(), int(fields["VmRSS"].split()[0]), int(fields["RssAnon"].split()[0])
        except (OSError, KeyError):
            continue


def run_stage(name, command, env, log, limit):
    properties = ["-p", "MemorySwapMax=0", *(("-p", f"MemoryMax={limit}M") if limit else ())]
    # The shell waits for a line on stdin, so sampling starts before the stage does.
    wrapped = ["systemd-run", "--user", "--scope", "-q", *properties, "bash", "-c", 'read -r _; exec "$@"', "stage", *command]
    started = time.monotonic()
    with open(log, "w") as output:
        stage = subprocess.Popen(wrapped, stdin=subprocess.PIPE, stdout=output, stderr=subprocess.STDOUT, env=env)
        own = cgroup_of(os.getpid())
        while (group := cgroup_of(stage.pid)) == own:
            time.sleep(0.01)
        stage.stdin.write(b"go\n")
        stage.stdin.close()
        peak = {"anon": 0, "rss": 0}
        at = {"anon": [], "rss": []}
        largest = {}
        kills = samples = 0
        while stage.poll() is None:
            try:
                found = list(processes(group))
                kills = int((group / "memory.events").read_text().split("oom_kill ")[1].split()[0])
            except (OSError, IndexError):
                break
            samples += 1
            for key, index in (("rss", 1), ("anon", 2)):
                total = sum(item[index] for item in found)
                if total > peak[key]:
                    peak[key], at[key] = total, sorted(((n, i) for n, *v in found for i in [v[index - 1]]), key=lambda x: -x[1])
            for process, _, anon in found:
                largest[process] = max(largest.get(process, 0), anon)
            time.sleep(INTERVAL)
        stage.wait()
    return {"stage": name, "exit": stage.returncode, "oom_kills": kills, "seconds": round(time.monotonic() - started, 1),
            "samples": samples, "anon_mb": round(peak["anon"] / 1024, 1), "rss_mb": round(peak["rss"] / 1024, 1),
            "anon_at_peak": [f"{n} {v / 1024:.1f}" for n, v in at["anon"][:6]],
            "largest_anon": {n: round(v / 1024, 1) for n, v in sorted(largest.items(), key=lambda x: -x[1])[:8]}}


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("tree", type=Path, help="repository checkout whose containers/mb-import runs")
    parser.add_argument("snapshot", type=Path, help="dump directory; to run only import, one that already holds curated/")
    parser.add_argument("work", type=Path, help="new directory for this run's files")
    parser.add_argument("--stages", default="etl,import", help="any of extract,etl,import")
    parser.add_argument("--archive", type=Path, help="core dump archive (.tar.bz2) for the extract stage")
    parser.add_argument("--lbzip2", default="lbzip2 -dc", help="decompressor for the extract stage")
    parser.add_argument("--limit", type=int, help="hard memory limit in MB for every stage")
    args = parser.parse_args()
    job = args.tree.resolve() / "containers/mb-import"
    args.work.mkdir(parents=True)
    stages = args.stages.split(",")
    dump = args.work / "dump"
    if "extract" not in stages:
        dump.mkdir()
        for path in args.snapshot.iterdir():
            if path.is_file() or (path.name == "curated" and "etl" not in stages):
                (dump / path.name).symlink_to(path.resolve())
    env = {**os.environ, "DUMP_TS": "2026-12-01T00:00:00Z", "TMPDIR": str(args.work), "PYTHONDONTWRITEBYTECODE": "1"}
    commands = {
        "extract": ["bash", "-o", "pipefail", "-c", f'{args.lbzip2} "$1" | python3 "$2" "$3"', "extract",
                    str(args.archive), str(job / "stream_extract.py"), str(dump)],
        "etl": ["bash", str(job / "etl.sh"), str(dump)],
        "import": ["bash", str(job / "import.sh"), str(dump / "curated")],
    }
    results = []
    for name in stages:
        results.append(run_stage(name, commands[name], env, args.work / f"{name}.log", args.limit))
        print(json.dumps(results[-1]), flush=True)
        if results[-1]["exit"]:
            print((args.work / f"{name}.log").read_text()[-600:], file=sys.stderr)
            break
    peak = max(results, key=lambda result: result["anon_mb"])
    print(json.dumps({"peak_stage": peak["stage"], "peak_anon_mb": peak["anon_mb"], "peak_rss_mb": max(r["rss_mb"] for r in results),
                      "ok": not any(result["exit"] for result in results)}))
    return any(result["exit"] for result in results)


if __name__ == "__main__":
    sys.exit(main())
