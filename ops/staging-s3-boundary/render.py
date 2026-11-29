#!/usr/bin/env python3
"""Render isolated staging policies from access IDs and fixture keys."""

import argparse
from pathlib import Path
import re

BUCKET = "nntunev2-private-fixtures-staging"
UUID = r"[0-9a-f]{12}4[0-9a-f]{3}[89ab][0-9a-f]{15}"
MEDIA = rf"media/{UUID}/{UUID}"
DIGEST = rf"media-digests/{UUID}/{UUID}/{UUID}/00000000"
KEY = re.compile(rf"(?:{MEDIA}|{DIGEST})")
ACCESS = re.compile(r"[A-Za-z0-9]{1,128}")
HERE = Path(__file__).resolve().parent


def render(access_id, keys, *, writer=None, reader=None):
    if not ACCESS.fullmatch(access_id):
        raise ValueError("invalid access key ID")
    if not 1 <= len(keys) <= 2 or len(set(keys)) != len(keys):
        raise ValueError("provide one or two distinct fixture keys")
    if any(len(key) > 128 or not KEY.fullmatch(key) for key in keys):
        raise ValueError("invalid fixture key")
    # These alphabets have no Caddyfile, CEL or regexp metacharacters.
    paths = "|".join(f"/{BUCKET}/{key}" for key in sorted(keys))
    serving = ""
    if writer is not None or reader is not None:
        if (not ACCESS.fullmatch(writer or "") or not ACCESS.fullmatch(reader or "")
                or len({access_id, writer, reader}) != 3):
            raise ValueError("provide distinct cleanup, writer and reader access key IDs")
        serving = (HERE / "serving.Caddyfile.in").read_text()
        serving = (serving.replace("@WRITER@", writer).replace("@READER@", reader)
                   .replace("@MEDIA@", f"/{BUCKET}/{MEDIA}").replace("@DIGEST@", f"/{BUCKET}/{DIGEST}"))
    template = (HERE / "Caddyfile.in").read_text()
    return (template.replace("@PATHS@", paths).replace("@ACCESS@", access_id)
            .replace("@SERVING_ROUTES@", serving))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("access_id")
    parser.add_argument("key", nargs="+")
    parser.add_argument("--writer")
    parser.add_argument("--reader")
    args = parser.parse_args()
    try:
        print(render(args.access_id, args.key, writer=args.writer, reader=args.reader), end="")
    except ValueError as error:
        parser.error(str(error))
