#!/usr/bin/env python3
"""Prepare and audit pinned worker build tools (GitHub Actions on Linux x86_64 only).

Usage:
  worker_tools.py install [repair|stream]
  worker_tools.py adopt [repair|stream]
  worker_tools.py check-build <worker-build-log> [repair|stream]

Pins live in .github/worker-toolchain.json, the single manifest. The install and
log-check logic prepares the ordinary api, mb and ingest release tools. Transcode
uses the same pins. Repair and Stream share a profile with different pins.

worker-build resolves each tool from a <NAME>_BIN override first, then its
cache, then a download. `check-build` proves every build used the overrides.
`adopt` re-verifies tools that an earlier job of the same run installed and
extracted under RUNNER_TEMP, then exposes them exactly as `install` does.
"""

from __future__ import annotations

import base64
import hashlib
import http.client
import io
import json
import os
import platform
import re
import ssl
import subprocess
import sys
import tarfile
import time
import tomllib
import urllib.request
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = ROOT / ".github/worker-toolchain.json"
LOCKED_WORKERS = ("api", "mb", "ingest")
CREDENTIAL_PREFIXES = ("CLOUDFLARE_", "CF_")
ANSI = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]")
# Full tool names printed by worker-build in "Using custom <name> from <VAR>: <path>".
OVERRIDES = (
    ("WASM_BINDGEN_BIN", "Wasm Bindgen"),
    ("ESBUILD_BIN", "Esbuild"),
    ("WASM_OPT_BIN", "Wasm Opt"),
)


def unique_pin_fields(pairs):
    fields = {}
    for key, value in pairs:
        if key in fields:
            raise ValueError("duplicate tool pin field")
        fields[key] = value
    return fields


def load_pins(path: Path = MANIFEST) -> dict:
    return json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique_pin_fields)


def download(url: str, limit: int) -> bytes:
    source = urlsplit(url)
    if source.scheme != "https":
        raise ValueError("tool downloads must use https")
    github_release = source.netloc == "github.com" and "/releases/download/" in source.path
    request_url = url
    transport_errors = (TimeoutError, ConnectionError, ssl.SSLEOFError, http.client.IncompleteRead)
    for delay in (1, 2, None):
        try:
            with urllib.request.urlopen(request_url, timeout=40) as response:
                data = response.read(limit + 1)
            if len(data) > limit:
                raise ValueError("tool input exceeds size limit")
            return data
        except (URLError, *transport_errors) as error:
            if delay is None:
                raise
            if isinstance(error, HTTPError):
                if error.code == 618 and github_release:
                    # Request a fresh redirect from GitHub after an expired asset URL.
                    query = "&".join(filter(None, (source.query, f"download_retry={time.time_ns()}")))
                    request_url = source._replace(query=query).geturl()
                elif error.code not in (408, 500, 502, 503, 504):
                    raise
                error.close()
            elif isinstance(error, URLError) and not isinstance(error.reason, transport_errors):
                raise
            time.sleep(delay)


def verified(data: bytes, expected: str) -> bytes:
    if hashlib.sha256(data).hexdigest() != expected:
        raise ValueError("tool checksum mismatch")
    return data


def verified_integrity(data: bytes, integrity: str) -> bytes:
    algorithm, _, digest = integrity.partition("-")
    if algorithm != "sha512":
        raise ValueError("unsupported integrity algorithm")
    if base64.b64encode(hashlib.sha512(data).digest()).decode() != digest:
        raise ValueError("tool integrity mismatch")
    return data


def require_actions(env=os.environ, system: str | None = None, machine: str | None = None) -> None:
    system = sys.platform if system is None else system
    machine = platform.machine() if machine is None else machine
    if env.get("GITHUB_ACTIONS") != "true" or not system.startswith("linux") or machine != "x86_64":
        raise RuntimeError("worker tool installation is GitHub Actions Linux x86_64 only")
    for key in env:
        if key.upper().startswith(CREDENTIAL_PREFIXES):
            raise RuntimeError("worker tool installation refuses Cloudflare credentials in the environment")
    for key in ("RUNNER_TEMP", "GITHUB_ENV", "GITHUB_PATH"):
        if not env.get(key):
            raise RuntimeError(f"{key} is required")
    if any(char in env["RUNNER_TEMP"] for char in "\r\n"):
        raise RuntimeError("RUNNER_TEMP must fit on one Actions output line")


def select_profile(pins: dict, profile: str) -> tuple[dict, tuple[str, ...]]:
    if profile == "ordinary":
        return pins, LOCKED_WORKERS
    if profile in ("repair", "stream"):
        return {**pins, **pins["stream-repair-profile"]}, (profile,)
    raise ValueError(f"unknown worker tool profile: {profile}")


def check_locks(pins: dict, root: Path = ROOT, workers: tuple[str, ...] = LOCKED_WORKERS) -> None:
    for worker in workers:
        lock = root / "workers" / worker / "Cargo.lock"
        workspace_lock = not lock.is_file()
        if workspace_lock:
            lock = root / "Cargo.lock"
        packages = tomllib.loads(lock.read_text())["package"]
        if workspace_lock:
            member = next((p for p in packages if p["name"] == f"nntune-{worker}"), {})
            dependencies = member.get("dependencies", ())
        for name, version in (("worker", pins["worker-build"]["version"]),
                              ("wasm-bindgen", pins["wasm-bindgen-cli"]["version"])):
            locked = [p["version"] for p in packages if p["name"] == name]
            if workspace_lock:
                # In a shared lockfile Cargo qualifies ambiguous dependency names.
                locked = [v for v in locked if f"{name} {v}" in dependencies
                          or (len(locked) == 1 and name in dependencies)]
            if set(locked) != {version}:
                raise ValueError(f"{worker} locked library disagrees with {name} tool")


def install_crate(name: str, pin: dict, dl, root: Path, tool_root: Path, run=subprocess.run) -> None:
    version = pin["version"]
    source_dir = root / name
    source_dir.mkdir()
    index = dl(f"https://index.crates.io/{name[:2]}/{name[2:4]}/{name}", 4_000_000)
    entries = [json.loads(line) for line in index.splitlines() if line.strip()]
    entry = next((e for e in entries if e["vers"] == version), None)
    if entry is None or entry["yanked"] or entry["cksum"] != pin["sha256"]:
        raise ValueError("crate index disagrees with selected tool")
    archive = verified(dl(
        f"https://static.crates.io/crates/{name}/{name}-{version}.crate", 20_000_000
    ), pin["sha256"])
    (source_dir / "source.crate").write_bytes(archive)
    source = unpack_crate(archive, source_dir, f"{name}-{version}")
    package = tomllib.loads((source / "Cargo.toml").read_text())["package"]
    if package.get("name") != name or package.get("version") != version:
        raise ValueError("crate manifest disagrees with selected tool")
    if not (source / "Cargo.lock").is_file():
        raise ValueError("selected tool must ship Cargo.lock")
    # Install the verified source, keeping the process cwd outside downloaded files.
    # The shared target dir beside the tool roots lets CI restore compiled
    # locked dependencies; the tool crate itself always rebuilds from source.
    run(["cargo", "install", "--path", str(source), "--locked",
         "--root", str(tool_root), "--target-dir", str(root.parent / "worker-tools-target")],
        cwd=ROOT, check=True)


def unpack_crate(archive: bytes, destination: Path, directory: str) -> Path:
    """Write bounded regular files below the expected crate root; never follow links."""
    seen = set()
    total = 0
    with tarfile.open(fileobj=io.BytesIO(archive)) as bundle:
        for count, member in enumerate(bundle, 1):
            parts = member.name.rstrip("/").split("/")
            if (count > 10_000 or parts[0] != directory
                    or any(part in ("", ".", "..") or "\\" in part for part in parts)
                    or member.name in seen or not (member.isdir() or member.isfile())):
                raise ValueError("unexpected crate archive member")
            seen.add(member.name)
            target = destination.joinpath(*parts)
            if member.isdir():
                target.mkdir(parents=True, exist_ok=True)
                continue
            total += member.size
            if member.size < 0 or member.size > 20_000_000 or total > 100_000_000:
                raise ValueError("crate contents exceed size limit")
            handle = bundle.extractfile(member)
            if handle is None:
                raise ValueError("unexpected crate archive member")
            target.parent.mkdir(parents=True, exist_ok=True)
            with target.open("xb") as output:
                output.write(handle.read())
            target.chmod(0o755 if member.mode & 0o111 else 0o644)
    return destination / directory


def read_member(archive: bytes, member_name: str, limit: int) -> bytes:
    """Return the content of exactly one named regular file; never extract paths."""
    with tarfile.open(fileobj=io.BytesIO(archive)) as bundle:
        member = bundle.getmember(member_name)
        if not member.isfile() or member.size > limit:
            raise ValueError("unexpected archive member")
        handle = bundle.extractfile(member)
        if handle is None:
            raise ValueError("unexpected archive member")
        return handle.read()


def install_wasm_opt(pins: dict, dl, root: Path, tool_root: Path) -> Path:
    binaryen = pins["binaryen"]
    source_dir = root / "binaryen"
    source_dir.mkdir()
    url = ("https://github.com/WebAssembly/binaryen/releases/download/"
           f"{binaryen['version']}/{binaryen['asset']}")
    published = dl(url + ".sha256", 4096).decode().split()
    if published != [binaryen["sha256"], binaryen["asset"]]:
        raise ValueError("published binaryen checksum disagrees with selection")
    archive = verified(dl(url, 200_000_000), binaryen["sha256"])
    (source_dir / "source.tar.gz").write_bytes(archive)
    data = read_member(archive, f"binaryen-{binaryen['version']}/bin/wasm-opt", 200_000_000)
    target = tool_root / "bin/wasm-opt"
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_bytes(data)
    target.chmod(0o755)
    return target


def install_esbuild(pins: dict, dl, root: Path, tool_root: Path) -> Path:
    """Standalone npm linux-x64 tarball: no package manager, scripts or install step."""
    version = pins["runtime"]["esbuild"]
    package = pins["esbuild-npm"]["package"]
    leaf = package.split("/")[-1]
    source_dir = root / "esbuild"
    source_dir.mkdir()
    url = f"https://registry.npmjs.org/{package}/-/{leaf}-{version}.tgz"
    archive = verified_integrity(dl(url, 60_000_000), pins["esbuild-npm"]["integrity"])
    (source_dir / "source.tgz").write_bytes(archive)
    data = read_member(archive, "package/bin/esbuild", 60_000_000)
    target = tool_root / "bin/esbuild"
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_bytes(data)
    target.chmod(0o755)
    return target


def version_matches(output: str, expected: str) -> bool:
    return re.search(rf"(?<![\d.]){re.escape(expected)}(?![\d.])", output) is not None


def install(env=os.environ, dl=download, run=subprocess.run, profile: str = "ordinary") -> None:
    require_actions(env)
    pins, workers = select_profile(load_pins(), profile)
    check_locks(pins, workers=workers)
    root = tool_root_for(env, profile)
    root.mkdir()  # A reused or nonempty root is not admissible.
    tool_root = root / "installed"
    for name in ("worker-build", "wasm-bindgen-cli"):
        install_crate(name, pins[name], dl, root, tool_root, run)
        print(f"verified {name} {pins[name]['version']} crate sha256", flush=True)
    install_wasm_opt(pins, dl, root, tool_root)
    install_esbuild(pins, dl, root, tool_root)
    activate(env, pins, root, run)


def tool_root_for(env, profile: str) -> Path:
    root_name = "worker-tools" if profile == "ordinary" else f"worker-tools-{profile}"
    return Path(env["RUNNER_TEMP"]) / root_name


def activate(env, pins: dict, root: Path, run=subprocess.run) -> None:
    """Verify every installed tool against the pins, then expose it to later steps."""
    tool_root = root / "installed"
    paths = {
        "WASM_BINDGEN_BIN": tool_root / "bin/wasm-bindgen",
        "ESBUILD_BIN": tool_root / "bin/esbuild",
        "WASM_OPT_BIN": tool_root / "bin/wasm-opt",
    }
    expected = {
        "WASM_BINDGEN_BIN": pins["wasm-bindgen-cli"]["version"],
        "ESBUILD_BIN": pins["runtime"]["esbuild"],
        "WASM_OPT_BIN": pins["binaryen"]["version"].removeprefix("version_"),
    }
    for name, path in paths.items():
        if not path.is_absolute() or not os.access(path, os.X_OK):
            raise ValueError(f"{name} is not an absolute executable")
        result = run([str(path), "--version"], check=True, capture_output=True, text=True)
        print(f"{name}: {result.stdout.strip()}", flush=True)
        if not version_matches(result.stdout, expected[name]):
            raise ValueError("tool executable version disagrees with selection")
    worker_build = tool_root / "bin/worker-build"
    if not worker_build.is_absolute() or not os.access(worker_build, os.X_OK):
        raise ValueError("worker-build is not an absolute executable")
    built = run([str(worker_build), "--version"], check=True, capture_output=True, text=True)
    if not version_matches(built.stdout, pins["worker-build"]["version"]):
        raise ValueError("worker-build version disagrees with selection")
    cache = root / "empty-cache"
    cache.mkdir()
    with open(env["GITHUB_ENV"], "a") as output:
        for name, path in paths.items():
            output.write(f"{name}={path}\n")
        output.write(f"XDG_CACHE_HOME={cache}\n")
    with open(env["GITHUB_PATH"], "a") as output:
        output.write(str(tool_root / "bin") + "\n")


def adopt(env=os.environ, run=subprocess.run, profile: str = "ordinary") -> None:
    """Re-verify tools another job of this run installed and extracted here."""
    require_actions(env)
    pins, workers = select_profile(load_pins(), profile)
    check_locks(pins, workers=workers)
    root = tool_root_for(env, profile)
    if not (root / "installed").is_dir():
        raise ValueError("prepared worker tools are missing")
    activate(env, pins, root, run)


def check_build(log_path: str, env=os.environ) -> None:
    cache_home = env.get("XDG_CACHE_HOME")
    if not cache_home:
        raise ValueError("XDG_CACHE_HOME is not set to the prepared cache")
    cache = Path(cache_home) / "worker-build"
    if cache.exists() and any(cache.iterdir()):
        raise ValueError("worker-build downloaded or cached an unverified tool")
    # The styled prefix is "[INFO]"; strip any ANSI colour and CR so a coloured or
    # CRLF-captured log still matches. Paths are printed raw, unquoted.
    text = ANSI.sub("", Path(log_path).read_text(errors="replace")).replace("\r", "")
    text = re.sub(r"^\[custom build\] ", "", text, flags=re.M)
    tool_download = any(f"Downloading {name}@" in text for _, name in OVERRIDES)
    if "falling back to internal" in text or tool_download:
        raise ValueError("worker-build fell back or attempted a tool download")
    for var, full_name in OVERRIDES:
        path = env.get(var)
        if not path or not os.path.isabs(path):
            raise ValueError(f"{var} is not an absolute path")
        line = re.compile(rf"^\[INFO\]: (?:⚙️\. )?Using custom {re.escape(full_name)} from {var}: (.+)$", re.M)
        used = {m.group(1).strip() for m in line.finditer(text)}
        if used != {path}:
            raise ValueError(f"missing or mismatched verified override {var}")
    print("worker-build used all three verified overrides; download cache empty")


def main(argv: list[str]) -> int:
    install_args = argv[1:2] in (["install"], ["adopt"]) and argv[2:] in ([], ["stream"], ["repair"])
    check_args = argv[1:2] == ["check-build"] and (
        len(argv) == 3 or (len(argv) == 4 and argv[3] in ("repair", "stream"))
    )
    repair_profile = argv[2:] == ["repair"] and install_args or (check_args and len(argv) == 4 and argv[3] == "repair")
    if (install_args or check_args) and not repair_profile:
        sys.path.insert(0, str(Path(__file__).resolve().parent))
        from worker_rust_provenance import check_lock_identity, verify_rust_toolchain
        pins = load_pins()
        check_lock_identity(pins)
        verify_rust_toolchain(pins)
    if install_args:
        (install if argv[1] == "install" else adopt)(profile=argv[2] if len(argv) == 3 else "ordinary")
    elif check_args:
        check_build(argv[2])
    else:
        print(__doc__, file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
