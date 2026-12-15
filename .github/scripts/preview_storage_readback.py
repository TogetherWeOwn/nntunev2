#!/usr/bin/env python3
"""Print how many objects a preview holds in the shared preview bucket, from a listing of its own pr<N>/ prefix."""

import re
import sys

from nntune_test_site_sweep import PREVIEW_BUCKET, PreviewStorage

BLOCKED = "blocked: no preview storage credential"


def readback(number, storage):
    if storage is None:
        return f"Preview storage readback: {BLOCKED}"
    return f"Preview storage readback: bucket {PREVIEW_BUCKET}, prefix pr{number}/, {storage.count(number)} objects"


if __name__ == "__main__":
    if len(sys.argv) != 2 or not re.fullmatch(r"[1-9][0-9]{0,8}", sys.argv[1]):
        sys.exit("usage: preview_storage_readback.py <pr number>")
    try:
        print(readback(sys.argv[1], PreviewStorage.from_env()))
    except Exception:
        sys.exit("Preview storage readback failed; provider details redacted")
