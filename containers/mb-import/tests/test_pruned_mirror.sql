\ir ../../../migrations/0001_mb_mirror.sql
\ir ../../../migrations/0014_mb_import_resume_dlq.sql
\ir ../../../migrations/0016_mb_track.sql
\ir ../../../migrations/0030_mb_mirror_w6b.sql
\ir ../../../migrations/0064_mb_cc0_refresh_state.sql
\ir ../../../migrations/0065_mb_mirror_slim.sql

INSERT INTO public.mb_cc0_refresh_state
    (singleton, sequence, schema_sequence, published_at, snapshot_sha256)
VALUES (true, 100, 31, '2026-01-01T00:00:00Z', repeat('a', 64));
INSERT INTO public.mb_release (mbid, title) VALUES
    ('00000000-0000-0000-0000-000000000001', 'Original'),
    ('00000000-0000-0000-0000-000000000002', 'Reissue'),
    ('00000000-0000-0000-0000-000000000003', 'No known tracks');
INSERT INTO public.mb_recording (mbid, release_mbid, title, track_no, duration_ms) VALUES
    ('10000000-0000-0000-0000-000000000001', '00000000-0000-0000-0000-000000000001', 'Track', 0, 1000),
    ('10000000-0000-0000-0000-000000000002', NULL, 'Unreleased', NULL, NULL);
INSERT INTO public.mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES
    ('00000000-0000-0000-0000-000000000002', '10000000-0000-0000-0000-000000000001', 2, 1),
    ('00000000-0000-0000-0000-000000000001', '10000000-0000-0000-0000-000000000001', 1, 0),
    ('00000000-0000-0000-0000-000000000002', '10000000-0000-0000-0000-000000000001', 1, 1);
INSERT INTO public.mb_recording_isrc (recording_mbid, isrc)
VALUES ('10000000-0000-0000-0000-000000000001', 'USABC2400001');

\ir ../prune-mirror.sql

DO $$
DECLARE
    reissue uuid := '00000000-0000-0000-0000-000000000002';
BEGIN
    IF EXISTS (
        (SELECT release_mbid, recording_mbid, medium_no, track_no FROM public.mb_track
         EXCEPT ALL SELECT * FROM mb_pruned.mb_track)
        UNION ALL
        (SELECT * FROM mb_pruned.mb_track EXCEPT ALL
         SELECT release_mbid, recording_mbid, medium_no, track_no FROM public.mb_track)
    ) THEN
        RAISE EXCEPTION 'track membership changed';
    END IF;
    IF (SELECT array_agg(medium_no ORDER BY medium_no, track_no)
        FROM mb_pruned.mb_track WHERE release_mbid = reissue) IS DISTINCT FROM ARRAY[1, 2]::smallint[]
       OR (SELECT count(*) FROM mb_pruned.mb_release_tracks) <> 2
       OR (SELECT count(*) FROM mb_pruned.mb_release) <> 3 THEN
        RAISE EXCEPTION 'release packing lost multiplicity or an empty release';
    END IF;
    IF (SELECT count(*) FROM mb_pruned.mb_recording WHERE release_mbid IS NULL AND track_no IS NULL) <> 1
       OR (SELECT count(*) FROM mb_pruned.mb_recording_isrc WHERE isrc = 'USABC2400001') <> 1
       OR (SELECT sequence FROM mb_pruned.mb_cc0_refresh_state) IS DISTINCT FROM 100::bigint THEN
        RAISE EXCEPTION 'recording, ISRC, or checkpoint projection changed';
    END IF;
END
$$;
