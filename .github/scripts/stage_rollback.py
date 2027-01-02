#!/usr/bin/env python3
"""Stage one rollback asset from scripts/rollback/ as the next numbered migration.

Usage: stage_rollback.py ASSET --app-ledger FILE --mirror-ledger FILE --deployed FILE [--hold-blockers FILE] [--root DIR]

The assets sit outside migrations/, so no deploy or mirror step can run them until this copies one in. ASSET is
hold_hidden_plans, restore_hidden_plans, drop_mb_search_album_pair or restore_mb_search_album_pair, or
revert_owner_plans, which writes nothing and checks that a PR reverting the API to one without owner-managed plans
may merge.

A deploy applies migrations before its Workers ship, and a failed cutover leaves the previous Workers serving. The
older API lists every plan row to signed-in members, so hidden plans are held and restored only while the API that
hides them serves, and the revert merges only once the hold is in effect: hold (its own PR), revert, ship the
candidate API again, restore (its own PR).

Staging reads what production is, never what a branch says it is:
- --app-ledger and --mirror-ledger hold each database's `public.schema_migrations` rows as `file sha256` lines
  (psql -At -F' ' of `SELECT file, sha256 FROM public.schema_migrations ORDER BY file`): the app's, read by a
  credential holder, and the mirror's, which `mirror-plan` prints.
- --deployed holds the body of `GET https://nntune.com/api/build` (ADR 0011): `{"sha": "<40 hex>"}`.
- --hold-blockers, for the owner-managed plan steps, holds the output of scripts/rollback/hold_blockers.sql on the
  app database: whether plans are held, and what the older API would expose or interrupt.

It refuses, and writes nothing, when:
- a ledger is missing, empty, malformed or lists a file twice, holds the other database's rows, holds a row this
  tree's manifest lacks, or skips a migration before its last row;
- the deployed build is unknown or absent here, its app migrations are not exactly the app ledger, or this tree does
  not extend its manifest;
- the step's own history is wrong: what it undoes is not applied, it would repeat itself (hold and restore, drop and
  restore alternate), or the other step of its pair is staged and not yet applied;
- the deployed API or this tree's API is the wrong one for the step: the view is dropped only once the deployed API
  no longer reads it, and restored before an API that reads it ships; hidden plans are held and restored only under
  the deployed API that hides them, never in the PR that reverts it;
- the plans are already held (hold), not held (restore, revert), or something blocks the older API (see
  hold_blockers.sql), or that state was read at another ledger;
- the mirror changed after 0122, so the pins below no longer describe the result.

Staging again an asset that is staged and not yet applied writes nothing and succeeds.

It writes migrations/NNNN_ASSET.sql, numbered one past the manifests and ledgers, with its manifest entry. A mirror
asset also gets its MIRROR_SCHEMA and MIRROR_OBJECTS pins in staging_replay_deploy.py and its entry in the runtime
cases' MIRROR_FILES: both states retain the title checkpoint and edition search.
"""
import argparse
import hashlib
import re
import subprocess
import sys
import tomllib
from pathlib import Path

import migration_history

# Measured after dropping the view on 0122. No earlier manifest prefix has this shape.
WITHOUT_SEARCH_VIEW = {
    "MIRROR_SCHEMA": "90bfb23811baf655cfd58cf67b29f929272d1503804a8c5a094d8c9c38143511",
    "MIRROR_OBJECTS": "97c89d4f66c609aab22a3f64aee415ce6ddc9855d46ac8ef7f780c83ea3feaf8",
}

ASSETS = {
    # asset: (target, the migration it follows, its opposite)
    "hold_hidden_plans": ("app", "0109_owner_plans.sql", "restore_hidden_plans"),
    "restore_hidden_plans": ("app", "0109_owner_plans.sql", "hold_hidden_plans"),
    "drop_mb_search_album_pair": ("mirror", "0122_mb_search_edition.sql", "restore_mb_search_album_pair"),
    "restore_mb_search_album_pair": ("mirror", "0122_mb_search_edition.sql", "drop_mb_search_album_pair"),
}
REVERT = "revert_owner_plans"
ALBUMS = "workers/api/src/catalogue_search/albums.sql"
API_SRC = "workers/api/src"
DEPLOY = "containers/mb-import/staging_replay_deploy.py"
CASES = ".github/scripts/apply_migration_runtime_cases.py"
MANIFEST = "migrations/manifest.toml"
RECEIPT = re.compile(r"(\d{4}_[a-z0-9_]+\.sql) ([0-9a-f]{64})")
SHA = re.compile(r"[0-9a-f]{40}")


class Refused(Exception):
    pass


def git(root, *args):
    r = subprocess.run(["git", "-C", str(root), *args], capture_output=True, text=True, check=False)
    return r.stdout if r.returncode == 0 else None


def read_ledger(path, role):
    """One database's receipts, in file order, exactly as exported."""
    if not path.is_file():
        raise Refused(f"ledger_missing: no {role} ledger at {path}")
    lines = path.read_text().splitlines()
    if not any(line.strip() for line in lines):
        raise Refused(f"ledger_empty: the {role} ledger {path.name} has no rows; export it from the {role} database")
    receipts = []
    for number, line in enumerate(lines, start=1):
        match = RECEIPT.fullmatch(line.strip())
        if not match:
            raise Refused(f"ledger_malformed: {path.name} line {number} is not `file sha256`")
        receipts.append(match.groups())
    files = [file for file, _ in receipts]
    if len(set(files)) != len(files):
        twice = sorted({f for f in files if files.count(f) > 1})
        raise Refused(f"ledger_duplicate: {path.name} lists {', '.join(twice)} more than once")
    return sorted(receipts)


def read_deployed(path, root):
    if not path.is_file():
        raise Refused(f"deployed_unknown: no /api/build response at {path}")
    try:
        body = migration_history.decode_json(path.read_text())
    except ValueError:
        body = None
    if not (isinstance(body, dict) and list(body) == ["sha"] and isinstance(body["sha"], str)
            and SHA.fullmatch(body["sha"])):
        raise Refused('deployed_unknown: /api/build must be exactly {"sha": "<40 hex>"}; "unknown" proves nothing')
    sha = body["sha"]
    if git(root, "cat-file", "-e", f"{sha}^{{commit}}") is None:
        raise Refused(f"deployed_unknown: the deployed commit {sha[:12]} is not in this repository; fetch it")
    return sha


def manifest(text):
    return tomllib.loads(text)["migration"]


def applied(entries, receipts, role, ledger_name):
    """The manifest entries the ledger records, which must be every one of the role's entries up to its last row."""
    by_receipt = {(e["file"], e["sha256"]): e for e in entries}
    by_receipt |= {(r["file"], r["sha256"]): e for e in entries for r in e.get("renamed_from", [])}
    recorded = {}
    for file, sha in receipts:
        entry = by_receipt.get((file, sha))
        if entry is None:
            raise Refused(f"ledger_unknown: {file} {sha[:12]} in {ledger_name} is not in this manifest; "
                          "refresh the branch onto the history the database holds")
        if entry["target"] != role:
            raise Refused(f"ledger_swapped: {ledger_name} holds {file}, a {entry['target']} migration, "
                          f"as the {role} ledger")
        canonical = entry["file"]
        if canonical in recorded:
            raise Refused(f"ledger_duplicate: {ledger_name} lists the same migration twice "
                          f"under {recorded[canonical]} and {file}")
        recorded[canonical] = file
    expected = [e["file"] for e in entries if e["target"] == role]
    order = sorted(recorded, key=expected.index)
    if order != expected[:len(order)]:
        missing = next(f for f in expected if f not in recorded)
        raise Refused(f"ledger_incomplete: {ledger_name} has no receipt for {missing}, which precedes {order[-1]}")
    return order


def reads_view(text):
    return "mb_search_album_pair" in text


def tree_has_owner_plans(root):
    return any("plan_assignments" in p.read_text() for p in (root / API_SRC).rglob("*.rs"))


def deployed_has_owner_plans(root, sha):
    return bool(git(root, "grep", "-l", "plan_assignments", sha, "--", f"{API_SRC}/*.rs"))


def check_plans(asset, root, sha, blockers, app_tip):
    """Owner-managed plan steps: each runs under the deployed API that hides plans, and only from the state it needs."""
    if not deployed_has_owner_plans(root, sha):
        if asset == "restore_hidden_plans":
            raise Refused(f"deployed_lacks_owner_plans: the deployed build {sha[:12]} lists every plan; ship the API "
                          "that hides plans and let it deploy before restoring them")
        raise Refused(f"nothing_to_undo: the deployed build {sha[:12]} has no owner-managed plans")
    if asset == REVERT:
        if tree_has_owner_plans(root):
            raise Refused("api_still_has_owner_plans: this tree keeps owner-managed plans, so it is not the revert")
    elif not tree_has_owner_plans(root):
        raise Refused(f"api_lacks_owner_plans: stage {asset} in its own PR under the API that hides plans, "
                      "never with the revert")
    held, found = read_plan_state(blockers, app_tip)
    if asset == "restore_hidden_plans":
        if not held:
            raise Refused(f"nothing_held: no plans are held at {app_tip}")
        return
    if found:
        raise Refused(f"hold_blocked: the older API would expose or interrupt: {'; '.join(found)}. "
                      "Revert search alone instead, or fix forward")
    if asset == "hold_hidden_plans" and held:
        raise Refused(f"already_held: the plans are held at {app_tip}; the revert may merge")
    if asset == REVERT and not held:
        raise Refused(f"not_held: nothing is held at {app_tip}; deploy hold_hidden_plans under this API first")


def check_version(asset, root, sha):
    tree_reads = reads_view((root / ALBUMS).read_text())
    if asset == "drop_mb_search_album_pair":
        if reads_view(git(root, "show", f"{sha}:{ALBUMS}") or ""):
            raise Refused(f"deployed_reads_view: the deployed build {sha[:12]} searches mb_search_album_pair; "
                          "revert the API in an earlier PR and let it deploy first")
        if tree_reads:
            raise Refused("api_reads_view: this tree searches mb_search_album_pair")
    if asset == "restore_mb_search_album_pair" and tree_reads:
        raise Refused("api_reads_view: restore the view in a PR before the API that reads it, then ship that API")


def read_plan_state(path, app_tip):
    """hold_blockers.sql's output: `checked <app ledger tip>`, `held` while plans are held, then one line per blocker."""
    if path is None or not path.is_file() or not path.read_text().strip():
        raise Refused("blockers_missing: run scripts/rollback/hold_blockers.sql on the app database and pass "
                      "its output with --hold-blockers")
    lines = [line.strip() for line in path.read_text().splitlines() if line.strip()]
    if lines[0] != f"checked {app_tip}":
        raise Refused(f"blockers_stale: {path.name} was read at `{lines[0]}`, not at the app ledger's {app_tip}")
    held = lines[1:2] == ["held"]
    return held, lines[1 + held:]


def stage(asset, root, app_ledger, mirror_ledger, deployed, blockers=None):
    target, subject, opposite = ASSETS.get(asset, ("app", "0109_owner_plans.sql", None))
    entries = manifest((root / MANIFEST).read_text())
    receipts = {"app": read_ledger(app_ledger, "app"), "mirror": read_ledger(mirror_ledger, "mirror")}
    names = {"app": app_ledger.name, "mirror": mirror_ledger.name}
    done = {role: applied(entries, receipts[role], role, names[role]) for role in receipts}

    sha = read_deployed(deployed, root)
    shipped = manifest(git(root, "show", f"{sha}:{MANIFEST}") or "migration = []")
    if [(e["file"], e["sha256"]) for e in entries[:len(shipped)]] != [(e["file"], e["sha256"]) for e in shipped]:
        raise Refused(f"tree_not_on_deployed: this manifest does not extend the deployed build {sha[:12]}'s; "
                      "refresh the branch onto it")
    shipped_app = [e["file"] for e in shipped if e["target"] == "app"]
    if done["app"] != shipped_app:
        gap = sorted(set(shipped_app) ^ set(done["app"]))
        raise Refused(f"deployed_mismatch: the deploy of {sha[:12]} applies exactly its app migrations, but the app "
                      f"ledger differs by {', '.join(gap)}; export the ledger and /api/build together")
    shipped_mirror = [e["file"] for e in shipped if e["target"] == "mirror"]
    if done["mirror"] != shipped_mirror[:len(done["mirror"])]:
        raise Refused(f"deployed_mismatch: the mirror ledger records migrations the deployed build {sha[:12]} lacks")

    if subject not in done[target]:
        raise Refused(f"subject_not_applied: the {target} ledger has no receipt for {subject}")
    pair = re.compile(r"\d{4}_(hold_hidden_plans|restore_hidden_plans)\.sql" if target == "app"
                      else r"\d{4}_(drop|restore)_mb_search_album_pair\.sql")
    files = [e["file"] for e in entries]
    applied_pair = [f for f in done[target] if pair.fullmatch(f)]
    pending_pair = [f for f in files if pair.fullmatch(f) and f not in done[target]]
    if pending_pair:
        staged = pending_pair[-1]
        if pending_pair == [staged] and staged[5:-4] == asset:
            return staged, False
        raise Refused(f"pair_pending: {', '.join(pending_pair)} is staged and not applied; deploy it first")
    mirror = [e for e in entries if e["target"] == "mirror"]
    if target == "mirror":
        last = applied_pair[-1][5:-4] if applied_pair else None
        if not (last == opposite or (asset.startswith("drop_") and last is None)):
            raise Refused(f"out_of_turn: the last applied of this pair is "
                          f"{applied_pair[-1] if applied_pair else 'none'}; {asset} "
                          f"{'opens the pair' if asset.startswith('drop_') else f'follows {opposite}'}")
        if mirror[-1]["file"] != (applied_pair[-1] if applied_pair else subject):
            raise Refused(f"mirror_moved: {mirror[-1]['file']} follows "
                          f"{applied_pair[-1] if applied_pair else subject}; derive this asset and its pins again")
        check_version(asset, root, sha)
    else:
        check_plans(asset, root, sha, blockers, done["app"][-1])
    if asset == REVERT:
        return None, False

    numbers = [int(f[:4]) for f in files] + [int(e["file"][:4]) for e in shipped]
    numbers += [int(f[:4]) for rows in receipts.values() for f, _ in rows]
    name = f"{max(numbers) + 1:04d}_{asset}.sql"
    data = (root / "scripts/rollback" / f"{asset}.sql").read_bytes()
    sha256 = hashlib.sha256(data).hexdigest()
    writes = {root / "migrations" / name: data,
              root / MANIFEST: ((root / MANIFEST).read_text().rstrip("\n") + f'\n\n[[migration]]\nfile = "{name}"\n'
                                f'target = "{target}"\nsha256 = "{sha256}"\n').encode()}
    if target == "mirror":
        code = (root / DEPLOY).read_text()
        for table in ("MIRROR_SCHEMA", "MIRROR_OBJECTS"):
            block = re.search(rf"^{table} = \{{\n(.*?)\n\}}\n", code, re.S | re.M)
            if asset.startswith("drop_"):
                pin = WITHOUT_SEARCH_VIEW[table]
            else:
                pin = re.search(rf'^    "{re.escape(subject)}": "([0-9a-f]{{64}})",$', block.group(1), re.M).group(1)
            code = code[:block.end(1)] + f'\n    "{name}": "{pin}",' + code[block.end(1):]
        writes[root / DEPLOY] = code.encode()
        cases = (root / CASES).read_text()
        block = re.search(r"^MIRROR_FILES = \[\n(.*?)\n\]\n", cases, re.S | re.M)
        writes[root / CASES] = (cases[:block.end(1)] + f'\n    ("{name}", "{sha256}"),' + cases[block.end(1):]).encode()
    for path, content in writes.items():
        path.write_bytes(content)
    return name, True


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("asset", choices=sorted([*ASSETS, REVERT]))
    parser.add_argument("--app-ledger", type=Path, required=True)
    parser.add_argument("--mirror-ledger", type=Path, required=True)
    parser.add_argument("--deployed", type=Path, required=True)
    parser.add_argument("--hold-blockers", type=Path)
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[2])
    args = parser.parse_args(argv)
    try:
        name, wrote = stage(args.asset, args.root.resolve(), args.app_ledger, args.mirror_ledger, args.deployed,
                            args.hold_blockers)
    except Refused as err:
        print(f"stage-rollback: refused: {err}", file=sys.stderr)
        return 1
    if name is None:
        print(f"stage-rollback: {REVERT}: the plans are held and nothing blocks the older API; this revert may "
              "merge; nothing written")
    elif wrote:
        print(f"stage-rollback: wrote migrations/{name} ({ASSETS[args.asset][0]})")
    else:
        print(f"stage-rollback: migrations/{name} is already staged and not yet applied; nothing written")
    return 0


if __name__ == "__main__":
    sys.exit(main())
