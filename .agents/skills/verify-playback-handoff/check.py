#!/usr/bin/env python3
"""Model-checks playback handoff between a member's devices. SKILL.md says how to read the result.

check.py               check the guards as the code has them now
check.py --self-test   also remove each guard in turn: every removal must break the promise
check.py --digests     print the coverage table for SKILL.md from the current code

Exit 0: the promise holds. 1: it breaks. 2: the check itself needs work."""
import concurrent.futures
import hashlib
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.request

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[2]
JAR_URL = "https://github.com/tlaplus/tlaplus/releases/download/v1.7.4/tla2tools.jar"
JAR_SHA256 = "936a262061c914694dfd669a543be24573c45d5aa0ff20a8b96b23d01e050e88"
SECONDS = 2400

SQL = "workers/api/src/member_devices.rs"
PLAYER = "apps/web/src/lib/player/connect.svelte.ts"
COVERED = {
    (SQL, "UPSERT_SQL"): "Upsert, Evict",
    (SQL, "STEP_SQL"): "Step",
    (SQL, "BESIDE_SQL"): "Step",
    (SQL, "HANDOFF_SQL"): "Request",
    (SQL, "CANCEL_SQL"): "Cancel",
    (SQL, "REMOVE_SQL"): "Leave, SignOff",
    ("workers/api/src/worker_entry.rs", "device_sync"): "Upsert, then Step",
    (PLAYER, "localState"): "Send",
    (PLAYER, "receive"): "Receive, Finish",
    (PLAYER, "sync"): "Send, Lose",
    (PLAYER, "expire"): "Pause, Evict",
    (PLAYER, "goOn"): "Request",
    (PLAYER, "start"): "Leave",
    (PLAYER, "handOff"): "Request",
    (PLAYER, "reclaim"): "Request, Resume",
    (PLAYER, "bringBack"): "Request",
    (PLAYER, "take"): "Request",
    (PLAYER, "arrange"): "Request",
    (PLAYER, "waitsForSolo"): "Request",
}
# The clause each guard stands for, and how many moves it takes to miss it.
GUARDS = {
    "HeardFirst": (SQL, "STEP_SQL", "d.taken_seq IS NULL OR d.taken_seq < m.seq OR", 2),
    "FreshReport": (SQL, "STEP_SQL", "d.state_at IS NULL OR d.state_at <= d.taken_at OR", 2),
    "ReportedPaused": (SQL, "STEP_SQL", "OR NOT d.paused)", 2),
    "KeepsReceiver": (SQL, "STEP_SQL", "SET delivered = TRUE, waits = ARRAY[m.destination]", 2),
    "TakesOnlyAnswers": (SQL, "STEP_SQL", "THEN $4::int8 IS NULL OR $4 >= h.seq ELSE", 2),
    "AnswersThisMove": (SQL, "STEP_SQL", "CASE WHEN d.paused AND $4 IS NOT NULL THEN $4 >= m.seq ELSE", 2),
    "StartWentOut": (SQL, "STEP_SQL", "OR h.delivered OR delivered.seq IS NOT NULL THEN h.seq ELSE h.seq - 1 END AS heard", 2),
    "WaitsForSounding": (SQL, "HANDOFF_SQL", "SELECT device_id FROM sounding UNION SELECT origin.id", 2),
    "WaitsForSource": (SQL, "HANDOFF_SQL", "UNION SELECT origin.id WHERE origin.id <> $2", 2),
    "CarriesWaits": (SQL, "HANDOFF_SQL", "UNION SELECT w.device_id FROM unnest(m.waits) AS w(device_id)", 2),
    "KeepsOwnStart": (SQL, "HANDOFF_SQL", "AND CASE WHEN m.delivered THEN w.device_id = m.destination", 3),
    "StartCountsAsSound": (PLAYER, "localState", "&& !starting,", 2),
    "AsksAfterPause": (PLAYER, "sync", "(delivered?.seq === seen || beside || releases)", 1),
    "AsksAfterLeaving": (PLAYER, "start", "yielded = { grant: player.selection.streamUrl, to: session.id, until: 0 };", 1),
    "StopsUnheard": (PLAYER, "expire", "if (left() > 0) {", 1),
    "DropsOldReplies": (PLAYER, "sync", "if (Date.now() - sentAt.wall < RIGHT_MS) reply = found;", 2),
    "IgnoresOldSignOffs": (SQL, "REMOVE_SQL", "AND ($3::int8 IS NULL OR visit <= $3)", 2),
    "KeepsNewestVisit": (SQL, "UPSERT_SQL", "visit = GREATEST(d.visit, EXCLUDED.visit)", 2),
    "KeepsNames": (SQL, "UPSERT_SQL", "SELECT $1, device_id, label, kind, visit, seen_at, account_session FROM evicted WHERE solo", 1),
    "AloneUnlessItKnows": (SQL, "UPSERT_SQL", "AND ($14 OR NOT EXISTS (", 1),
    "KeepsNewerNames": (SQL, "REMOVE_SQL", "AND NOT (holds AND EXISTS (SELECT 1 FROM public.member_away", 2),
    "KeepsItsLimit": (SQL, "BESIDE_SQL", "OR NOT me.paused AND NOT me.solo", 1),
    "WaitsForNames": (SQL, "HANDOFF_SQL", "UNION SELECT device_id FROM public.member_away WHERE user_id = $1 AND device_id <> $2 AND $8", 1),
    "HoldsForAlone": (SQL, "STEP_SQL", "OR (m.holds AND d.solo AND NOT d.paused)", 1),
    "AsksToWait": (PLAYER, "arrange", "...(solos && { solo: 'wait' })", 1),
    "AsksWhenUnsure": (PLAYER, "reclaim", "if (risked || !unsure()) return;", 2),
}
# What else must happen to miss a guard, where one departure is not enough.
NEEDS = {
    "TakesOnlyAnswers": dict(anytime=True, late=1),
    "AnswersThisMove": dict(anytime=True, late=1),
    "StartWentOut": dict(late=1),
    "KeepsOwnStart": {},
    "AsksAfterPause": dict(devices="abc", anytime=True),
    "AsksAfterLeaving": dict(departures=1, anytime=True),
    "IgnoresOldSignOffs": dict(departures=1, signoffs=True),
    "KeepsNewestVisit": dict(departures=1, late=1, signoffs=True),
    **{name: dict(departures=1, alone=True) for name in ("KeepsNames", "AloneUnlessItKnows", "WaitsForNames", "HoldsForAlone", "AsksToWait")},
    "KeepsNewerNames": dict(departures=2, signoffs=True, alone=True),
    "KeepsItsLimit": dict(departures=2, alone=True),
    "AsksWhenUnsure": dict(alone=True, lost=True, anyway=True, invariant="OnlyWhatWasChosen"),
}
# A player from before `heard` skips these clauses, and only such a player still needs ONLY_OLDER.
OLDER = {"TakesOnlyAnswers": False, "AnswersThisMove": False, "AsksAfterPause": False, "AsksAfterLeaving": False, "IgnoresOldSignOffs": False}
ONLY_OLDER = {"FreshReport", "ReportedPaused", "WaitsForSource"}


def squash(text):
    return re.sub(r"\s+", " ", text)


def block(path, name):
    """The SQL constant or function `name`, up to its closing line."""
    lines = (ROOT / path).read_text().splitlines()
    head = re.compile(rf"(\s*)(?:pub )?(?:const {name}\b|(?:async )?(?:fn|function) {name}\b)")
    for start, line in enumerate(lines):
        if found := head.match(line):
            const = "const " in line
            for end in range(start, len(lines)):
                if lines[end].endswith('";') or lines[end] == '"#;' if const else lines[end] == found[1] + "}":
                    return squash("\n".join(lines[start : end + 1]))
    sys.exit(f"{name} is no longer in {path}. Bring the model in line with the code first.")


def digests():
    return {key: hashlib.sha256(block(*key).encode()).hexdigest()[:12] for key in COVERED}


def table():
    rows = "\n".join(f"| `{p}` | `{n}` | {COVERED[p, n]} | `{d}` |" for (p, n), d in digests().items())
    return "| File | Code | Model step | Digest |\n| --- | --- | --- | --- |\n" + rows


def jar():
    cache = pathlib.Path(os.environ.get("XDG_CACHE_HOME", pathlib.Path.home() / ".cache")) / "tla2tools-1.7.4.jar"
    if not cache.exists():
        with urllib.request.urlopen(JAR_URL, timeout=60) as reply:
            data = reply.read()
        cache.parent.mkdir(parents=True, exist_ok=True)
        part = cache.with_suffix(f".{os.getpid()}")
        part.write_bytes(data)
        part.replace(cache)
    if hashlib.sha256(cache.read_bytes()).hexdigest() != JAR_SHA256:
        sys.exit(f"{cache} is not the pinned TLC release. Delete it and run this again.")
    return cache


def tlc(tool, workers, guards, moves, departures=0, late=0, anytime=False, signoffs=False, alone=False, lost=False, anyway=False, devices="ab", invariant="OneDevicePlays"):
    constants = {"MaxSeq": moves, "Departures": departures, "LateSyncs": late, "LateSignOffs": signoffs, "ResumeAnytime": anytime,
                 "Alone": alone, "Lost": lost, "Anyway": anyway, **guards}
    named = " ".join(f"{device} = {device}" for device in devices)
    config = ["SPECIFICATION Spec", f"INVARIANT {invariant}", "CHECK_DEADLOCK FALSE", "SYMMETRY Others",
              f"CONSTANTS {named} Device = {{{', '.join(devices)}}} First = a"]
    config += [f"{name} = {str(value).upper()}" for name, value in constants.items()]
    with tempfile.TemporaryDirectory() as scratch:
        shutil.copy(HERE / "PlaybackHandoff.tla", scratch)
        pathlib.Path(scratch, "PlaybackHandoff.cfg").write_text("\n".join(config))
        command = ["java", f"-Djava.io.tmpdir={scratch}", "-XX:+UseParallelGC", "-Xmx2g", "-cp", tool, "tlc2.TLC"]
        try:
            out = subprocess.run([*command, "-workers", str(workers), "PlaybackHandoff"], cwd=scratch,
                                 capture_output=True, text=True, timeout=SECONDS, check=False).stdout
        except subprocess.TimeoutExpired:
            return None, f"no result in {SECONDS} s"
    if "No error has been found" in out:
        return True, re.findall(r"[\d,]+ distinct states found", out)[-1]
    if f"Invariant {invariant} is violated" in out:
        return False, steps(out)
    return None, out[-2000:]


def steps(out):
    """A counterexample as one line per step: the action, and what it changed."""
    lines, before = [], {}
    for state in re.split(r"\nState \d+: ", out)[1:]:
        head, body = state.split("\n", 1)
        after = {name: squash(value) for name, value in re.findall(r"/\\ (\w+) = (.*?)(?=\n/\\ |\n\n|\Z)", body, re.S)}
        if before:
            changed = "; ".join(f"{name} = {value}" for name, value in after.items() if before[name] != value)
            action = re.match(r"<(\w+)", head)[1]
            lines.append(f"  {len(lines) + 1}. {action}: {changed}")
        before = after
    return "\n".join(lines)


def main(argv):
    if argv == ["--digests"]:
        print(table())
        return 0
    if argv not in ([], ["--self-test"]):
        sys.exit(__doc__)
    if not shutil.which("java"):
        sys.exit("TLC needs Java 11 or newer on PATH.")

    record = (HERE / "SKILL.md").read_text()
    moved = [f"{path} {name}" for (path, name), digest in digests().items() if f"| `{path}` | `{name}` | {COVERED[path, name]} | `{digest}` |" not in record]
    guards = {name: clause in block(path, code) for name, (path, code, clause, _) in GUARDS.items()}
    for name, there in guards.items():
        if not there:
            print(f"GONE   {name}: {GUARDS[name][1]} no longer has `{GUARDS[name][2]}`")

    runs = {
        "2 devices, 3 moves": (True, dict(workers=3, guards=guards, moves=3)),
        "2 devices, 2 moves, 1 departure": (True, dict(workers=2, guards=guards, moves=2, departures=1, signoffs=True)),
        "2 devices, 2 moves, play pressed at any time": (True, dict(workers=2, guards=guards, moves=2, anytime=True)),
        "2 devices, 1 move, 1 departure, play pressed at any time, a late sync": (True, dict(workers=2, guards=guards, moves=1, departures=1, anytime=True, late=1, signoffs=True)),
        "2 devices, 2 moves, 1 departure, players without `heard`": (True, dict(workers=2, guards={**guards, **OLDER}, moves=2, departures=1)),
        "2 devices, 2 moves, 1 departure, play pressed at any time": (True, dict(workers=2, guards=guards, moves=2, departures=1, anytime=True, signoffs=True)),
        "3 devices, 1 move, 1 departure, play pressed at any time": (True, dict(workers=2, guards=guards, moves=1, departures=1, anytime=True, signoffs=True, devices="abc")),
        "3 devices, 1 move, a late sync": (True, dict(workers=3, guards=guards, moves=1, late=1, devices="abc")),
        "2 devices, 2 moves, 1 departure, the first was alone, play pressed at any time": (True, dict(workers=2, guards=guards, moves=2, departures=1, anytime=True, signoffs=True, alone=True)),
        "2 devices, 1 move, 2 departures, the first was alone": (True, dict(workers=2, guards=guards, moves=1, departures=2, signoffs=True, alone=True)),
        "2 devices, 1 move, 1 departure, the first was alone, a late sync": (True, dict(workers=2, guards=guards, moves=1, departures=1, late=1, signoffs=True, alone=True)),
        "3 devices, 1 move, 1 departure, the first was alone": (True, dict(workers=4, guards=guards, moves=1, departures=1, signoffs=True, alone=True, devices="abc")),
        "2 devices, 2 moves, the first was alone and is lost, the member starts anyway": (True, dict(workers=2, guards=guards, moves=2, alone=True, lost=True, anyway=True, invariant="OnlyWhatWasChosen")),
        "3 devices, 1 move, the first was alone and is lost, the member starts anyway": (True, dict(workers=4, guards=guards, moves=1, alone=True, lost=True, anyway=True, devices="abc", invariant="OnlyWhatWasChosen")),
        "a start that waits for nobody can overlap": (False, dict(workers=1, guards=guards, moves=1, alone=True, lost=True, anyway=True)),
        "playback can move": (False, dict(workers=1, guards=guards, moves=1, invariant="NeverMoves")),
    }
    if argv:
        runs["2 devices, 2 moves, play pressed at any time, a late sync"] = (True, dict(workers=4, guards=guards, moves=2, anytime=True, late=1))
        for name, (*_, moves) in GUARDS.items():
            broken = {**guards, **(OLDER if name in ONLY_OLDER else {}), name: False}
            runs[f"without {name}"] = (False, dict(workers=2, guards=broken, moves=moves, **NEEDS.get(name, dict(departures=1))))

    tool, broke, unsure = jar(), False, bool(moved)
    cores = os.cpu_count() or 2
    with concurrent.futures.ThreadPoolExecutor(max(1, min(4, cores // 2))) as pool:
        jobs = {name: pool.submit(tlc, tool, **options) for name, (_, options) in runs.items()}
        for name, job in jobs.items():
            wanted, (holds, detail) = runs[name][0], job.result()
            if holds is None:
                unsure = True
                print(f"ERROR  {name}\n{detail}")
            elif holds == wanted:
                print(f"ok     {name}: {detail if holds else f'broken in {len(detail.splitlines())} steps, as expected'}")
            elif wanted:
                broke = True
                print(f"BROKEN {name}: a second device can start while another one sounds or may still start\n{detail}")
            else:
                unsure = True
                print(f"STALE  {name}: this must break the model and no longer does ({detail})")
    for name in moved:
        print(f"MOVED  {name} changed since the sync commit in SKILL.md. Check that the model still describes it.")
    return 1 if broke else 2 if unsure else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
