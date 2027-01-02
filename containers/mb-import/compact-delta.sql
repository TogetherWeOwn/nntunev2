-- Add the replay overlay after building the compact snapshot.
BEGIN;
SET LOCAL search_path = pg_catalog;
SET LOCAL lock_timeout = '5s';

\if :{?compact_expected_checkpoint}
SELECT set_config('nntune.compact_expected_checkpoint', :'compact_expected_checkpoint', true) IS NOT NULL AS checkpoint_set \gset
\endif
DO $$
BEGIN
    IF current_database() = 'nntune_mb_prune_rehearsal'
        OR current_database() ~ '^ts-nntunev2-[a-z0-9]{1,32}-db$' THEN
        RETURN;
    END IF;
    IF current_database() <> 'postgres' OR NOT EXISTS (
        SELECT FROM mb_pruned.mb_cc0_refresh_state
        WHERE singleton AND concat_ws('|', sequence, schema_sequence, snapshot_sha256)
            = current_setting('nntune.compact_expected_checkpoint', true)
    ) THEN
        RAISE EXCEPTION 'expected the rehearsal database or the exact compact checkpoint';
    END IF;
END
$$;

-- Preserve the packed base between rebuilds. Only rows changed since the
-- checkpoint occupy the overlay, plus the URL of every newly visible link,
-- because the base omits URLs that had none. A tombstone masks a base row by its
-- source key.
CREATE TABLE mb_pruned.delta_artist AS SELECT *, false AS deleted FROM mb_pruned.mb_artist WITH NO DATA;
ALTER TABLE mb_pruned.delta_artist ADD PRIMARY KEY (mbid);
CREATE INDEX ON mb_pruned.delta_artist USING gin (name public.gin_trgm_ops) WHERE NOT deleted;

CREATE TABLE mb_pruned.delta_release_group AS
SELECT *, false AS deleted FROM mb_pruned.mb_release_group WITH NO DATA;
ALTER TABLE mb_pruned.delta_release_group ADD PRIMARY KEY (mbid);

CREATE TABLE mb_pruned.delta_release AS SELECT *, false AS deleted FROM mb_pruned.mb_release WITH NO DATA;
ALTER TABLE mb_pruned.delta_release ADD PRIMARY KEY (mbid);
CREATE INDEX ON mb_pruned.delta_release USING gin (title public.gin_trgm_ops) WHERE NOT deleted;
CREATE INDEX ON mb_pruned.delta_release (artist_mbid) WHERE NOT deleted;
CREATE INDEX ON mb_pruned.delta_release (release_group_mbid) WHERE NOT deleted;

CREATE TABLE mb_pruned.delta_recording AS
SELECT *, false AS deleted, title AS base_title FROM mb_pruned.mb_recording WITH NO DATA;
ALTER TABLE mb_pruned.delta_recording ADD PRIMARY KEY (mbid);
CREATE INDEX ON mb_pruned.delta_recording USING gin (title public.gin_trgm_ops) WHERE NOT deleted;
CREATE INDEX ON mb_pruned.delta_recording USING gin (base_title public.gin_trgm_ops);

CREATE TABLE mb_pruned.delta_track AS SELECT *, false AS deleted FROM mb_pruned.mb_track WITH NO DATA;
ALTER TABLE mb_pruned.delta_track ADD PRIMARY KEY (release_mbid, medium_no, track_no);
CREATE INDEX ON mb_pruned.delta_track (recording_mbid) WHERE NOT deleted;

CREATE TABLE mb_pruned.delta_url AS SELECT *, false AS deleted FROM mb_pruned.mb_url WITH NO DATA;
ALTER TABLE mb_pruned.delta_url ADD PRIMARY KEY (mbid);

CREATE TABLE mb_pruned.delta_artist_url AS
SELECT *, false AS deleted FROM mb_pruned.mb_artist_url WITH NO DATA;
ALTER TABLE mb_pruned.delta_artist_url ADD PRIMARY KEY (artist_mbid, url_mbid, link_name);

CREATE TABLE mb_pruned.delta_recording_url AS
SELECT *, false AS deleted FROM mb_pruned.mb_recording_url WITH NO DATA;
ALTER TABLE mb_pruned.delta_recording_url ADD PRIMARY KEY (recording_mbid, url_mbid, link_name);

CREATE TABLE mb_pruned.delta_recording_music_video AS
SELECT *, false AS deleted FROM mb_pruned.mb_recording_music_video WITH NO DATA;
ALTER TABLE mb_pruned.delta_recording_music_video ADD PRIMARY KEY (recording_a_mbid, recording_b_mbid);
CREATE INDEX ON mb_pruned.delta_recording_music_video (recording_b_mbid) WHERE NOT deleted;

CREATE TABLE mb_pruned.delta_recording_isrc AS
SELECT *, false AS deleted FROM mb_pruned.mb_recording_isrc WITH NO DATA;
ALTER TABLE mb_pruned.delta_recording_isrc ADD PRIMARY KEY (recording_mbid, isrc);
CREATE INDEX ON mb_pruned.delta_recording_isrc (isrc) WHERE NOT deleted;

-- CREATE TABLE AS copies neither defaults nor grants. Match each packed
-- relation's readers without giving them write access or access to other tables.
DO $$
DECLARE
    source_name text;
    target_name text;
    reader text;
BEGIN
    FOREACH source_name IN ARRAY ARRAY[
        'artist', 'release_group', 'release', 'recording', 'track', 'url',
        'artist_url', 'recording_url', 'recording_music_video', 'recording_isrc'
    ] LOOP
        target_name := 'delta_' || source_name;
        EXECUTE format('ALTER TABLE mb_pruned.%I ALTER deleted SET DEFAULT false, ALTER deleted SET NOT NULL', target_name);
        FOR reader IN
            SELECT CASE WHEN acl.grantee = 0 THEN 'PUBLIC' ELSE quote_ident(r.rolname) END
            FROM pg_class c
            CROSS JOIN LATERAL aclexplode(c.relacl) acl
            LEFT JOIN pg_roles r ON r.oid = acl.grantee
            WHERE c.relnamespace = 'mb_pruned'::regnamespace AND c.relname = 'mb_' || source_name
              AND acl.privilege_type = 'SELECT' AND (acl.grantee = 0 OR r.rolname <> current_user)
        LOOP
            EXECUTE format('GRANT SELECT ON mb_pruned.%I TO %s', target_name, reader);
        END LOOP;
    END LOOP;
END
$$;

ALTER TABLE mb_pruned.mb_cc0_refresh_state ADD PRIMARY KEY (singleton);
ALTER TABLE mb_pruned.mb_cc0_refresh_state ADD CHECK (singleton);

ALTER FUNCTION mb_pruned.mb_artist_lookup(uuid[]) RENAME TO base_artist_lookup;
CREATE FUNCTION mb_pruned.mb_artist_lookup(wanted uuid[])
RETURNS TABLE (mbid uuid, name text, sort_name text, type text, country character)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT b.* FROM mb_pruned.base_artist_lookup(wanted) b
    WHERE NOT EXISTS (SELECT FROM mb_pruned.delta_artist d WHERE d.mbid = b.mbid)
    UNION ALL
    SELECT d.mbid, d.name, d.sort_name, d.type, d.country
    FROM mb_pruned.delta_artist d WHERE d.mbid = ANY(wanted) AND NOT d.deleted
$$;

ALTER FUNCTION mb_pruned.mb_release_group_lookup(uuid) RENAME TO base_release_group_lookup;
CREATE FUNCTION mb_pruned.mb_release_group_lookup(wanted uuid)
RETURNS TABLE (mbid uuid, name text, artist_mbid uuid, type text)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT b.* FROM mb_pruned.base_release_group_lookup(wanted) b
    WHERE NOT EXISTS (SELECT FROM mb_pruned.delta_release_group d WHERE d.mbid = wanted)
    UNION ALL
    SELECT d.mbid, d.name, d.artist_mbid, d.type
    FROM mb_pruned.delta_release_group d WHERE d.mbid = wanted AND NOT d.deleted
$$;

ALTER FUNCTION mb_pruned.mb_release_lookup(uuid[]) RENAME TO base_release_lookup;
CREATE FUNCTION mb_pruned.mb_release_lookup(wanted uuid[])
RETURNS TABLE (mbid uuid, artist_mbid uuid, title text, release_type text, year smallint,
               caa_url text, release_group_mbid uuid, disambiguation text)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT b.* FROM mb_pruned.base_release_lookup(wanted) b
    WHERE NOT EXISTS (SELECT FROM mb_pruned.delta_release d WHERE d.mbid = b.mbid)
    UNION ALL
    SELECT d.mbid, d.artist_mbid, d.title, d.release_type, d.year, d.caa_url, d.release_group_mbid,
           d.disambiguation
    FROM mb_pruned.delta_release d WHERE d.mbid = ANY(wanted) AND NOT d.deleted
$$;

ALTER FUNCTION mb_pruned.mb_recording_lookup(uuid[]) RENAME TO base_recording_lookup;
CREATE FUNCTION mb_pruned.mb_recording_lookup(wanted uuid[])
RETURNS TABLE (mbid uuid, release_mbid uuid, title text, track_no smallint, duration_ms integer)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT b.* FROM mb_pruned.base_recording_lookup(wanted) b
    WHERE NOT EXISTS (SELECT FROM mb_pruned.delta_recording d WHERE d.mbid = b.mbid)
    UNION ALL
    SELECT d.mbid, d.release_mbid, d.title, d.track_no, d.duration_ms
    FROM mb_pruned.delta_recording d WHERE d.mbid = ANY(wanted) AND NOT d.deleted
$$;

ALTER FUNCTION mb_pruned.mb_tracks_for_release(uuid) RENAME TO base_tracks_for_release;
CREATE FUNCTION mb_pruned.mb_tracks_for_release(wanted uuid)
RETURNS TABLE (recording_mbid uuid, medium_no smallint, track_no smallint, title text)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT b.* FROM mb_pruned.base_tracks_for_release(wanted) b
    WHERE NOT EXISTS (
        SELECT FROM mb_pruned.delta_track d
        WHERE (d.release_mbid, d.medium_no, d.track_no) = (wanted, b.medium_no, b.track_no)
    )
    UNION ALL
    SELECT d.recording_mbid, d.medium_no, d.track_no, d.title
    FROM mb_pruned.delta_track d WHERE d.release_mbid = wanted AND NOT d.deleted
$$;

ALTER FUNCTION mb_pruned.mb_tracks_for_recording(uuid) RENAME TO base_tracks_for_recording;
CREATE FUNCTION mb_pruned.mb_tracks_for_recording(wanted uuid)
RETURNS TABLE (release_mbid uuid, medium_no smallint, track_no smallint, title text)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    -- A replacement can point to another recording, so mask by position alone.
    SELECT b.* FROM mb_pruned.base_tracks_for_recording(wanted) b
    WHERE NOT EXISTS (
        SELECT FROM mb_pruned.delta_track d
        WHERE (d.release_mbid, d.medium_no, d.track_no) = (b.release_mbid, b.medium_no, b.track_no)
    )
    UNION ALL
    SELECT d.release_mbid, d.medium_no, d.track_no, d.title
    FROM mb_pruned.delta_track d WHERE d.recording_mbid = wanted AND NOT d.deleted
$$;

ALTER FUNCTION mb_pruned.mb_url_lookup(uuid) RENAME TO base_url_lookup;
CREATE FUNCTION mb_pruned.mb_url_lookup(wanted uuid) RETURNS text
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT CASE WHEN d.deleted THEN NULL ELSE d.url END
    FROM mb_pruned.delta_url d WHERE d.mbid = wanted
    UNION ALL
    SELECT mb_pruned.base_url_lookup(wanted)
    WHERE NOT EXISTS (SELECT FROM mb_pruned.delta_url d WHERE d.mbid = wanted)
$$;

ALTER FUNCTION mb_pruned.mb_artist_urls(uuid) RENAME TO base_artist_urls;
CREATE FUNCTION mb_pruned.mb_artist_urls(wanted uuid)
RETURNS TABLE (url_mbid uuid, link_name text)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT b.* FROM mb_pruned.base_artist_urls(wanted) b
    WHERE NOT EXISTS (
        SELECT FROM mb_pruned.delta_artist_url d
        WHERE (d.artist_mbid, d.url_mbid, d.link_name) = (wanted, b.url_mbid, b.link_name)
    )
    UNION ALL
    SELECT d.url_mbid, d.link_name
    FROM mb_pruned.delta_artist_url d WHERE d.artist_mbid = wanted AND NOT d.deleted
$$;

ALTER FUNCTION mb_pruned.mb_recording_urls(uuid) RENAME TO base_recording_urls;
CREATE FUNCTION mb_pruned.mb_recording_urls(wanted uuid)
RETURNS TABLE (url_mbid uuid, link_name text, is_video boolean)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT b.* FROM mb_pruned.base_recording_urls(wanted) b
    WHERE NOT EXISTS (
        SELECT FROM mb_pruned.delta_recording_url d
        WHERE (d.recording_mbid, d.url_mbid, d.link_name) = (wanted, b.url_mbid, b.link_name)
    )
    UNION ALL
    SELECT d.url_mbid, d.link_name, d.is_video
    FROM mb_pruned.delta_recording_url d WHERE d.recording_mbid = wanted AND d.is_video AND NOT d.deleted
$$;

CREATE OR REPLACE FUNCTION mb_pruned.mb_music_video_relatives(wanted uuid)
RETURNS SETOF uuid LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT CASE WHEN e.recording_a_mbid = wanted THEN e.recording_b_mbid ELSE e.recording_a_mbid END
    FROM mb_pruned.mb_recording_music_video e
    WHERE (e.recording_a_mbid = wanted OR e.recording_b_mbid = wanted)
      AND NOT EXISTS (
        SELECT FROM mb_pruned.delta_recording_music_video d
        WHERE (d.recording_a_mbid, d.recording_b_mbid) = (e.recording_a_mbid, e.recording_b_mbid)
      )
    UNION ALL
    SELECT CASE WHEN d.recording_a_mbid = wanted THEN d.recording_b_mbid ELSE d.recording_a_mbid END
    FROM mb_pruned.delta_recording_music_video d
    WHERE (d.recording_a_mbid = wanted OR d.recording_b_mbid = wanted) AND NOT d.deleted
$$;

ALTER FUNCTION mb_pruned.mb_recording_isrcs(uuid) RENAME TO base_recording_isrcs;
CREATE FUNCTION mb_pruned.mb_recording_isrcs(wanted uuid)
RETURNS SETOF text LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT b.isrc FROM mb_pruned.base_recording_isrcs(wanted) b(isrc)
    WHERE NOT EXISTS (
        SELECT FROM mb_pruned.delta_recording_isrc d WHERE (d.recording_mbid, d.isrc) = (wanted, b.isrc)
    )
    UNION ALL
    SELECT d.isrc FROM mb_pruned.delta_recording_isrc d WHERE d.recording_mbid = wanted AND NOT d.deleted
$$;

ALTER FUNCTION mb_pruned.mb_isrc_recordings(text[]) RENAME TO base_isrc_recordings;
CREATE FUNCTION mb_pruned.mb_isrc_recordings(wanted text[])
RETURNS TABLE (recording_mbid uuid, isrc text)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT b.* FROM mb_pruned.base_isrc_recordings(wanted) b
    WHERE NOT EXISTS (
        SELECT FROM mb_pruned.delta_recording_isrc d
        WHERE (d.recording_mbid, d.isrc) = (b.recording_mbid, b.isrc)
    )
    UNION ALL
    SELECT d.recording_mbid, d.isrc FROM mb_pruned.delta_recording_isrc d
    WHERE d.isrc = ANY(wanted) AND NOT d.deleted
$$;

ALTER FUNCTION mb_pruned.mb_linked_releases(uuid, text) RENAME TO base_linked_releases;
CREATE FUNCTION mb_pruned.mb_linked_releases(wanted uuid, kind text)
RETURNS SETOF uuid LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT b.mbid FROM mb_pruned.base_linked_releases(wanted, kind) b(mbid)
    WHERE NOT EXISTS (SELECT FROM mb_pruned.delta_release d WHERE d.mbid = b.mbid)
    UNION ALL
    SELECT d.mbid FROM mb_pruned.delta_release d WHERE NOT d.deleted
      AND ((kind = 'artist' AND d.artist_mbid = wanted) OR (kind = 'group' AND d.release_group_mbid = wanted))
$$;

ALTER FUNCTION mb_pruned.mb_artist_like(text) RENAME TO base_artist_like;
CREATE FUNCTION mb_pruned.mb_artist_like(pattern text)
RETURNS TABLE (mbid uuid, name text) LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT b.* FROM mb_pruned.base_artist_like(pattern) b
    WHERE NOT EXISTS (SELECT FROM mb_pruned.delta_artist d WHERE d.mbid = b.mbid)
    UNION ALL
    SELECT d.mbid, d.name FROM mb_pruned.delta_artist d WHERE d.name ILIKE pattern AND NOT d.deleted
$$;

ALTER FUNCTION mb_pruned.mb_release_like(text) RENAME TO base_release_like;
CREATE FUNCTION mb_pruned.mb_release_like(pattern text)
RETURNS SETOF uuid LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT b.mbid FROM mb_pruned.base_release_like(pattern) b(mbid)
    WHERE NOT EXISTS (SELECT FROM mb_pruned.delta_release d WHERE d.mbid = b.mbid)
    UNION ALL
    SELECT d.mbid FROM mb_pruned.delta_release d WHERE d.title ILIKE pattern AND NOT d.deleted
$$;

ALTER FUNCTION mb_pruned.mb_release_first(text, bigint) RENAME TO base_release_first;
CREATE FUNCTION mb_pruned.mb_release_first(pattern text, wanted bigint)
RETURNS TABLE (mbid uuid, title text, artist_name text, year smallint)
LANGUAGE sql STABLE
AS $$
    -- Packed rank pages still contain the checkpoint titles and artist names.
    -- Allow one extra hit per affected release, then rank its live version once.
    WITH affected AS MATERIALIZED (
        SELECT d.mbid FROM mb_pruned.delta_release d
        UNION
        SELECT r.mbid FROM mb_pruned.delta_artist a
        CROSS JOIN LATERAL mb_pruned.base_linked_releases(a.mbid, 'artist') r(mbid)
    ), matches AS (
        SELECT b.* FROM mb_pruned.base_release_first(pattern, wanted + (SELECT count(*) FROM affected)) b
        WHERE NOT EXISTS (SELECT FROM affected x WHERE x.mbid = b.mbid)
        UNION ALL
        SELECT r.mbid, r.title, a.name, r.year
        FROM mb_pruned.mb_release_lookup(ARRAY(SELECT x.mbid FROM affected x)) r
        LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[r.artist_mbid]) a ON true
        WHERE r.title ILIKE pattern OR a.name ILIKE pattern
    )
    SELECT m.* FROM matches m ORDER BY length(m.title), m.title, m.mbid LIMIT wanted
$$;

ALTER FUNCTION mb_pruned.mb_artist_search(text, integer, integer) RENAME TO base_artist_search;
CREATE FUNCTION mb_pruned.mb_artist_search(wanted text, page_limit integer, page_offset integer)
RETURNS TABLE (mbid uuid, label text, score real)
LANGUAGE sql STABLE
AS $$
    -- Every overlay row can displace at most one base search hit.
    WITH budget AS (SELECT page_limit + page_offset + count(*)::integer AS size FROM mb_pruned.delta_artist)
    SELECT b.* FROM budget CROSS JOIN LATERAL mb_pruned.base_artist_search(wanted, budget.size, 0) b
    WHERE NOT EXISTS (SELECT FROM mb_pruned.delta_artist d WHERE d.mbid = b.mbid)
    UNION ALL
    SELECT d.mbid, d.name, public.similarity(d.name, wanted)
    FROM mb_pruned.delta_artist d WHERE d.name OPERATOR(public.%) wanted AND NOT d.deleted
    ORDER BY 3 DESC, 2, 1 LIMIT page_limit OFFSET page_offset
$$;

ALTER FUNCTION mb_pruned.mb_release_search(text, integer, integer) RENAME TO base_release_search;
CREATE FUNCTION mb_pruned.mb_release_search(wanted text, page_limit integer, page_offset integer)
RETURNS TABLE (mbid uuid, label text, score real, artist_mbid uuid, artist_name text)
LANGUAGE sql STABLE
AS $$
    WITH budget AS (SELECT page_limit + page_offset + count(*)::integer AS size FROM mb_pruned.delta_release)
    SELECT b.* FROM budget CROSS JOIN LATERAL mb_pruned.base_release_search(wanted, budget.size, 0) b
    WHERE NOT EXISTS (SELECT FROM mb_pruned.delta_release d WHERE d.mbid = b.mbid)
    UNION ALL
    SELECT d.mbid, d.title, public.similarity(d.title, wanted), d.artist_mbid, a.name
    FROM mb_pruned.delta_release d
    LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[d.artist_mbid]) a ON true
    WHERE d.title OPERATOR(public.%) wanted AND NOT d.deleted
    ORDER BY 3 DESC, 2, 1 LIMIT page_limit OFFSET page_offset
$$;

ALTER FUNCTION mb_pruned.mb_recording_search(text, integer, integer) RENAME TO base_recording_search;
CREATE FUNCTION mb_pruned.mb_recording_search(wanted text, page_limit integer, page_offset integer)
RETURNS TABLE (mbid uuid, label text, score real)
LANGUAGE sql STABLE
AS $$
    -- A key-only tombstone may displace a hit even when its old title is unknown.
    WITH budget AS (
        SELECT page_limit + page_offset + count(*)::integer AS size
        FROM mb_pruned.delta_recording WHERE base_title IS NULL OR base_title OPERATOR(public.%) wanted
    )
    SELECT b.* FROM budget CROSS JOIN LATERAL mb_pruned.base_recording_search(wanted, budget.size, 0) b
    WHERE NOT EXISTS (SELECT FROM mb_pruned.delta_recording d WHERE d.mbid = b.mbid)
    UNION ALL
    SELECT d.mbid, d.title, public.similarity(d.title, wanted)
    FROM mb_pruned.delta_recording d WHERE d.title OPERATOR(public.%) wanted AND NOT d.deleted
    ORDER BY 3 DESC, 2, 1 LIMIT page_limit OFFSET page_offset
$$;
COMMIT;
