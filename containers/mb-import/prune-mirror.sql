-- Build a read projection from one consistent CC0 mirror snapshot.
-- Run only in the isolated database described in docs/ops/mb-mirror-disk.md.
BEGIN ISOLATION LEVEL REPEATABLE READ;
SET LOCAL search_path = pg_catalog;
SET LOCAL lock_timeout = '5s';

DO $$
BEGIN
    IF current_database() <> 'nntune_mb_prune_rehearsal' THEN
        RAISE EXCEPTION 'expected the isolated mirror pruning database';
    END IF;
END
$$;

CREATE SCHEMA mb_pruned;
REVOKE ALL ON SCHEMA mb_pruned FROM PUBLIC;

CREATE TABLE mb_pruned.mb_artist AS
SELECT mbid, name, sort_name, type, country FROM public.mb_artist;
ALTER TABLE mb_pruned.mb_artist ADD PRIMARY KEY (mbid);
CREATE INDEX ON mb_pruned.mb_artist USING gin (name public.gin_trgm_ops);

CREATE TABLE mb_pruned.mb_release_group AS
SELECT mbid, name, artist_mbid, type FROM public.mb_release_group;
ALTER TABLE mb_pruned.mb_release_group ADD PRIMARY KEY (mbid);

CREATE TABLE mb_pruned.mb_release AS
SELECT mbid, artist_mbid, title, release_type, year, caa_url, release_group_mbid
FROM public.mb_release;
ALTER TABLE mb_pruned.mb_release ADD PRIMARY KEY (mbid);
CREATE INDEX ON mb_pruned.mb_release USING gin (title public.gin_trgm_ops);
CREATE INDEX ON mb_pruned.mb_release (artist_mbid) WHERE artist_mbid IS NOT NULL;
CREATE INDEX ON mb_pruned.mb_release (release_group_mbid) WHERE release_group_mbid IS NOT NULL;

CREATE TABLE mb_pruned.mb_recording AS
SELECT mbid, release_mbid, title, track_no, duration_ms FROM public.mb_recording;
ALTER TABLE mb_pruned.mb_recording ADD PRIMARY KEY (mbid);
CREATE INDEX ON mb_pruned.mb_recording USING gin (title public.gin_trgm_ops);

CREATE TABLE mb_pruned.mb_release_tracks (
    release_mbid uuid PRIMARY KEY,
    recording_mbids uuid[] COMPRESSION lz4 NOT NULL,
    medium_nos smallint[] COMPRESSION lz4 NOT NULL,
    track_nos smallint[] COMPRESSION lz4 NOT NULL,
    CHECK (cardinality(recording_mbids) > 0
        AND cardinality(recording_mbids) = cardinality(medium_nos)
        AND cardinality(recording_mbids) = cardinality(track_nos))
);
INSERT INTO mb_pruned.mb_release_tracks
SELECT release_mbid,
       array_agg(recording_mbid ORDER BY medium_no, track_no),
       array_agg(medium_no ORDER BY medium_no, track_no),
       array_agg(track_no ORDER BY medium_no, track_no)
FROM public.mb_track
GROUP BY release_mbid;

CREATE VIEW mb_pruned.mb_track AS
SELECT p.release_mbid, t.recording_mbid, t.medium_no, t.track_no
FROM mb_pruned.mb_release_tracks p
CROSS JOIN LATERAL unnest(p.recording_mbids, p.medium_nos, p.track_nos)
    AS t(recording_mbid, medium_no, track_no);

CREATE TABLE mb_pruned.mb_url AS
SELECT mbid, url FROM public.mb_url;
ALTER TABLE mb_pruned.mb_url ADD PRIMARY KEY (mbid);

CREATE TABLE mb_pruned.mb_artist_url AS
SELECT artist_mbid, url_mbid, link_name FROM public.mb_artist_url;
ALTER TABLE mb_pruned.mb_artist_url ADD PRIMARY KEY (artist_mbid, url_mbid, link_name);

CREATE TABLE mb_pruned.mb_recording_url AS
SELECT recording_mbid, url_mbid, link_name, is_video FROM public.mb_recording_url;
ALTER TABLE mb_pruned.mb_recording_url ADD PRIMARY KEY (recording_mbid, url_mbid, link_name);

CREATE TABLE mb_pruned.mb_recording_music_video AS
SELECT recording_a_mbid, recording_b_mbid FROM public.mb_recording_music_video;
ALTER TABLE mb_pruned.mb_recording_music_video ADD PRIMARY KEY (recording_a_mbid, recording_b_mbid);
CREATE INDEX ON mb_pruned.mb_recording_music_video (recording_b_mbid);

CREATE TABLE mb_pruned.mb_recording_isrc AS
SELECT recording_mbid, isrc FROM public.mb_recording_isrc;
ALTER TABLE mb_pruned.mb_recording_isrc ADD PRIMARY KEY (recording_mbid, isrc);
CREATE INDEX ON mb_pruned.mb_recording_isrc (isrc);

-- This schema has no writer. Preserve the source snapshot identity so a
-- later readback can detect a comparison against a different checkpoint.
CREATE TABLE mb_pruned.mb_cc0_refresh_state AS
SELECT singleton, sequence, schema_sequence, published_at, snapshot_sha256
FROM public.mb_cc0_refresh_state WHERE singleton;
DO $$
BEGIN
    IF (SELECT count(*) FROM mb_pruned.mb_cc0_refresh_state) <> 1 THEN
        RAISE EXCEPTION 'expected one verified source checkpoint';
    END IF;
END
$$;

COMMIT;
