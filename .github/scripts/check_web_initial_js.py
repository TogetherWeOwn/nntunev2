#!/usr/bin/env python3
"""Per-route initial client JS: what a cold load fetches before hydration.

Per page route, raw and gzip: client entry, root layout and error nodes, the
route's nodes, render-blocking ``app.html`` scripts and the root-layout load-time
import (the player, only on the routes whose load imports it), with the full static-import closure (Node reads the server manifest
and parses chunks with acorn). Missing, partial, empty and over-budget
measurements fail CI. Every route must fit the targets below unless it has an
entry in ``ROUTE_CEILINGS``, which pins the size it had when the entry was
written and may only shrink.
"""

from __future__ import annotations

import argparse
import gzip
import json
import os
import re
import stat
import subprocess
import sys
from pathlib import Path

TARGET_ROUTE_RAW_BYTES = 150_000
TARGET_ROUTE_GZIP_BYTES = 60_000
TARGET_ROUTE_SPECIFIC_GZIP_BYTES = 40_000
# Routes that still exceed the targets, each with its enforced (raw, gzip) ceiling: the size
# measured when the entry was written plus about 1% for build-time chunk hash variation,
# rounded up to 100 B. A ceiling only ratchets down; a route that meets the targets must
# drop its entry (the check fails otherwise). Never raise one to turn a red build green.
ROUTE_CEILINGS: dict[str, tuple[int, int]] = {
    "/": (165_300, 65_300),
    "/account/billing": (179_900, 71_300),
    "/account/invites": (200_600, 77_000),
    "/account/security": (193_000, 74_300),
    "/admin/invite-policy": (193_300, 74_500),
    "/admin/invite-windows": (195_300, 75_200),
    "/admin/invites": (195_100, 75_200),
    "/admin/invites/issue": (197_000, 75_800),
    "/admin/invites/tree": (193_700, 74_500),
    "/admin/track-requests": (199_900, 76_900),
    "/auth/magic": (193_100, 74_200),
    "/demo/player": (225_700, 88_000),
    "/home": (211_500, 82_400),
    "/library": (353_400, 134_000),
    "/library/liked": (208_600, 81_200),
    "/library/recent": (196_300, 75_900),
    "/login": (171_500, 67_600),
    "/now-playing": (275_700, 107_000),
    "/pricing": (173_300, 68_800),
    "/requests": (203_900, 78_300),
    "/search": (199_200, 77_400),
    "/settings": (173_300, 68_300),
    "/signup": (175_200, 69_000),
}
# Mirrors apps/web/src/lib/shell/public-routes.ts (pinned by a self-test).
PUBLIC_BASES = ("/login", "/signup", "/pricing", "/demo", "/auth")
# Routes whose apps/web/src/routes/+layout.ts load imports the app player before hydration.
PLAYER_ROUTES = ("/library", "/now-playing")
# Module +layout.ts imports before hydration (pinned by a self-test against +layout.ts).
LOAD_TIME_IMPORTS = {"src/lib/player/AppPlayer.svelte": "player"}
# Same-origin scripts apps/web/src/app.html loads before first paint (pinned).
RENDER_BLOCKING = ("appearance-init.js",)
WEB_DIR = Path(__file__).resolve().parents[2] / "apps" / "web"
DEFAULT_OUTPUT_DIR = WEB_DIR / ".svelte-kit" / "output"
READ_MANIFEST = """const { manifest } = await import(process.argv[1]); const { start, app, imports: entry } = manifest.client; console.log(JSON.stringify({ entry, boot: [start, app],
routes: manifest.routes.map(({ id, page }) => ({ id, page: page && { layouts: page.layouts, errors: page.errors, leaf: page.leaf } })) }));"""
READ_GRAPH = """import { createRequire } from 'node:module'; import { lstatSync, readFileSync, realpathSync } from 'node:fs'; import { posix } from 'node:path';
const acorn = createRequire(import.meta.resolve('svelte'))('acorn'); const [dir] = process.argv.slice(1);
const graph = {}; const stack = JSON.parse(readFileSync(0, 'utf8')); while (stack.length) { const file = stack.pop(); if (file in graph) continue;
  const path = `${dir}/${file}`; if (!lstatSync(path).isFile() || !realpathSync(path).startsWith(`${dir}/`)) throw new Error(`unsafe chunk ${file}`);
  const body = acorn.parse(readFileSync(path, 'utf8'), { ecmaVersion: 'latest', sourceType: 'module' }).body;
  graph[file] = body.filter((n) => n.source).map(({ source: { value } }) => {
    const to = posix.normalize(posix.join(posix.dirname(file), value));
    return /^\\.\\.?\\//.test(value) && !to.startsWith('../') ? to : `!${value}`; });  // '!': non-relative or escaping
  stack.push(...graph[file].filter((to) => !to.startsWith('!'))); } console.log(JSON.stringify(graph));"""


class InitialJsError(Exception):  # initial JS could not be measured safely
    pass


def read_regular(path: Path) -> bytes:
    try:
        if not stat.S_ISREG(path.lstat().st_mode):
            raise InitialJsError(f"not a regular file: {str(path)!r}")
        return path.read_bytes()
    except OSError as exc:
        raise InitialJsError(f"cannot read {str(path)!r}: {exc}") from exc


def strings(items: object, source: Path) -> list[str]:
    if not isinstance(items, list) or not items or not all(isinstance(i, str) and i for i in items):
        raise InitialJsError(f"empty or invalid imports list in {str(source)!r}")
    return items


def run_node(script: str, args: list[str], stdin: str = "") -> object:
    try:
        done = subprocess.run(["node", "--input-type=module", "-e", script, *args], input=stdin, cwd=WEB_DIR,
                              capture_output=True, text=True, timeout=120, check=True)
        return json.loads(done.stdout)
    except (OSError, subprocess.SubprocessError, ValueError) as exc:
        lines = (getattr(exc, "stderr", None) or str(exc)).splitlines()
        detail = [line.strip() for line in lines if re.match(r"\s*\w*Error\b", line)][:1] or lines[-1:]
        raise InitialJsError(f"node could not read the build output: {detail}") from exc


def parse_server_manifest(server_dir: Path) -> tuple[list[str], dict[str, list[int]], int]:
    path = server_dir / "manifest.js"
    read_regular(path)
    data = run_node(READ_MANIFEST, [path.resolve().as_uri()])
    try:
        entry, seen, routes, errors = strings(data["entry"], path), set(), {}, set()
        if not set(strings(data["boot"], path)) <= set(entry):
            raise InitialJsError(f"boot entries {data['boot']!r} missing from client imports in {str(path)!r}")
        for route in data["routes"]:
            route_id, page = route["id"], route["page"]
            if not isinstance(route_id, str) or route_id in seen:
                raise InitialJsError(f"invalid or duplicate route id {route_id!r} in {str(path)!r}")
            seen.add(route_id)
            if page is not None:  # endpoint-only routes ship no client JS
                routes[route_id] = [*(n for n in page["layouts"] if n is not None), page["leaf"]]
                errors.add(page["errors"][0])
    except (KeyError, TypeError, IndexError) as exc:
        raise InitialJsError(f"unexpected route table in {str(path)!r}: {exc!r}") from exc
    for route_id, nodes in routes.items():
        if len(nodes) < 2 or not all(type(n) is int and n >= 0 for n in [*nodes, *errors]):
            raise InitialJsError(f"route {route_id!r} has invalid nodes {nodes!r} or error nodes {errors!r}")
    if not routes or len(errors) != 1:
        raise InitialJsError(f"no page routes or no single root error node in {str(path)!r}")
    return entry, routes, errors.pop()


def node_imports(server_dir: Path, index: int) -> list[str]:
    path = server_dir / "nodes" / f"{index}.js"
    text = read_regular(path).decode("utf-8")
    match = re.search(r"^export const imports = (\[[^\]]*\]);$", text, re.MULTILINE)
    try:
        return strings(json.loads(match.group(1)) if match else None, path)
    except json.JSONDecodeError as exc:
        raise InitialJsError(f"unparsable imports list in {str(path)!r}") from exc


def load_time_files(client_dir: Path, root_file: str, nodes: dict[int, list[str]]) -> dict[str, str]:
    """Load-time chunk per route kind (one root-layout dynamic import by ``src`` or chunk name); checks node chunks."""
    path = client_dir / ".vite" / "manifest.json"
    try:
        manifest = json.loads(read_regular(path))
    except json.JSONDecodeError as exc:
        raise InitialJsError(f"unparsable Vite manifest {str(path)!r}") from exc
    entries = {k: e for k, e in (manifest.items() if isinstance(manifest, dict) else []) if isinstance(e, dict)}
    for index, files in nodes.items():
        if [e.get("file") for k, e in entries.items() if k.endswith(f"/nodes/{index}.js")] not in ([f] for f in files):
            raise InitialJsError(f"node {index}'s own chunk is not exactly once in its preload list")
    roots = [e for e in entries.values() if e.get("file") == root_file]
    if len(roots) != 1:
        raise InitialJsError(f"root layout {root_file!r} not found once in {str(path)!r}")
    result = {}
    for module, kind in LOAD_TIME_IMPORTS.items():
        stem = Path(module).name.split(".")[0]
        files = [entries[key].get("file") for key in roots[0].get("dynamicImports", [])
                 if key in entries and (entries[key].get("src") == module or entries[key].get("name") == stem)]
        if len(files) != 1 or not isinstance(files[0], str):
            raise InitialJsError(f"load-time import {module!r} is not exactly one dynamic import of the root layout")
        result[kind] = files[0]
    return result


def measure_routes(output_dir: Path) -> list[dict]:
    client_dir, server_dir = output_dir / "client", output_dir / "server"
    for directory in (client_dir, server_dir):
        if not directory.is_dir() or directory.is_symlink():
            raise InitialJsError(f"build output dir is missing: {str(directory)!r}")
    entry, routes, error_root = parse_server_manifest(server_dir)
    nodes = {i: node_imports(server_dir, i) for i in {error_root, *(n for ns in routes.values() for n in ns)}}
    roots = {route_nodes[0] for route_nodes in routes.values()}
    if len(roots) != 1:
        raise InitialJsError(f"routes disagree on the root layout node: {sorted(roots)}")
    root = nodes[roots.pop()]
    player = load_time_files(client_dir, root[0], nodes)
    client_root, sizes = client_dir.resolve(), {}

    def size(names: set[str]) -> tuple[int, int]:
        for name in names - sizes.keys():
            if not name.endswith(".js") or client_root not in (client_dir / name).resolve().parents:
                raise InitialJsError(f"initial file outside the client JS output: {name!r}")
            data = read_regular(client_dir / name)
            if not data:
                raise InitialJsError(f"initial file is empty: {name!r}")
            sizes[name] = (len(data), len(gzip.compress(data, compresslevel=9, mtime=0)))
        return sum(sizes[n][0] for n in names), sum(sizes[n][1] for n in names)

    starts = {*entry, *(f for files in nodes.values() for f in files), *player.values()}
    size(starts)  # validates every root before node reads it
    graph = run_node(READ_GRAPH, [str(client_dir.resolve())], json.dumps(sorted(starts)))
    if not isinstance(graph, dict) or not starts <= graph.keys():
        raise InitialJsError("node returned an incomplete import graph")
    bad = sorted({f"{k} -> {d[1:]}" for k, deps in graph.items() for d in deps if d.startswith("!")})
    if bad:
        raise InitialJsError(f"non-relative or escaping static imports: {bad[:3]}")

    def closure(names: set[str]) -> set[str]:
        found, stack = set(), list(names)
        while stack:
            if (name := stack.pop()) not in found:
                found.add(name)
                stack.extend(graph.get(name, []))
        return found

    shared = closure({*entry, *root, *nodes[error_root]}) | set(RENDER_BLOCKING)
    extra = {kind: closure({file}) for kind, file in player.items()}
    rows = []
    for route_id, route_nodes in routes.items():
        kind = "public" if route_id == "/" or any(route_id == b or route_id.startswith(f"{b}/") for b in PUBLIC_BASES) else "app"
        baseline = set(shared)
        if route_id in PLAYER_ROUTES:
            baseline |= extra["player"]
        files = baseline | closure({f for n in route_nodes for f in nodes[n]})
        raw, gz = size(files)
        rows.append(dict(route=route_id, kind=kind, files=len(files), raw=raw, gzip=gz, specific=size(files - baseline)[1]))
    return sorted(rows, key=lambda row: (-row["gzip"], row["route"]))


def limits_for(route: str) -> tuple[int, int]:
    return ROUTE_CEILINGS.get(route, (TARGET_ROUTE_RAW_BYTES, TARGET_ROUTE_GZIP_BYTES))


def overages(rows: list[dict]) -> list[str]:
    found = []
    for r in rows:
        raw_limit, gzip_limit = limits_for(r["route"])
        for key, limit in (("raw", raw_limit), ("gzip", gzip_limit), ("specific", TARGET_ROUTE_SPECIFIC_GZIP_BYTES)):
            if r[key] > limit:
                found.append(f"{r['route']} {key} {r[key]} B > {limit} B")
    seen = {r["route"]: r for r in rows}
    for route, (raw_limit, gzip_limit) in ROUTE_CEILINGS.items():
        row = seen.get(route)
        if row is None:
            found.append(f"{route} has a ceiling but no page route in the build; remove the stale entry")
        elif row["raw"] <= TARGET_ROUTE_RAW_BYTES and row["gzip"] <= TARGET_ROUTE_GZIP_BYTES:
            found.append(f"{route} meets the targets ({row['raw']} B raw, {row['gzip']} B gzip); remove its ceiling")
        elif raw_limit < TARGET_ROUTE_RAW_BYTES or gzip_limit < TARGET_ROUTE_GZIP_BYTES:
            found.append(f"{route} ceiling {raw_limit}/{gzip_limit} B is under the targets; remove the entry")
    return found


def publish(rows: list[dict], over: list[str]) -> None:
    if os.environ.get("GITHUB_ACTIONS") != "true":
        return
    if over:  # one annotation; the full list is in the log
        print(f"::error::initial JS over budget {len(over)} time(s); first: {over[0]}", flush=True)
    table = "## Initial client JS per route (enforcing)\n\n| Route | Kind | Files | Raw B | Gzip B | Route-specific gzip B | Limit raw / gzip B |\n"
    table += "| --- | --- | ---: | ---: | ---: | ---: | ---: |\n" + "".join(
        f"| `{r['route']}` | {r['kind']} | {r['files']} | {r['raw']} | {r['gzip']} | {r['specific']} | "
        f"{limits_for(r['route'])[0]} / {limits_for(r['route'])[1]} |\n" for r in rows)
    try:
        with open(os.environ.get("GITHUB_STEP_SUMMARY") or os.devnull, "a", encoding="utf-8") as handle:
            handle.write(table + "\n")
    except OSError as exc:
        print(f"initial JS: WARNING: could not write job summary: {exc}", flush=True)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output-dir", type=Path, default=DEFAULT_OUTPUT_DIR)
    args = parser.parse_args(argv)
    try:
        rows = measure_routes(args.output_dir)
    except InitialJsError as exc:
        print(f"initial JS: FAIL: {exc}", flush=True)
        return 1
    for r in rows:
        print(f"initial JS:   {r['route']:<24} {r['kind']:<6} {r['files']:>3} files {r['raw']:>8} B raw "
              f"{r['gzip']:>7} B gzip ({r['specific']} B gzip route-specific)")
    over, top = overages(rows), rows[0]
    print(f"initial JS: {'FAIL' if over else 'PASS'}: {len(rows)} routes; heaviest {top['route']} {top['raw']} B raw"
          f" / {top['gzip']} B gzip; targets {TARGET_ROUTE_RAW_BYTES} B raw / {TARGET_ROUTE_GZIP_BYTES} B gzip per route, "
          f"{TARGET_ROUTE_SPECIFIC_GZIP_BYTES} B gzip route-specific. "
          f"Enforcing the targets on {len(rows) - len(ROUTE_CEILINGS)} routes and ceilings on {len(ROUTE_CEILINGS)}.", flush=True)
    for violation in over:
        print(f"initial JS:   {violation}", flush=True)
    publish(rows, over)
    return int(bool(over))


if __name__ == "__main__":
    sys.exit(main())
