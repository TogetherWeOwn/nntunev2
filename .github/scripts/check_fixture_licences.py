#!/usr/bin/env python3
"""Fixture licence guard: all dev/test audio is CC0 (or reviewed-equal)."""

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

ALLOWED_LICENSES = {"CC0-1.0"}

AUDIO_EXTENSIONS = {
    ".aac",
    ".aif",
    ".aiff",
    ".alac",
    ".ape",
    ".flac",
    ".m4a",
    ".mp3",
    ".nzb",
    ".oga",
    ".ogg",
    ".opus",
    ".wav",
    ".wma",
}

CODE_EXTENSIONS = {".rs", ".ts", ".js", ".mjs", ".py", ".toml", ".yml", ".yaml"}

KEY_SCAN_EXCLUSIONS = {
    ".github/scripts/check_fixture_licences.py",
    ".github/scripts/test_check_fixture_licences.py",
}

SHA256_RE = re.compile(r"^[0-9a-f]{64}$")
AUDIO_KEY_RE = re.compile(
    r"fixtures/cc0/[A-Za-z0-9._\-/ ()]+\.(?:"
    + "|".join(
        sorted((ext[1:] for ext in AUDIO_EXTENSIONS), key=lambda e: (-len(e), e))
    )
    + r")(?![A-Za-z0-9])",
    re.IGNORECASE,
)
MANIFEST_RE = re.compile(r"^fixtures/(?:.+/)?manifest\.json$")


def _is_positive_int(value) -> bool:
    return isinstance(value, int) and not isinstance(value, bool) and value > 0


def _is_safe_track_file(file) -> bool:
    if not isinstance(file, str) or not file or "\\" in file:
        return False
    if file.startswith("/"):
        return False
    return all(part not in ("", ".", "..") for part in file.split("/"))


def _unique_object(pairs):
    result = dict(pairs)
    if len(pairs) != len(result):
        raise ValueError("duplicate manifest member")
    return result


def check_manifest(path: str, text: str) -> tuple[list[tuple[int, str]], set[str]]:
    violations: list[tuple[int, str]] = []
    try:
        data = json.loads(text, object_pairs_hook=_unique_object)
    except (ValueError, RecursionError):
        return [(1, "manifest-shape")], set()
    if not isinstance(data, dict):
        return [(1, "manifest-shape")], set()

    licence = data.get("license")
    if not isinstance(licence, str) or licence not in ALLOWED_LICENSES:
        violations.append((1, "manifest-licence"))
    for field in ("license_url", "source"):
        value = data.get(field)
        if not isinstance(value, str) or not value.strip():
            violations.append((1, "manifest-licence"))

    tracks = data.get("tracks")
    if not isinstance(tracks, list) or not tracks:
        violations.append((1, "manifest-shape"))
        return violations, set()

    prefix = path.rsplit("/", 1)[0]
    keys: set[str] = set()
    for track in tracks:
        if not isinstance(track, dict):
            violations.append((1, "manifest-shape"))
            continue
        file = track.get("file")
        ok = (
            _is_safe_track_file(file)
            and _is_positive_int(track.get("bytes"))
            and isinstance(track.get("sha256"), str)
            and bool(SHA256_RE.fullmatch(track["sha256"]))
            and f"{prefix}/{file}" not in keys
        )
        if not ok:
            violations.append((1, "manifest-shape"))
            continue
        keys.add(f"{prefix}/{file}")
    return violations, (set() if violations else keys)


def check_tracked_files(
    tracked: list[str], read_text
) -> list[tuple[str, int, str]]:
    violations: list[tuple[str, int, str]] = []

    listed_keys: set[str] = set()
    for path in tracked:
        if MANIFEST_RE.match(path):
            found, keys = check_manifest(path, read_text(path))
            violations.extend((path, line, rule) for line, rule in found)
            listed_keys |= keys

    for path in tracked:
        suffix = Path(path).suffix.lower()
        if suffix in AUDIO_EXTENSIONS and (
            suffix == ".nzb" or path not in listed_keys
        ):
            violations.append((path, 1, "tracked-audio-unlisted"))

    for path in tracked:
        if Path(path).suffix.lower() not in CODE_EXTENSIONS:
            continue
        if path in KEY_SCAN_EXCLUSIONS:
            continue
        for lineno, line in enumerate(read_text(path).splitlines(), start=1):
            for match in AUDIO_KEY_RE.finditer(line):
                if match.group(0) not in listed_keys:
                    violations.append((path, lineno, "audio-key-unlisted"))

    return sorted(set(violations))


def git_tracked(root: Path) -> list[str]:
    result = subprocess.run(
        ["git", "-C", str(root), "ls-files", "-z"],
        capture_output=True,
        check=True,
    )
    return [
        name
        for name in result.stdout.decode("utf-8", "surrogateescape").split("\0")
        if name
    ]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", help="repo root (default: this script's repo)")
    args = parser.parse_args(argv)
    root = (
        Path(args.root).resolve()
        if args.root
        else Path(__file__).resolve().parents[2]
    )

    def read_text(path: str) -> str:
        return (root / path).read_bytes().decode("utf-8", "replace")

    try:
        tracked = git_tracked(root)
        violations = check_tracked_files(tracked, read_text)
    except (OSError, subprocess.CalledProcessError) as exc:
        print(f"check_fixture_licences: scan failed: {exc}", file=sys.stderr)
        return 1

    for path, line, rule in violations:
        print(f"{path}:{line}: {rule}")
    if violations:
        print(
            f"check_fixture_licences: {len(violations)} violation(s); "
            "see docs/fixture-audio-licences.md",
            file=sys.stderr,
        )
        return 1
    print("check_fixture_licences: ok")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
