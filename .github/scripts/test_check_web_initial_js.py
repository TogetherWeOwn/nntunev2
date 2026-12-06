#!/usr/bin/env python3
"""Unit tests for check_web_initial_js.py. Run: python3 <this file> (needs node and apps/web deps)."""

from __future__ import annotations

import contextlib
import gzip
import io
import json
import os
import re
import sys
import tempfile
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_web_initial_js as mod  # noqa: E402

SHIPPED_CEILINGS = dict(mod.ROUTE_CEILINGS)
mod.ROUTE_CEILINGS = {}  # fixtures are tiny; the ceiling tests patch their own

ROUTES = {"/": [[0], 2], "/home": [[0], 3], "/.well-known/security.txt": None}
NODES = {0: ["n0.js", "rt.js"], 1: ["err.js"], 2: ["n2.js"], 3: ["n3.js", "rt.js"]}
FILES = {"start.js": (100, ["rt.js"]), "rt.js": (1_000, []), "n0.js": (200, ["rt.js"]), "err.js": (40, []),
         "n2.js": (10, []), "n3.js": (300, ["rt.js"]), "player.js": (5_000, ["shared.js"]), "shared.js": (50, []),
         "appearance-init.js": (30, [])}
VITE = {"k/nodes/0.js": {"file": "n0.js", "dynamicImports": ["_p.js", "src/lib/billing/Modal.svelte"]},
        **{f"k/nodes/{i}.js": {"file": f} for i, f in ((1, "err.js"), (2, "n2.js"), (3, "n3.js"))},
        "_p.js": {"file": "player.js", "name": "AppPlayer"},
        "src/lib/billing/Modal.svelte": {"file": "modal.js", "src": "src/lib/billing/Modal.svelte"}}


def _js(size: int, imports: list[str]) -> bytes:
    head = "".join(f'import"./{name}";' for name in imports)
    return b"" if size == 0 else (head + "/*" + "x" * (size - len(head) - 4) + "*/").encode()


def _fixture(routes=ROUTES, nodes=NODES, files=FILES, vite=VITE, entry=("start.js",)) -> Path:
    out = Path(tempfile.mkdtemp())
    server, client = out / "server", out / "client"
    (server / "nodes").mkdir(parents=True)
    (client / ".vite").mkdir(parents=True)
    (server / "package.json").write_text('{"type": "module"}', encoding="utf-8")
    table = [{"id": rid, "page": page and {"layouts": page[0], "errors": [1], "leaf": page[1]}}
             for rid, page in routes.items()]
    manifest = {"client": {"start": "start.js", "app": "start.js", "imports": list(entry)}, "routes": table}
    (server / "manifest.js").write_text(f"export const manifest = {json.dumps(manifest)};\n", encoding="utf-8")
    for index, imports in nodes.items():
        (server / "nodes" / f"{index}.js").write_text(
            f"export const index = {index};\nexport const imports = {json.dumps(imports)};\n", encoding="utf-8")
    for name, (size, imports) in files.items():
        (client / name).write_bytes(_js(size, imports))
    (client / ".vite" / "manifest.json").write_text(json.dumps(vite), encoding="utf-8")
    return out


def _gz(*names: str) -> int:
    return sum(len(gzip.compress(_js(*FILES[n]), compresslevel=9, mtime=0)) for n in names)


def _run(out: Path, env: dict | None = None) -> tuple[int, str]:
    buf = io.StringIO()
    with patch.dict(os.environ, env or {}), contextlib.redirect_stdout(buf):
        if env is None:
            os.environ.pop("GITHUB_ACTIONS", None)
        code = mod.main(["--output-dir", str(out)])
    return code, buf.getvalue()


def _fails(out: Path, needle: str) -> None:
    code, text = _run(out)
    assert code == 1 and text.startswith("initial JS: FAIL:") and "PASS" not in text, text
    assert needle in text, (needle, text)


def test_measures_startup_nodes_page_blocking_and_load_time_imports() -> None:
    rows = {row["route"]: row for row in mod.measure_routes(_fixture())}
    assert set(rows) == {"/", "/home"}, rows  # endpoint-only route skipped
    shared = ("start.js", "rt.js", "n0.js", "err.js", "appearance-init.js")
    assert rows["/"]["kind"] == "public" and rows["/"]["raw"] == 100 + 1_000 + 200 + 40 + 30 + 10, rows
    assert rows["/"]["gzip"] == _gz(*shared, "n2.js") and rows["/"]["specific"] == _gz("n2.js"), rows
    # Only the routes whose load imports the player pay for it and its static imports.
    assert rows["/home"]["raw"] == 1_370 + 300 and rows["/home"]["specific"] == _gz("n3.js"), rows
    with patch.object(mod, "PLAYER_ROUTES", ("/home",)):
        rows = {row["route"]: row for row in mod.measure_routes(_fixture())}
    assert rows["/home"]["raw"] == 1_370 + 300 + 5_000 + 50 and rows["/home"]["specific"] == _gz("n3.js"), rows
    code, text = _run(_fixture())
    assert code == 0 and "initial JS: PASS: 2 routes; heaviest /home" in text, text
    # A static import the page's preload list misses is still counted.
    files = {**FILES, "n3.js": (300, ["rt.js", "dep.js"]), "dep.js": (70, [])}
    rows = {row["route"]: row for row in mod.measure_routes(_fixture(files=files))}
    assert rows["/home"]["raw"] == 1_370 + 300 + 70, rows


def test_overage_fails_and_is_annotated() -> None:
    summary = Path(tempfile.mkdtemp()) / "summary.md"
    with patch.multiple(mod, TARGET_ROUTE_GZIP_BYTES=10, TARGET_ROUTE_SPECIFIC_GZIP_BYTES=10):
        code, text = _run(_fixture(), {"GITHUB_ACTIONS": "true", "GITHUB_STEP_SUMMARY": str(summary)})
    assert code == 1 and "initial JS: FAIL:" in text and "::error::initial JS over budget" in text, text
    assert "/home gzip " in text and "/home specific " in text, text
    assert "| `/home` | app | 6 |" in summary.read_text(encoding="utf-8")


def test_raw_target_and_ceilings_are_enforced_per_route() -> None:
    with patch.object(mod, "TARGET_ROUTE_RAW_BYTES", 1_500):  # "/" is 1,380 B raw, "/home" 1,670 B
        assert "/home raw 1670 B > 1500 B" in "\n".join(mod.overages(mod.measure_routes(_fixture())))
        rows = mod.measure_routes(_fixture())
        for ceilings, needle in (
            ({"/home": (1_700, 60_000)}, None),
            ({"/home": (1_600, 60_000)}, "/home raw 1670 B > 1600 B"),
            ({"/home": (1_700, 60_000), "/": (1_500, 60_000)}, "/ meets the targets"),
            ({"/home": (1_700, 60_000), "/gone": (2_000, 60_000)}, "/gone has a ceiling but no page route"),
            ({"/home": (1_400, 60_000)}, "under the targets"),
        ):
            with patch.object(mod, "ROUTE_CEILINGS", ceilings):
                found = "\n".join(mod.overages(rows))
            assert (needle in found) if needle else not found, (ceilings, found)


def test_shipped_ceilings_are_above_the_targets() -> None:
    for route, (raw, gzip_) in SHIPPED_CEILINGS.items():
        assert raw >= mod.TARGET_ROUTE_RAW_BYTES and gzip_ >= mod.TARGET_ROUTE_GZIP_BYTES, route
        assert (raw, gzip_) != (mod.TARGET_ROUTE_RAW_BYTES, mod.TARGET_ROUTE_GZIP_BYTES), route


def test_missing_or_malformed_manifest_fails_closed() -> None:
    _fails(Path(tempfile.mkdtemp()) / "nope", "build output dir is missing")
    _fails(_fixture(nodes={k: v for k, v in NODES.items() if k != 1}), "cannot read")  # root error node
    out = _fixture()
    (out / "server" / "manifest.js").write_text("export const manifest = {client: {}};", encoding="utf-8")
    _fails(out, "node could not read the build output")
    _fails(_fixture(entry=()), "empty or invalid imports list")
    _fails(_fixture(entry=("rt.js",)), "boot entries")
    _fails(_fixture(routes={"/api": None}), "no page routes")
    _fails(_fixture(routes={"/": [[], 2]}), "invalid nodes")
    out = _fixture()  # a repeated route id must not collapse into one row
    path = out / "server" / "manifest.js"
    path.write_text(path.read_text(encoding="utf-8").replace('"routes": [', '"routes": [{"id": "/home", "page": null}, '), encoding="utf-8")
    _fails(out, "duplicate route id")


def test_missing_nodes_or_chunks_fail_closed() -> None:
    out = _fixture()
    (out / "server" / "nodes" / "3.js").write_text("export const index = 3;\n", encoding="utf-8")
    _fails(out, "empty or invalid imports list")
    _fails(_fixture(files={k: v for k, v in FILES.items() if k != "n3.js"}), "cannot read")
    _fails(_fixture(files={**FILES, "n3.js": (300, ["gone.js"])}), "no such file")
    _fails(_fixture(nodes={**NODES, 3: ["rt.js"]}), "node 3's own chunk")  # list keeps a dep, drops the node
    _fails(_fixture(vite={**VITE, "k/nodes/0.js": {"file": "n0.js", "dynamicImports": []}}), "not exactly one")
    _fails(_fixture(vite={k: v for k, v in VITE.items() if k != "k/nodes/0.js"}), "node 0's own chunk")


def test_unsafe_unparsable_or_empty_chunks_fail_closed() -> None:
    _fails(_fixture(nodes={**NODES, 3: ["n3.js", "../server/manifest.js"]}), "outside the client JS output")
    out = _fixture()
    (out / "client" / "n3.js").unlink()
    (out / "client" / "n3.js").symlink_to(out / "client" / "n2.js")
    _fails(out, "not a regular file")
    out = _fixture(files={**FILES, "n3.js": (300, ["dep.js"])})  # a symlink found only through an import
    (out / "client" / "dep.js").symlink_to(out / "server" / "manifest.js")
    _fails(out, "unsafe chunk dep.js")
    _fails(_fixture(files={**FILES, "err.js": (0, [])}), "initial file is empty: 'err.js'")
    out = _fixture()
    (out / "client" / "n3.js").write_text('import x from "svelte"; import "../../server/manifest.js";', encoding="utf-8")
    _fails(out, "non-relative or escaping static imports")
    out = _fixture()
    (out / "client" / "n3.js").write_text("import {", encoding="utf-8")
    _fails(out, "node could not read the build output")


def test_mirrors_and_targets_are_pinned() -> None:
    web = mod.WEB_DIR / "src"
    shell = (web / "lib" / "shell" / "public-routes.ts").read_text(encoding="utf-8")
    bases = re.search(r"const PUBLIC_BASES = \[([^\]]*)\]", shell)
    assert bases and tuple(re.findall(r"'([^']*)'", bases.group(1))) == mod.PUBLIC_BASES
    layout = (web / "routes" / "+layout.ts").read_text(encoding="utf-8")
    assert [f"src/lib/{m}" for m in re.findall(r"import\('#lib/([^']+)'\)", layout)] == list(mod.LOAD_TIME_IMPORTS)
    gate = re.search(r"const needsPlayer = \(([^)]*)\)", layout)
    assert gate and tuple(re.findall(r"id === '([^']*)'", gate.group(1))) == mod.PLAYER_ROUTES
    html = (web / "app.html").read_text(encoding="utf-8")
    assert tuple(re.findall(r'<script src="/([^"]+)"', html)) == mod.RENDER_BLOCKING
    assert (mod.TARGET_ROUTE_RAW_BYTES, mod.TARGET_ROUTE_GZIP_BYTES, mod.TARGET_ROUTE_SPECIFIC_GZIP_BYTES) == (150_000, 60_000, 40_000)


if __name__ == "__main__":
    cases = [value for name, value in sorted(globals().items()) if name.startswith("test_")]
    for case in cases:
        case()
        print(f"initial-js self-test: {case.__name__} ok")
    print(f"initial-js self-test: {len(cases)}/{len(cases)} passed")
