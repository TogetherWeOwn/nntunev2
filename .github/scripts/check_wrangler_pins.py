#!/usr/bin/env python3
"""Require every Wrangler version pin to match .github/worker-toolchain.json.

A Dependabot bump of one pin used to surface only in the worker release
builds ("wrangler must be ..."). This offline check names each stale pin.
"""
import json
from pathlib import Path
import re
import sys

PINS = {
    "apps/web/package.json": r'^\s*"wrangler": "([^"]+)"',
    "workers/api/tests/worker_routing_postgres_smoke.py": r'^WRANGLER_VERSION = "([^"]+)"',
    "e2e/tests/deploy-production.spec.ts": r"'WRANGLER_VERSION: ([^']+)'",
}
WORKFLOW_PINS = r"""(?:WRANGLER_VERSION: |wranglerVersion: |wrangler@)['"]?(\d[\w.+-]*)"""


def stale_pins(root: Path) -> list[str]:
    toolchain = json.loads((root / ".github/worker-toolchain.json").read_text())
    want = toolchain["runtime"]["wrangler"]
    found = []
    for path, pattern in PINS.items():
        pins = re.findall(pattern, (root / path).read_text(), re.M)
        found += [(path, pin) for pin in pins] or [(path, "missing")]
    for workflow in sorted((root / ".github/workflows").glob("*.y*ml")):
        text = workflow.read_text()
        found += [(workflow.relative_to(root).as_posix(), pin) for pin in re.findall(WORKFLOW_PINS, text)]
    return [f"{path}: wrangler {pin}, want {want}" for path, pin in found if pin != want]


def main(argv=None) -> int:
    root = Path((argv or sys.argv[1:] or ["."])[0])
    stale = stale_pins(root)
    for line in stale:
        print(f"check_wrangler_pins: {line}", file=sys.stderr)
    return 1 if stale else 0


if __name__ == "__main__":
    sys.exit(main())
