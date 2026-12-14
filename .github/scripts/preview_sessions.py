#!/usr/bin/env python3
"""Count and give back database sessions on the cluster previews share with production.

A preview's Hyperdrive holds up to 5 sessions, Cloudflare's lowest setting, until they have been idle
for 10 minutes, so a few finished previews can fill the cluster. Closing an idle one removes nothing:
Hyperdrive dials again on the next request.

Usage: preview_sessions.py SITE
"""

import json
import sys

from apply_migration import ApplyError
from nntune_test_site_sweep import DATABASE, connect

PREVIEW = "usename LIKE 'ts-nntunev2-%-runtime'"
# A walk running against another preview keeps its sessions busier than this.
OTHERS_IDLE_SECONDS = 60


def census(databases):
    """One log line of counts. Site names are public; no other role is named."""
    row = json.loads(databases.query(f"""
        WITH sessions AS (SELECT usename FROM pg_stat_activity WHERE datname IS NOT NULL AND usename IS NOT NULL)
        SELECT json_build_object(
            'max', current_setting('max_connections')::int,
            'reserved', current_setting('superuser_reserved_connections')::int
                + current_setting('reserved_connections')::int,
            'limit', (SELECT rolconnlimit FROM pg_roles WHERE rolname = current_user),
            'admin', (SELECT count(*) FROM sessions WHERE usename = current_user),
            'other', (SELECT count(*) FROM sessions WHERE usename <> current_user AND NOT {PREVIEW}),
            'previews', (SELECT coalesce(json_object_agg(usename, held), '{{}}') FROM
                (SELECT usename, count(*) AS held FROM sessions WHERE {PREVIEW} GROUP BY usename) AS by_site));
    """))
    previews = " ".join(f"{name.removesuffix('-runtime')}={held}" for name, held in sorted(row["previews"].items()))
    total = row["admin"] + row["other"] + sum(row["previews"].values())
    return (f"{total} of {row['max']} ({row['reserved']} reserved): previews [{previews}], "
            f"preview admin {row['admin']} (limit {row['limit']}), other {row['other']}")


def release(databases, site=None):
    """Close one site's idle sessions, or every preview's that have been idle a while."""
    if site is None:
        which = f"{PREVIEW} AND state_change < now() - interval '{OTHERS_IDLE_SECONDS} seconds'"
    elif DATABASE.fullmatch(f"{site}-db"):
        which = f"usename = '{site}-runtime'"
    else:
        raise ValueError("unsafe test-site identity")
    # pg_has_role keeps this to logins this role may signal, so one stray role cannot fail the statement.
    return int(databases.query(f"""
        SELECT count(*) FILTER (WHERE pg_terminate_backend(pid, 2000)) FROM pg_stat_activity
        WHERE {which} AND state = 'idle' AND pg_has_role(usesysid, 'USAGE');
    """))


def make_room(databases, site=None):
    """Best effort: a preview deploy must not fail because this could not run."""
    try:
        before = census(databases)
        freed = (release(databases, site) if site else 0) + release(databases)
        print(f"Database sessions before: {before}")
        print(f"Database sessions after closing {freed} idle preview sessions: {census(databases)}")
    except (ApplyError, ValueError) as exc:
        print(f"::warning::idle preview sessions not closed [{getattr(exc, 'reason', None) or type(exc).__name__}]")


if __name__ == "__main__":
    try:
        _, name = sys.argv
        make_room(connect(), name)
    except ApplyError as exc:
        sys.exit(f"idle preview sessions not closed [{exc.reason or 'ApplyError'}]")
    except (KeyError, ValueError):
        sys.exit("idle preview sessions not closed; provider details redacted")
