"""Bind a complete web snapshot to the live Worker's version annotation."""
import hashlib
import json
from pathlib import Path
import re
import sys


def require(condition):
    if not condition:
        raise SystemExit("Missing, corrupt or untrusted web asset snapshot")


def digest(path):
    require(path.is_file() and path.stat().st_size > 0)
    return hashlib.sha256(path.read_bytes()).hexdigest()


def inventory(root):
    require(root.is_dir() and not root.is_symlink())
    files = {}
    for path in sorted(root.rglob("*")):
        require(not path.is_symlink())
        if path.is_dir() or path == root / "checksums.json":
            continue
        name = path.relative_to(root).as_posix()
        require(name.startswith("_app/immutable/") or
                re.fullmatch(r"player-engine/(engine\.[\w.-]+|current\.json|manifest\.json)", name))
        files[name] = digest(path)
    require(any(name.startswith("_app/immutable/") for name in files))
    for name in ("current.json", "manifest.json"):
        engine = json.loads((root / "player-engine" / name).read_bytes())
        for field, checksum, pattern in (("wasm", "sha256", r"engine\.[a-f0-9]+\.wasm"),
                                         ("worklet", "workletSha256", r"engine\.worklet\.[a-f0-9]+\.js")):
            require(re.fullmatch(pattern, engine[field]))
            require(files.get("player-engine/" + engine[field]) == engine[checksum])
    return files


if __name__ == "__main__":
    command, folder, *args = sys.argv[1:]
    root = Path(folder)
    manifest = root / "checksums.json"
    if command == "create":
        files = inventory(root)
        for name in ("current.json", "manifest.json"):
            path = "player-engine/" + name
            require(files[path] == digest(Path(__file__).resolve().parents[2] / "apps/web/static" / path))
        with manifest.open("x") as output:
            json.dump(files, output, sort_keys=True)
        print(digest(manifest))
    elif command == "verify":
        expected, = args
        require(not manifest.is_symlink() and digest(manifest) == expected)
        require(inventory(root) == json.loads(manifest.read_bytes()))
    else:
        raise SystemExit("Expected create or verify")
