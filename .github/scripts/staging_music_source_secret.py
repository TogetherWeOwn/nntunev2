"""Add the staging music-source URL and key to the API Worker's secrets file.

`wrangler deploy` takes one `--secrets-file`. The staging API deploy picks
the staging S3 file first, then the trial identity file, then this step's
own file, so both values join whichever file that deploy will upload. Both
are Worker secrets, so neither the runner nor Wrangler prints them, and this
script never does either.
"""

import json
import os
import re
import sys
from pathlib import Path

URL_NAME = "MUSIC_SOURCE_BASE_URL"
KEY_NAME = "MUSIC_SOURCE_API_KEY"
OWNER_NAME = "REQUEST_FULFILMENT_OWNER_ID"
BEARER_NAME = "REQUEST_FULFILMENT_INGEST_BEARER"
CALLBACK_NAME = "MUSIC_SOURCE_CALLBACK"
OWN_FILE = "music-source.json"
EARLIER_FILES = (
    ("PRIVATE_S3_OUTCOME", "private-staging-s3.json"),
    ("TRIAL_IDENTITY_OUTCOME", "trial-identity-runner.json"),
)


def target(environ):
    for outcome, name in EARLIER_FILES:
        if environ.get(outcome) == "success":
            return name, True
    return OWN_FILE, False


LABEL = re.compile(r"[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?")


def is_host_url(url):
    """`https://<dns name>` that the Worker's config also accepts: at least
    two lowercase LDH labels of 1..63 bytes, a letter-first final label, at
    most 253 bytes, and no port, path, IP literal or trailing dot."""
    host = url.removeprefix("https://")
    labels = host.split(".")
    return (
        url.startswith("https://")
        and len(host) <= 253
        and len(labels) >= 2
        and all(LABEL.fullmatch(label) for label in labels)
        and labels[-1][0].isalpha()
    )


def read_settings(environ):
    url = environ.get(URL_NAME, "")
    key = environ.get(KEY_NAME, "")
    if not is_host_url(url):
        raise SystemExit(f"{URL_NAME} is absent or not https://<lowercase host>.")
    if not re.fullmatch(r"[\x21-\x7e]{1,512}", key):
        raise SystemExit(f"{KEY_NAME} is absent or not 1..512 printable ASCII bytes.")
    owner = environ.get(OWNER_NAME, "")
    bearer = environ.get(BEARER_NAME, "")
    if not re.fullmatch(r"[a-zA-Z0-9._-]{1,128}", owner):
        raise SystemExit(f"{OWNER_NAME} is absent or invalid.")
    if not re.fullmatch(r"[\x21-\x7e]{1,512}", bearer):
        raise SystemExit(f"{BEARER_NAME} is absent or invalid.")
    return {URL_NAME: url, KEY_NAME: key, OWNER_NAME: owner, BEARER_NAME: bearer,
            CALLBACK_NAME: environ.get(CALLBACK_NAME) or "{}"}


def main(environ):
    settings = read_settings(environ)
    name, merge = target(environ)
    path = Path(environ["RUNNER_TEMP"]) / name
    os.umask(0o077)
    if not merge:
        with path.open("x", encoding="ascii") as output:
            json.dump(settings, output)
        return
    secrets = json.loads(path.read_text(encoding="ascii"))
    if not isinstance(secrets, dict) or secrets.keys() & settings.keys():
        raise SystemExit(f"{name} is not a fresh secrets object.")
    secrets.update(settings)
    staged = path.with_name(name + ".next")
    try:
        with staged.open("x", encoding="ascii") as output:
            json.dump(secrets, output)
        staged.replace(path)
    finally:
        if staged.exists():
            staged.unlink()


if __name__ == "__main__":
    main(os.environ)
    sys.exit(0)
