"""Add the staging music-source key to the API Worker's secrets file.

`wrangler deploy` takes one `--secrets-file`. The staging API deploy picks
the staging S3 file first, then the trial identity file, then this step's
own file, so the key joins whichever file that deploy will upload. It never
prints the key.
"""

import json
import os
import re
import sys
from pathlib import Path

NAME = "MUSIC_SOURCE_API_KEY"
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


def main(environ):
    key = environ.get(NAME, "")
    if not re.fullmatch(r"[\x21-\x7e]{1,512}", key):
        raise SystemExit(f"{NAME} is absent or not 1..512 printable ASCII bytes.")
    name, merge = target(environ)
    path = Path(environ["RUNNER_TEMP"]) / name
    os.umask(0o077)
    if not merge:
        with path.open("x", encoding="ascii") as output:
            json.dump({NAME: key}, output)
        return
    secrets = json.loads(path.read_text(encoding="ascii"))
    if not isinstance(secrets, dict) or NAME in secrets:
        raise SystemExit(f"{name} is not a fresh secrets object.")
    secrets[NAME] = key
    staged = path.with_name(name + ".next")
    with staged.open("x", encoding="ascii") as output:
        json.dump(secrets, output)
    staged.replace(path)


if __name__ == "__main__":
    main(os.environ)
    sys.exit(0)
