"""Apply the live projector's row changes over an immutable packed snapshot."""

from typing import BinaryIO

from live_projection import Projection
from refresh import TABLES, TableLayout, emit

STATE = "mb_pruned.mb_cc0_refresh_state"
# Packed tracks expose NULL titles. Only untitled stores can publish to this layout.
COMPACT_TABLES: dict[str, TableLayout] = {
    **TABLES, "track": ("release_mbid recording_mbid medium_no track_no", (0, 2, 3), ()),
}

# Project only keys touched by this packet. The packed views expand all pages
# and are for full snapshot comparison; none belongs on the hourly write path.
CURRENT = {
    "artist": "SELECT r.* FROM mb_pruned.mb_artist_lookup(ARRAY(SELECT mbid FROM wanted)) r",
    "release_group": """SELECT r.* FROM wanted w
                        CROSS JOIN LATERAL mb_pruned.mb_release_group_lookup(w.mbid) r""",
    "release": "SELECT r.* FROM mb_pruned.mb_release_lookup(ARRAY(SELECT mbid FROM wanted)) r",
    "recording": "SELECT r.* FROM mb_pruned.mb_recording_lookup(ARRAY(SELECT mbid FROM wanted)) r",
    "track": """SELECT w.release_mbid, r.* FROM (SELECT DISTINCT release_mbid FROM wanted) w
                CROSS JOIN LATERAL mb_pruned.mb_tracks_for_release(w.release_mbid) r""",
    "url": """SELECT w.mbid, r.url FROM wanted w
              CROSS JOIN LATERAL mb_pruned.mb_url_lookup(w.mbid) AS r(url) WHERE r.url IS NOT NULL""",
    "artist_url": """SELECT w.artist_mbid, r.* FROM (SELECT DISTINCT artist_mbid FROM wanted) w
                     CROSS JOIN LATERAL mb_pruned.mb_artist_urls(w.artist_mbid) r""",
    "recording_url": """SELECT w.recording_mbid, r.* FROM (SELECT DISTINCT recording_mbid FROM wanted) w
                        CROSS JOIN LATERAL mb_pruned.mb_recording_urls(w.recording_mbid) r""",
    "recording_music_video": """SELECT w.recording_a_mbid, w.recording_b_mbid FROM wanted w
                                WHERE w.recording_b_mbid = ANY(ARRAY(
                                    SELECT mb_pruned.mb_music_video_relatives(w.recording_a_mbid)))""",
    "recording_isrc": """SELECT w.recording_mbid, r.isrc FROM (SELECT DISTINCT recording_mbid FROM wanted) w
                        CROSS JOIN LATERAL mb_pruned.mb_recording_isrcs(w.recording_mbid) AS r(isrc)""",
}


def packed(rows: Projection) -> Projection:
    """The projected rows that the packed snapshot holds. It has no audio-only links and no URL without a link.

    The projector returns every link of each URL in scope, so a URL whose first link appears or whose last link goes
    is an added or removed row here, even when the URL itself did not change."""
    links = {key: row for key, row in rows["recording_url"].items() if row.endswith(b"\ttrue\n")}
    linked = {key[1] for key in (*rows["artist_url"], *links)}
    return {**rows, "recording_url": links,
            "url": {key: row for key, row in rows["url"].items() if key[0] in linked},
            "track": {key: row.rpartition(b"\t")[0] + b"\n" for key, row in rows["track"].items()}}


def write_compact_changes(sql: BinaryIO):
    for table, (names, indices, _) in COMPACT_TABLES.items():
        columns = names.split()
        key_columns = [columns[i] for i in indices]
        key = ",".join(key_columns)
        values = ",".join(columns)
        qualified = ",".join(f"r.{c}" for c in columns)
        # Compare removals and replacements against the previous checkpoint.
        # Also refuse an already present key that the source says is new.
        emit(sql, "DO $$ BEGIN", "IF EXISTS (",
             f"WITH wanted AS (SELECT {key} FROM old_{table} UNION SELECT {key} FROM new_{table}),",
             f"current_rows AS ({CURRENT[table]}),",
             f"existing AS (SELECT {qualified} FROM current_rows r JOIN wanted USING ({key})),",
             f"unexpected AS (SELECT {values} FROM existing EXCEPT ALL SELECT {values} FROM old_{table}),",
             f"missing AS (SELECT {values} FROM old_{table} EXCEPT ALL SELECT {values} FROM existing)",
             "SELECT FROM unexpected UNION ALL SELECT FROM missing",
             ") THEN RAISE EXCEPTION 'compact mirror differs from the previous checkpoint'; END IF; END $$;")
    for table, (names, indices, _) in COMPACT_TABLES.items():
        columns = names.split()
        key = ",".join(columns[i] for i in indices)
        values = ",".join(columns)
        using_columns = ",".join(f"changes.{name}" for name in columns)
        updates = ",".join(f"{name}=EXCLUDED.{name}" for i, name in enumerate(columns) if i not in indices)
        extra_column, extra_value, extra_join = "", "", ""
        if table == "recording":
            extra_column = ",base_title"
            extra_value = ",base.title"
            extra_join = "LEFT JOIN LATERAL mb_pruned.base_recording_lookup(ARRAY[changes.mbid]) base ON true"
        elif table == "release":
            # Release disambiguation comes from the dump loader, outside the replay projection.
            extra_column = ",disambiguation"
            extra_value = ",live.disambiguation"
            updates += ",disambiguation=EXCLUDED.disambiguation"
            extra_join = "LEFT JOIN LATERAL mb_pruned.mb_release_lookup(ARRAY[changes.mbid]) live ON true"
        emit(sql, f"INSERT INTO mb_pruned.delta_{table} ({values},deleted{extra_column})",
             f"SELECT {using_columns},changes.deleted{extra_value} FROM (",
             f"SELECT {values},false AS deleted FROM new_{table}",
             f"UNION ALL SELECT {values},true FROM old_{table} old",
             f"WHERE NOT EXISTS (SELECT FROM new_{table} new WHERE ({','.join('new.' + c for c in key.split(','))})",
             f"IS NOT DISTINCT FROM ({','.join('old.' + c for c in key.split(','))}))",
             f") changes {extra_join} WHERE true ON CONFLICT ({key}) DO UPDATE SET deleted=EXCLUDED.deleted"
             f"{',' + updates if updates else ''};")
