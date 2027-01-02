#!/usr/bin/env python3
"""Issue, list and revoke a service account's API key through the API."""
import argparse
from dataclasses import dataclass
import json
import os
from pathlib import Path
import subprocess
import sys
import urllib.error
import urllib.request

_SCRIPTS_DIR = str(Path(__file__).resolve().parents[1] / ".github" / "scripts")
if _SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, _SCRIPTS_DIR)

from json_boundary import (
    decode_json,
    dump_json,
    expect_object,
    require_list,
    require_str,
)

PATH = "/v1/internal/service-credentials"


@dataclass(frozen=True)
class AccountRef:
    user_id: str


@dataclass(frozen=True)
class IssuedKey:
    id: str
    key_prefix: str
    scopes: tuple[str, ...]
    secret: str


def parse_accounts(payload: object) -> tuple[AccountRef, ...]:
    body = expect_object(payload, label="service accounts response")
    entries = require_list(body, "accounts", label="service accounts response")
    accounts: list[AccountRef] = []
    for entry in entries:
        obj = expect_object(entry, label="service account")
        accounts.append(
            AccountRef(user_id=require_str(obj, "user_id", label="service account", non_empty=True))
        )
    return tuple(accounts)


def parse_issued_key(payload: object) -> IssuedKey:
    body = expect_object(payload, label="issued service key response")
    raw_scopes = require_list(body, "scopes", label="issued service key response")
    scopes: list[str] = []
    for item in raw_scopes:
        if not isinstance(item, str) or not item:
            raise ValueError("issued service key response.scopes entries must be non-empty strings")
        scopes.append(item)
    return IssuedKey(
        id=require_str(body, "id", label="issued service key response", non_empty=True),
        key_prefix=require_str(body, "key_prefix", label="issued service key response", non_empty=True),
        scopes=tuple(scopes),
        secret=require_str(body, "secret", label="issued service key response", non_empty=True),
    )


def read_env_file(path: str) -> dict[str, str]:
    values: dict[str, str] = {}
    with open(path, encoding="utf-8") as handle:
        for line in handle:
            line = line.strip()
            if line and not line.startswith("#") and "=" in line:
                name, value = line.split("=", 1)
                values[name.strip()] = value.strip().strip("'\"")
    return values


def call(
    args: argparse.Namespace,
    method: str,
    path: str,
    payload: dict[str, object] | None = None,
) -> tuple[int, object]:
    request = urllib.request.Request(
        args.api.rstrip("/") + path,
        method=method,
        data=None if payload is None else json.dumps(payload).encode(),
        headers={
            "Authorization": f"Bearer {args.seed_key}",
            "Content-Type": "application/json",
            "User-Agent": "nntune-ops",
        },
    )
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            return response.status, decode_json(response.read())
    except urllib.error.HTTPError as error:
        return error.code, None


def pick_account(args: argparse.Namespace) -> str:
    if args.user_id:
        return str(args.user_id)
    status, body = call(args, "GET", PATH)
    if status != 200:
        sys.exit(f"pass --user-id: list answered {status}")
    accounts = parse_accounts(body)
    if len(accounts) != 1:
        sys.exit(f"pass --user-id: list returned {len(accounts)} accounts")
    return accounts[0].user_id


def write_private(path: str, secret: str) -> None:
    descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(descriptor, "w") as handle:
        handle.write(secret)


def put_worker_secret(args: argparse.Namespace, secret: str) -> None:
    env = dict(os.environ)
    if args.cf_env_file:
        env.update(read_env_file(args.cf_env_file))
    command: list[str] = [
        "npx", "--yes", "wrangler", "secret", "put", str(args.worker_secret),
        "--config", str(args.worker_config),
    ]
    if args.worker_env:
        command += ["--env", str(args.worker_env)]
    done = subprocess.run(
        command,
        input=secret.encode(),
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        check=False,
    )
    if done.returncode != 0:
        tail = done.stderr.decode(errors="replace").replace(secret, "<key>")[-400:]
        sys.exit(f"wrangler secret put failed ({done.returncode}): {tail}")


def main() -> None:
    parser = argparse.ArgumentParser(description=(__doc__ or "").split("\n")[0])
    parser.add_argument("--api", default="https://nntune.com")
    parser.add_argument("--seed-key-file", required=True)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("list")
    issue = commands.add_parser("issue")
    issue.add_argument("--user-id")
    issue.add_argument("--label", default="music bot")
    issue.add_argument("--out", required=True)
    issue.add_argument("--worker-config")
    issue.add_argument("--worker-env")
    issue.add_argument("--worker-secret", default="NNTUNE_API_KEY")
    issue.add_argument("--cf-env-file")
    revoke = commands.add_parser("revoke")
    revoke.add_argument("--user-id", required=True)
    revoke.add_argument("--id", required=True)
    args = parser.parse_args()
    values = read_env_file(args.seed_key_file)
    args.seed_key = values.get("NNTUNE_SEED_KEY") or values.get("REQUEST_SEED_KEY")
    if not args.seed_key:
        sys.exit("seed key file has no NNTUNE_SEED_KEY or REQUEST_SEED_KEY")

    if args.command == "list":
        status, body = call(args, "GET", PATH)
        print(status, dump_json(body, indent=1))
    elif args.command == "revoke":
        status, body = call(
            args,
            "POST",
            PATH + "/revoke",
            {"user_id": args.user_id, "id": args.id},
        )
        print(status, dump_json(body))
    else:
        user_id = pick_account(args)
        status, body = call(args, "POST", PATH, {"user_id": user_id, "label": args.label})
        if status != 201:
            sys.exit(f"issue answered {status}")
        issued = parse_issued_key(body)
        write_private(args.out, issued.secret)
        print(
            f"issued id={issued.id} prefix={issued.key_prefix} "
            f"scopes={','.join(issued.scopes)} user={user_id} file={args.out}"
        )
        if args.worker_config:
            put_worker_secret(args, issued.secret)
            print(f"{args.worker_secret} set on {args.worker_config} env={args.worker_env}")


if __name__ == "__main__":
    main()
