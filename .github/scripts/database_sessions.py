"""Count who holds the sessions of the database cluster that production and previews share."""

import json

PREVIEW = "usename LIKE 'ts-nntunev2-%-runtime'"
PREVIEW_ADMIN = "ts_nntunev2_admin"


def census(query):
    """One log line of counts, readable by any login. Site names are public; no other role is named."""
    row = json.loads(query(f"""
        WITH sessions AS (SELECT usename FROM pg_stat_activity WHERE datname IS NOT NULL AND usename IS NOT NULL)
        SELECT json_build_object(
            'max', current_setting('max_connections')::int,
            'reserved', current_setting('superuser_reserved_connections')::int
                + current_setting('reserved_connections')::int,
            'limit', (SELECT rolconnlimit FROM pg_roles WHERE rolname = '{PREVIEW_ADMIN}'),
            'admin', (SELECT count(*) FROM sessions WHERE usename = '{PREVIEW_ADMIN}'),
            'other', (SELECT count(*) FROM sessions WHERE usename <> '{PREVIEW_ADMIN}' AND NOT {PREVIEW}),
            'previews', (SELECT coalesce(json_object_agg(usename, held), '{{}}') FROM
                (SELECT usename, count(*) AS held FROM sessions WHERE {PREVIEW} GROUP BY usename) AS by_site));
    """))
    previews = " ".join(f"{name.removesuffix('-runtime')}={held}" for name, held in sorted(row["previews"].items()))
    total = row["admin"] + row["other"] + sum(row["previews"].values())
    return (f"{total} of {row['max']} ({row['reserved']} reserved): previews [{previews}], "
            f"preview admin {row['admin']} (limit {row['limit']}), other {row['other']}")
