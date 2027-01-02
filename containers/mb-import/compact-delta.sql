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
CREATE TABLE mb_pruned.delta_artist AS
SELECT *, false AS deleted, name AS base_name FROM mb_pruned.mb_artist WITH NO DATA;
ALTER TABLE mb_pruned.delta_artist ADD PRIMARY KEY (mbid);
CREATE INDEX ON mb_pruned.delta_artist USING gin (name public.gin_trgm_ops) WHERE NOT deleted;

CREATE TABLE mb_pruned.delta_release_group AS
SELECT *, false AS deleted FROM mb_pruned.mb_release_group WITH NO DATA;
ALTER TABLE mb_pruned.delta_release_group ADD PRIMARY KEY (mbid);

CREATE TABLE mb_pruned.delta_release AS
SELECT *, false AS deleted, 0 AS base_id, title AS base_artist_name FROM mb_pruned.mb_release WITH NO DATA;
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

ALTER FUNCTION mb_pruned.mb_credits_for_recording(uuid) RENAME TO base_credits_for_recording;
CREATE FUNCTION mb_pruned.mb_credits_for_recording(wanted uuid)
RETURNS TABLE (release_mbid uuid, medium_no smallint, track_no smallint,
               artist_mbid uuid, year smallint, release_group_mbid uuid)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    -- An unchanged track can sit on a changed release.
    SELECT b.release_mbid, b.medium_no, b.track_no,
           CASE WHEN r.mbid IS NULL THEN b.artist_mbid ELSE r.artist_mbid END,
           CASE WHEN r.mbid IS NULL THEN b.year ELSE r.year END,
           CASE WHEN r.mbid IS NULL THEN b.release_group_mbid ELSE r.release_group_mbid END
    FROM mb_pruned.base_credits_for_recording(wanted) b
    LEFT JOIN mb_pruned.delta_release r ON r.mbid = b.release_mbid
    WHERE r.deleted IS NOT TRUE AND NOT EXISTS (
        SELECT FROM mb_pruned.delta_track d
        WHERE (d.release_mbid, d.medium_no, d.track_no) = (b.release_mbid, b.medium_no, b.track_no)
    )
    UNION ALL
    SELECT d.release_mbid, d.medium_no, d.track_no, r.artist_mbid, r.year, r.release_group_mbid
    FROM mb_pruned.delta_track d
    CROSS JOIN LATERAL mb_pruned.mb_release_lookup(ARRAY[d.release_mbid]) r
    WHERE d.recording_mbid = wanted AND NOT d.deleted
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

-- Replay carries no credits or display titles, so their loaders write these overlays. The row tables stay
-- the base: a copy of the credits would not fit the size cap, and an undo needs them as the switch left them.
CREATE TABLE mb_pruned.delta_recording_credit AS
SELECT *, false AS deleted FROM public.mb_recording_credit WITH NO DATA;
ALTER TABLE mb_pruned.delta_recording_credit ADD PRIMARY KEY (recording_mbid, position);
CREATE INDEX ON mb_pruned.delta_recording_credit (artist_mbid, recording_mbid) WHERE NOT deleted;
CREATE VIEW mb_pruned.mb_recording_credit AS
SELECT b.recording_mbid, b.position, b.artist_mbid, b.credited_name, b.join_phrase
FROM public.mb_recording_credit b
WHERE NOT EXISTS (
    SELECT FROM mb_pruned.delta_recording_credit d
    WHERE (d.recording_mbid, d.position) = (b.recording_mbid, b.position)
)
UNION ALL
SELECT d.recording_mbid, d.position, d.artist_mbid, d.credited_name, d.join_phrase
FROM mb_pruned.delta_recording_credit d WHERE NOT d.deleted;

CREATE TABLE mb_pruned.delta_recording_display_title AS
SELECT *, false AS deleted FROM public.mb_recording_display_title WITH NO DATA;
ALTER TABLE mb_pruned.delta_recording_display_title ADD PRIMARY KEY (recording_mbid);
CREATE VIEW mb_pruned.mb_recording_display_title AS
SELECT b.recording_mbid, b.title FROM public.mb_recording_display_title b
WHERE NOT EXISTS (
    SELECT FROM mb_pruned.delta_recording_display_title d WHERE d.recording_mbid = b.recording_mbid
)
UNION ALL
SELECT d.recording_mbid, d.title FROM mb_pruned.delta_recording_display_title d WHERE NOT d.deleted;

-- A removed recording takes its credits and title with it, as the row tables' foreign keys do. This runs as
-- its owner, as a cascade does: the replay role cannot write these overlays.
CREATE FUNCTION mb_pruned.mb_follow_recording() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog
AS $$
DECLARE
    gone CONSTANT uuid[] := ARRAY(SELECT mbid FROM changed WHERE deleted);
BEGIN
    INSERT INTO mb_pruned.delta_recording_credit
    SELECT c.*, true FROM mb_pruned.mb_recording_credit c WHERE c.recording_mbid = ANY(gone)
    ON CONFLICT (recording_mbid, position) DO UPDATE SET deleted = true;
    INSERT INTO mb_pruned.delta_recording_display_title
    SELECT t.*, true FROM mb_pruned.mb_recording_display_title t WHERE t.recording_mbid = ANY(gone)
    ON CONFLICT (recording_mbid) DO UPDATE SET deleted = true;
    RETURN NULL;
END
$$;
REVOKE EXECUTE ON FUNCTION mb_pruned.mb_follow_recording() FROM PUBLIC;
CREATE TRIGGER follow_recording_on_insert AFTER INSERT ON mb_pruned.delta_recording
    REFERENCING NEW TABLE AS changed FOR EACH STATEMENT EXECUTE FUNCTION mb_pruned.mb_follow_recording();
CREATE TRIGGER follow_recording_on_update AFTER UPDATE ON mb_pruned.delta_recording
    REFERENCING NEW TABLE AS changed FOR EACH STATEMENT EXECUTE FUNCTION mb_pruned.mb_follow_recording();

-- After an undo only the overlays have what was loaded while this layout was live. Give it to the rows when
-- replay brings them to this checkpoint, the one place where both layouts hold the same recordings.
CREATE FUNCTION mb_pruned.mb_recordings_return() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog
AS $$
BEGIN
    IF EXISTS (SELECT FROM mb_pruned.mb_cc0_refresh_state s
               WHERE (s.sequence, s.snapshot_sha256) = (NEW.sequence, NEW.snapshot_sha256)) THEN
        DELETE FROM public.mb_recording_credit c USING mb_pruned.delta_recording_credit d
        WHERE d.deleted AND (d.recording_mbid, d.position) = (c.recording_mbid, c.position);
        INSERT INTO public.mb_recording_credit
        SELECT d.recording_mbid, d.position, d.artist_mbid, d.credited_name, d.join_phrase
        FROM mb_pruned.delta_recording_credit d JOIN public.mb_recording r ON r.mbid = d.recording_mbid
        WHERE NOT d.deleted
        ON CONFLICT (recording_mbid, position) DO UPDATE
        SET artist_mbid = EXCLUDED.artist_mbid, credited_name = EXCLUDED.credited_name, join_phrase = EXCLUDED.join_phrase;
        DELETE FROM public.mb_recording_display_title t USING mb_pruned.delta_recording_display_title d
        WHERE d.deleted AND d.recording_mbid = t.recording_mbid;
        INSERT INTO public.mb_recording_display_title
        SELECT d.recording_mbid, d.title
        FROM mb_pruned.delta_recording_display_title d JOIN public.mb_recording r ON r.mbid = d.recording_mbid
        WHERE NOT d.deleted
        ON CONFLICT (recording_mbid) DO UPDATE SET title = EXCLUDED.title;
    END IF;
    RETURN NULL;
END
$$;
REVOKE EXECUTE ON FUNCTION mb_pruned.mb_recordings_return() FROM PUBLIC;
CREATE TRIGGER recordings_return AFTER UPDATE ON public.mb_cc0_refresh_state
    FOR EACH ROW EXECUTE FUNCTION mb_pruned.mb_recordings_return();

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
LOCK TABLE public.mb_release_barcode IN SHARE MODE;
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
        ORDER BY b.release_mbid
        ON CONFLICT (release_mbid) DO NOTHING;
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

-- The base never changes, so each overlay row keeps what mb_release_first needs from it. A search then opens no
-- packed page for a pending change.
CREATE FUNCTION mb_pruned.mb_keep_base_artist() RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    NEW.base_name := (SELECT b.name FROM mb_pruned.base_artist_lookup(ARRAY[NEW.mbid]) b);
    RETURN NEW;
END
$$;
CREATE TRIGGER keep_base BEFORE INSERT ON mb_pruned.delta_artist
    FOR EACH ROW EXECUTE FUNCTION mb_pruned.mb_keep_base_artist();

CREATE FUNCTION mb_pruned.mb_keep_base_release() RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    NEW.base_id := (SELECT (p.bucket << 15) | array_position(p.mbids, NEW.mbid)
                    FROM mb_pruned.mb_release_pages p WHERE p.bucket = mb_pruned.mb_bucket(NEW.mbid));
    NEW.base_artist_name := (SELECT b.name FROM mb_pruned.base_artist_lookup(ARRAY[NEW.artist_mbid]) b);
    RETURN NEW;
END
$$;
CREATE TRIGGER keep_base BEFORE INSERT OR UPDATE OF artist_mbid ON mb_pruned.delta_release
    FOR EACH ROW EXECUTE FUNCTION mb_pruned.mb_keep_base_release();

-- The first pending releases that match, with settings of its own: reading every pending row by index is slow.
CREATE FUNCTION mb_pruned.mb_pending_first(pattern text, longest integer, wanted bigint)
RETURNS SETOF uuid LANGUAGE sql STABLE
SET jit = off
SET enable_seqscan = on
AS $$
    SELECT d.mbid FROM mb_pruned.delta_release d LEFT JOIN mb_pruned.delta_artist a ON a.mbid = d.artist_mbid
    WHERE NOT d.deleted AND length(d.title) <= longest
      AND (d.title ILIKE pattern
           OR CASE WHEN a.mbid IS NULL THEN d.base_artist_name WHEN NOT a.deleted THEN a.name END ILIKE pattern)
    ORDER BY length(d.title), d.title, d.mbid LIMIT wanted
$$;

-- As in prune-mirror.sql, but the ranked pages skip overlaid releases, follow renamed artists, and end with a merge
-- of the pending releases.
CREATE OR REPLACE FUNCTION mb_pruned.mb_release_first(pattern text, wanted bigint)
RETURNS TABLE (mbid uuid, title text, artist_name text, year smallint)
LANGUAGE plpgsql STABLE
SET jit = off
SET enable_seqscan = off
AS $$
DECLARE
    hits uuid[] := mb_pruned.mb_few_matching_releases(pattern, 256);
    folded text := lower(pattern);
    ids integer[] := '{}';
    ranked record;
    hidden public.roaringbitmap;  -- base releases that the overlay holds itself
    gained public.roaringbitmap;  -- base releases whose artist matches only by its new name
    lost public.roaringbitmap;    -- base releases whose artist matched only by its old name
    longest integer;
BEGIN
    IF hits IS NULL THEN
        hidden := (SELECT coalesce(public.rb_build_agg(d.base_id), '{}')
                   FROM mb_pruned.delta_release d WHERE d.base_id IS NOT NULL);
        WITH changed AS MATERIALIZED (
            SELECT d.mbid, (NOT d.deleted AND d.name ILIKE pattern) IS TRUE AS now FROM mb_pruned.delta_artist d
            WHERE ((NOT d.deleted AND d.name ILIKE pattern) IS TRUE) <> ((d.base_name ILIKE pattern) IS TRUE)
        ), linked AS (
            SELECT c.now, l.id FROM changed c
            JOIN mb_pruned.mb_release_links a
              ON a.target_kind = 'artist' AND a.bucket = mb_pruned.mb_bucket(c.mbid)
            CROSS JOIN LATERAL (
                SELECT array_position(a.target_mbids, c.mbid) AS at,
                       cardinality(array_positions(a.target_mbids, c.mbid)) AS size OFFSET 0
            ) s
            CROSS JOIN LATERAL unnest(a.release_ids[s.at:s.at + s.size - 1]) AS l(id)
        )
        SELECT coalesce(public.rb_build_agg(k.id) FILTER (WHERE k.now), '{}'),
               coalesce(public.rb_build_agg(k.id) FILTER (WHERE NOT k.now), '{}')
        INTO gained, lost FROM linked k;
        FOR ranked IN
            SELECT p.release_ids, p.titles, p.artist_names, p.exact_titles, p.exact_artist_names
            FROM mb_pruned.mb_release_rank_pages p
            WHERE p.titles LIKE '%' || folded || '%' OR p.artist_names LIKE '%' || folded || '%'
               OR (NOT public.rb_is_empty(gained)
                   AND public.rb_intersect(public.rb_build(p.release_ids), gained))
            ORDER BY p.page
        LOOP
            ids := ids || ARRAY(
                SELECT r.id
                FROM unnest(
                    ranked.release_ids,
                    coalesce(ranked.exact_titles, string_to_array(ranked.titles, E'\x01')),
                    coalesce(ranked.exact_artist_names, string_to_array(ranked.artist_names, E'\x01'))
                ) WITH ORDINALITY AS r(id, title, artist_name, place)
                WHERE NOT public.rb_contains(hidden, r.id)
                  AND (r.title LIKE folded OR public.rb_contains(gained, r.id)
                       OR (r.artist_name LIKE folded AND NOT public.rb_contains(lost, r.id)))
                ORDER BY r.place LIMIT wanted - cardinality(ids)
            );
            EXIT WHEN cardinality(ids) >= wanted;
        END LOOP;
        hits := ARRAY(
            SELECT p.mbids[i.id & 32767] FROM unnest(ids) AS i(id)
            JOIN mb_pruned.mb_release_pages p ON p.bucket = i.id >> 15
        );
        -- A pending release displaces one of a full page only if its title is no longer than the last one.
        IF cardinality(ids) >= wanted THEN
            longest := (SELECT max(length(r.title)) FROM mb_pruned.mb_release_lookup(hits) r);
        END IF;
        hits := hits || ARRAY(SELECT mb_pruned.mb_pending_first(pattern, coalesce(longest, 2147483647), wanted));
    END IF;
    RETURN QUERY
    SELECT r.mbid, r.title, a.name, r.year
    FROM (
        SELECT * FROM mb_pruned.mb_release_lookup(hits) m
        ORDER BY length(m.title), m.title, m.mbid LIMIT wanted
    ) r
    LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[r.artist_mbid]) a ON true
    ORDER BY length(r.title), r.title, r.mbid;
END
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
