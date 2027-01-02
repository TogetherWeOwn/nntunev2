"""Count who holds the sessions of the database cluster that production and previews share."""

from collections.abc import Callable
from dataclasses import dataclass

from json_boundary import (
    decode_json,
    expect_object,
    object_keys,
    require_int,
    require_nullable_int,
    require_object,
)

PREVIEW = "usename LIKE 'ts-nntunev2-%-runtime'"
PREVIEW_ADMIN = "ts_nntunev2_admin"


@dataclass(frozen=True)
class SessionCounts:
    max_connections: int
    reserved: int
    limit: int | None
    admin: int
    other: int
    previews: tuple[tuple[str, int], ...]


def parse_session_counts(raw: str) -> SessionCounts:
    row = expect_object(decode_json(raw), label="session census")
    raw_previews = require_object(row, "previews", label="session census")
    previews = tuple(
        (name, require_int(raw_previews, name, label="session census.previews", low=0))
        for name in sorted(object_keys(raw_previews))
    )
    return SessionCounts(
        max_connections=require_int(row, "max", label="session census", low=0),
        reserved=require_int(row, "reserved", label="session census", low=0),
        limit=require_nullable_int(row, "limit", label="session census"),
        admin=require_int(row, "admin", label="session census", low=0),
        other=require_int(row, "other", label="session census", low=0),
        previews=previews,
    )


def format_session_counts(counts: SessionCounts) -> str:
    previews = " ".join(f"{name.removesuffix('-runtime')}={held}" for name, held in counts.previews)
    total = counts.admin + counts.other + sum(held for _, held in counts.previews)
    return (
        f"{total} of {counts.max_connections} ({counts.reserved} reserved): "
        f"previews [{previews}], preview admin {counts.admin} (limit {counts.limit}), other {counts.other}"
    )


def census(query: Callable[[str], str]) -> str:
    """One log line of counts, readable by any login. Site names are public; no other role is named."""
    raw = query(f"""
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
    """)
    return format_session_counts(parse_session_counts(raw))
