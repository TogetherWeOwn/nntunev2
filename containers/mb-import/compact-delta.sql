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
               caa_url text, release_group_mbid uuid)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT b.* FROM mb_pruned.base_release_lookup(wanted) b
    WHERE NOT EXISTS (SELECT FROM mb_pruned.delta_release d WHERE d.mbid = b.mbid)
    UNION ALL
    SELECT d.mbid, d.artist_mbid, d.title, d.release_type, d.year, d.caa_url, d.release_group_mbid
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
RETURNS TABLE (recording_mbid uuid, medium_no smallint, track_no smallint)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT b.* FROM mb_pruned.base_tracks_for_release(wanted) b
    WHERE NOT EXISTS (
        SELECT FROM mb_pruned.delta_track d
        WHERE (d.release_mbid, d.medium_no, d.track_no) = (wanted, b.medium_no, b.track_no)
    )
    UNION ALL
    SELECT d.recording_mbid, d.medium_no, d.track_no
    FROM mb_pruned.delta_track d WHERE d.release_mbid = wanted AND NOT d.deleted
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
    FROM mb_pruned.delta_recording_url d WHERE d.recording_mbid = wanted AND NOT d.deleted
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

-- Replay carries no barcodes, so release_barcode_load.py loads them. The row table stays the base, as a copy would
-- not fit the size cap. While this layout is live the row table lacks each release that replay adds and keeps each
-- one it removes, so the overlay has the barcodes of the first and a NULL to mask the second.
CREATE TABLE mb_pruned.delta_release_barcode (
    release_mbid uuid PRIMARY KEY,
    barcode text CHECK (barcode ~ '^[0-9]{14}$')
);
CREATE INDEX ON mb_pruned.delta_release_barcode (barcode);
-- PostgreSQL cannot join on a release by index if either side of the UNION ALL has a condition of its own.
CREATE VIEW mb_pruned.mb_release_barcode AS
SELECT b.release_mbid, b.barcode
FROM (
    SELECT release_mbid, barcode, false AS changed FROM public.mb_release_barcode
    UNION ALL
    SELECT release_mbid, barcode, true FROM mb_pruned.delta_release_barcode
) b
WHERE b.barcode IS NOT NULL
  AND (b.changed OR NOT EXISTS (SELECT FROM mb_pruned.delta_release_barcode d WHERE d.release_mbid = b.release_mbid));

-- No foreign key can name a packed release, so triggers keep the row table's rule: a barcode needs its release and
-- goes with it. The checkpoint's lock keeps the two from passing each other.
CREATE FUNCTION mb_pruned.mb_barcode_needs_release() RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    PERFORM FROM mb_pruned.mb_cc0_refresh_state FOR SHARE;
    IF NOT EXISTS (SELECT FROM mb_pruned.mb_release_lookup(ARRAY[NEW.release_mbid])) THEN
        RAISE foreign_key_violation USING MESSAGE = 'barcode names a release the compact mirror does not have';
    END IF;
    RETURN NULL;
END
$$;
CREATE TRIGGER needs_release AFTER INSERT OR UPDATE ON mb_pruned.delta_release_barcode
    FOR EACH ROW WHEN (NEW.barcode IS NOT NULL) EXECUTE FUNCTION mb_pruned.mb_barcode_needs_release();

-- Runs as its owner, as a foreign key's cascade does: the replay role cannot write barcodes.
CREATE FUNCTION mb_pruned.mb_barcode_follows_release() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog
AS $$
BEGIN
    INSERT INTO mb_pruned.delta_release_barcode SELECT mbid FROM changed WHERE deleted
    ON CONFLICT (release_mbid) DO UPDATE SET barcode = NULL;
    RETURN NULL;
END
$$;
REVOKE EXECUTE ON FUNCTION mb_pruned.mb_barcode_follows_release() FROM PUBLIC;
CREATE TRIGGER barcode_follows_release_on_insert AFTER INSERT ON mb_pruned.delta_release
    REFERENCING NEW TABLE AS changed FOR EACH STATEMENT EXECUTE FUNCTION mb_pruned.mb_barcode_follows_release();
CREATE TRIGGER barcode_follows_release_on_update AFTER UPDATE ON mb_pruned.delta_release
    REFERENCING NEW TABLE AS changed FOR EACH STATEMENT EXECUTE FUNCTION mb_pruned.mb_barcode_follows_release();

-- After an undo this overlay alone holds the barcodes loaded for releases the rows had not reached.
-- Hand them back when replay brings the rows to this checkpoint, the one place where both hold
-- the same releases. Later, a release that left and came back would take a stale one.
-- In key order, a large hand-back fits replay's statement limit on a small server.
CREATE FUNCTION mb_pruned.mb_barcodes_return() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog
AS $$
BEGIN
    IF EXISTS (SELECT FROM mb_pruned.mb_cc0_refresh_state s
               WHERE (s.sequence, s.snapshot_sha256) = (NEW.sequence, NEW.snapshot_sha256)) THEN
        INSERT INTO public.mb_release_barcode (release_mbid, barcode)
        SELECT b.release_mbid, b.barcode
        FROM mb_pruned.delta_release_barcode b JOIN public.mb_release r ON r.mbid = b.release_mbid
        WHERE b.barcode IS NOT NULL
          AND NOT EXISTS (SELECT FROM public.mb_release_barcode o WHERE o.release_mbid = b.release_mbid)
        ORDER BY b.release_mbid;
    END IF;
    RETURN NULL;
END
$$;
REVOKE EXECUTE ON FUNCTION mb_pruned.mb_barcodes_return() FROM PUBLIC;
CREATE TRIGGER barcodes_return AFTER UPDATE ON public.mb_cc0_refresh_state
    FOR EACH ROW EXECUTE FUNCTION mb_pruned.mb_barcodes_return();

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
    -- Exclude only the old titles that would have appeared in the base result.
    WITH budget AS (
        SELECT page_limit + page_offset + count(*)::integer AS size
        FROM mb_pruned.delta_recording WHERE base_title OPERATOR(public.%) wanted
    )
    SELECT b.* FROM budget CROSS JOIN LATERAL mb_pruned.base_recording_search(wanted, budget.size, 0) b
    WHERE NOT EXISTS (SELECT FROM mb_pruned.delta_recording d WHERE d.mbid = b.mbid)
    UNION ALL
    SELECT d.mbid, d.title, public.similarity(d.title, wanted)
    FROM mb_pruned.delta_recording d WHERE d.title OPERATOR(public.%) wanted AND NOT d.deleted
    ORDER BY 3 DESC, 2, 1 LIMIT page_limit OFFSET page_offset
$$;
COMMIT;
