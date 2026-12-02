"""Recompute the ten Rank 157 projections for the source owners a packet touches."""

from etl import (
    ARTIST_URL_FREE_STREAMING_GID, ARTIST_URL_STREAMING_GID, ARTIST_URL_YOUTUBE_GID,
    ARTIST_URL_YOUTUBE_MUSIC_GID, COPY_ENCODE, MUSIC_VIDEO_LINK_GID, NULL,
    RECORDING_URL_FREE_STREAMING_GID, VIDEO_ATTR_GID,
)
from refresh import RefreshError, TABLES, normalized_row

LINKS = (
    ARTIST_URL_FREE_STREAMING_GID, ARTIST_URL_STREAMING_GID, ARTIST_URL_YOUTUBE_GID,
    ARTIST_URL_YOUTUBE_MUSIC_GID, RECORDING_URL_FREE_STREAMING_GID, MUSIC_VIDEO_LINK_GID,
)
LINK_GIDS = ",".join(f"'{gid}'" for gid in LINKS)
PROJECTION_BYTES = 64 << 20


def dirty(table):
    return f"(SELECT id FROM dirty WHERE kind='{table}')"


def scoped(table):
    return f"(SELECT id FROM scope WHERE kind='{table}')"


def scopes(db):
    db.execute("DELETE FROM scope")

    def mark(kind, *queries):
        for query in queries:
            db.execute(f"INSERT OR IGNORE INTO scope SELECT '{kind}', id FROM ({query})")

    mark("artist", f"SELECT id FROM {dirty('artist')}",
         f"SELECT id FROM artist WHERE type IN {dirty('artist_type')} OR area IN {dirty('iso_3166_1')}")
    credits = (f"(SELECT id FROM {dirty('artist_credit_name')} UNION "
               f"SELECT artist_credit FROM artist_credit_name WHERE artist IN {dirty('artist_dependants')})")
    groups_with_changed_type = f"SELECT id FROM release_group WHERE type IN {dirty('release_group_primary_type')}"
    mark("release_group", f"SELECT id FROM {dirty('release_group')}",
         f"SELECT id FROM release_group WHERE artist_credit IN {credits}", groups_with_changed_type)
    groups_for_release = f"(SELECT id FROM {dirty('release_group_dependants')} UNION {groups_with_changed_type})"
    mark("release", f"SELECT id FROM {dirty('release')}",
         f"SELECT id FROM {dirty('release_country')}", f"SELECT id FROM {dirty('release_unknown_country')}",
         f"SELECT id FROM release WHERE artist_credit IN {credits} OR release_group IN {groups_for_release}")
    mediums = (f"(SELECT id FROM {dirty('medium')} UNION "
               f"SELECT id FROM medium WHERE release IN {dirty('release_dependants')})")
    mark("track", f"SELECT id FROM {dirty('track')}",
         f"SELECT id FROM track WHERE medium IN {mediums} OR recording IN {dirty('recording_dependants')}")
    mark("recording", f"SELECT id FROM {dirty('recording')}",
         f"SELECT recording AS id FROM track WHERE id IN {scoped('track')}")
    links = (f"(SELECT id FROM {dirty('link')} UNION SELECT id FROM link WHERE link_type IN {dirty('link_type')} "
             f"UNION SELECT id FROM {dirty('link_attribute')} "
             f"UNION SELECT link FROM link_attribute WHERE attribute_type IN {dirty('link_attribute_type')})")
    mark("url", f"SELECT id FROM {dirty('url')}")
    for relation, entity in (("l_artist_url", "artist"), ("l_recording_url", "recording")):
        mark("url", f"SELECT entity1 AS id FROM {relation} WHERE id IN {dirty(relation)} "
             f"OR link IN {links} OR entity0 IN {dirty(f'{entity}_dependants')}")
    mark("video", f"SELECT min(entity0,entity1) AS id FROM l_recording_recording "
         f"WHERE id IN {dirty('l_recording_recording')} OR link IN {links} "
         f"OR entity0 IN {dirty('recording_dependants')} OR entity1 IN {dirty('recording_dependants')}")
    mark("isrc", f"SELECT id FROM {dirty('recording_dependants')}",
         f"SELECT recording AS id FROM isrc WHERE id IN {dirty('isrc')}")
    return set(db.execute("SELECT kind, id FROM scope"))


def url_edges(kind, scope):
    return f"""SELECT e.entity0, e.entity1, e.link, t.name FROM l_{kind}_url e
        JOIN link k ON k.id=e.link JOIN link_type t ON t.id=k.link_type
        WHERE e.entity1 IN {scope} AND t.gid IN ({LINK_GIDS})"""


def projection_sql():
    url = scoped("url")
    artist_edges = url_edges("artist", url)
    recording_edges = url_edges("recording", url)
    video = scoped("video")
    return {
        "artist": f"""SELECT a.gid,a.name,a.sort_name,t.name,i.code FROM artist a
            LEFT JOIN artist_type t ON t.id=a.type LEFT JOIN iso_3166_1 i ON i.area=a.area
            WHERE a.id IN {scoped('artist')}""",
        "release_group": f"""SELECT g.gid,g.name,a.gid,t.name FROM release_group g
            LEFT JOIN artist_credit_name c ON c.artist_credit=g.artist_credit AND c.position=(
                SELECT min(position) FROM artist_credit_name WHERE artist_credit=g.artist_credit)
            LEFT JOIN artist a ON a.id=c.artist LEFT JOIN release_group_primary_type t ON t.id=g.type
            WHERE g.id IN {scoped('release_group')}""",
        "release": f"""SELECT r.gid,a.gid,r.name,t.name,
            (SELECT min(date_year) FROM (
                SELECT date_year FROM release_country WHERE release=r.id UNION ALL
                SELECT date_year FROM release_unknown_country WHERE release=r.id)),
            'https://coverartarchive.org/release/' || r.gid || '/front-250',g.gid
            FROM release r JOIN release_group g ON g.id=r.release_group
            JOIN artist_credit_name c ON c.artist_credit=r.artist_credit AND c.position=(
                SELECT min(position) FROM artist_credit_name WHERE artist_credit=r.artist_credit)
            JOIN artist a ON a.id=c.artist LEFT JOIN release_group_primary_type t ON t.id=g.type
            WHERE r.id IN {scoped('release')}""",
        "recording": f"""SELECT r.gid,l.gid,r.name,t.position,r.length FROM recording r
            LEFT JOIN track t ON t.id=(SELECT x.id FROM track x JOIN medium m ON m.id=x.medium
                WHERE x.recording=r.id ORDER BY m.release,m.position,x.position,x.id LIMIT 1)
            LEFT JOIN medium m ON m.id=t.medium LEFT JOIN release l ON l.id=m.release
            WHERE r.id IN {scoped('recording')}""",
        "track": f"""SELECT l.gid,r.gid,m.position,t.position FROM track t JOIN medium m ON m.id=t.medium
            JOIN recording r ON r.id=t.recording JOIN release l ON l.id=m.release
            WHERE t.id IN {scoped('track')}""",
        "url": f"""SELECT u.gid,u.url FROM url u WHERE u.id IN (
            SELECT entity1 FROM ({artist_edges}) UNION SELECT entity1 FROM ({recording_edges}))""",
        "artist_url": f"""SELECT DISTINCT a.gid,u.gid,e.name FROM ({artist_edges}) e
            JOIN artist a ON a.id=e.entity0 JOIN url u ON u.id=e.entity1""",
        "recording_url": f"""SELECT r.gid,u.gid,e.name, CASE WHEN max(a.link IS NOT NULL)
            THEN 'true' ELSE 'false' END FROM ({recording_edges}) e
            JOIN recording r ON r.id=e.entity0 JOIN url u ON u.id=e.entity1
            LEFT JOIN link_attribute a ON a.link=e.link AND a.attribute_type=(
                SELECT id FROM link_attribute_type WHERE gid='{VIDEO_ATTR_GID}')
            GROUP BY r.gid,u.gid,e.name""",
        "recording_music_video": f"""WITH edges AS (
            SELECT link, entity0, entity1 FROM l_recording_recording WHERE entity0 IN {video} AND entity0 < entity1
            UNION ALL
            SELECT link, entity0, entity1 FROM l_recording_recording WHERE entity1 IN {video} AND entity1 < entity0)
            SELECT DISTINCT min(lower(a.gid),lower(b.gid)),max(lower(a.gid),lower(b.gid))
            FROM edges e JOIN recording a ON a.id=e.entity0 JOIN recording b ON b.id=e.entity1
            JOIN link k ON k.id=e.link JOIN link_type t ON t.id=k.link_type
            WHERE t.gid='{MUSIC_VIDEO_LINK_GID}' AND t.entity_type0='recording' AND t.entity_type1='recording'""",
        "recording_isrc": f"""SELECT DISTINCT r.gid,upper(i.isrc) FROM isrc i
            JOIN recording r ON r.id=i.recording WHERE i.recording IN {scoped('isrc')}""",
    }


def project(db, scope, timestamp):
    types = db.execute(f"SELECT count(*) FROM link_type WHERE gid IN ({LINK_GIDS})").fetchone()[0]
    attr = db.execute("SELECT count(*) FROM link_attribute_type WHERE gid=?", (VIDEO_ATTR_GID,)).fetchone()[0]
    if types != len(LINKS) or attr != 1:
        raise RefreshError("projection_lookup_missing")
    db.execute("DELETE FROM scope")
    db.executemany("INSERT INTO scope VALUES (?,?)", scope)
    result = {}
    size = 0
    for table, query in projection_sql().items():
        names, keys, nullable = TABLES[table]
        keyed = {}
        for row in db.execute(query):
            line = "\t".join(NULL if value is None else str(value).translate(COPY_ENCODE) for value in row)
            raw = f"{line}\t{timestamp.isoformat()}\n".encode()
            fields = normalized_row(raw, names.split(), nullable, timestamp)
            key = tuple(fields[i] for i in keys)
            if key in keyed:
                raise RefreshError("duplicate_curated_key")
            size += len(raw)
            if size > PROJECTION_BYTES:
                raise RefreshError("projection_too_large")
            keyed[key] = b"\t".join(fields) + b"\n"
        result[table] = keyed
    return result
