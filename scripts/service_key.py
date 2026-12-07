#!/usr/bin/env python3
"""Issue, list and revoke a service account's API key through the API.

Authenticates with the owner seed key (`REQUEST_SEED_KEY`), the same machine
credential the seed feeder uses. A freshly issued secret is never printed. It
is written to a 0600 file and, with --worker, piped to `wrangler secret put`
on stdin.

  service_key.py --seed-key-file F list
  service_key.py --seed-key-file F issue --out KEY_FILE \
      [--worker-config wrangler/music.wrangler.toml --worker-env production \
       --worker-secret NNTUNE_API_KEY --cf-env-file CF.env]
  service_key.py --seed-key-file F revoke --user-id U --id CREDENTIAL_ID
"""
import argparse
import json
import os
import subprocess
import sys
import urllib.error
import urllib.request

PATH = "/v1/internal/service-credentials"


def read_env_file(path):
    values = {}
    with open(path, encoding="utf-8") as handle:
        for line in handle:
            line = line.strip()
            if line and not line.startswith("#") and "=" in line:
                name, value = line.split("=", 1)
                values[name.strip()] = value.strip().strip("'\"")
    return values


def call(args, method, path, payload=None):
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
            return response.status, json.load(response)
    except urllib.error.HTTPError as error:
        return error.code, None


def pick_account(args):
    if args.user_id:
        return args.user_id
    status, body = call(args, "GET", PATH)
    if status != 200 or len(body["accounts"]) != 1:
        sys.exit(f"pass --user-id: list answered {status}")
    return body["accounts"][0]["user_id"]


def write_private(path, secret):
    descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(descriptor, "w") as handle:
        handle.write(secret)


def put_worker_secret(args, secret):
    env = dict(os.environ)
    if args.cf_env_file:
        env.update(read_env_file(args.cf_env_file))
    command = ["npx", "--yes", "wrangler", "secret", "put", args.worker_secret,
               "--config", args.worker_config]
    if args.worker_env:
        command += ["--env", args.worker_env]
    done = subprocess.run(command, input=secret.encode(), env=env,
                          stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    if done.returncode != 0:
        tail = done.stderr.decode(errors="replace").replace(secret, "<key>")[-400:]
        sys.exit(f"wrangler secret put failed ({done.returncode}): {tail}")


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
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
        print(status, json.dumps(body, indent=1))
    elif args.command == "revoke":
        status, body = call(args, "POST", PATH + "/revoke",
                            {"user_id": args.user_id, "id": args.id})
        print(status, json.dumps(body))
    else:
        user_id = pick_account(args)
        status, body = call(args, "POST", PATH, {"user_id": user_id, "label": args.label})
        if status != 201:
            sys.exit(f"issue answered {status}")
        secret = body.pop("secret")
        write_private(args.out, secret)
        print(f"issued id={body['id']} prefix={body['key_prefix']} "
              f"scopes={','.join(body['scopes'])} user={user_id} file={args.out}")
        if args.worker_config:
            put_worker_secret(args, secret)
            print(f"{args.worker_secret} set on {args.worker_config} env={args.worker_env}")


if __name__ == "__main__":
    main()
