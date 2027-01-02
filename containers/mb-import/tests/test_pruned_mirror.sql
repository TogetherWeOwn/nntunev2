\ir ../../../migrations/0001_mb_mirror.sql
\ir ../../../migrations/0014_mb_import_resume_dlq.sql
\ir ../../../migrations/0016_mb_track.sql
\ir ../../../migrations/0030_mb_mirror_w6b.sql
\ir ../../../migrations/0064_mb_cc0_refresh_state.sql
\ir ../../../migrations/0065_mb_mirror_slim.sql
\ir ../../../migrations/0077_mb_search_views.sql
\ir ../../../migrations/0086_mb_recording_credit.sql
\ir ../../../migrations/0088_mb_recording_display_title.sql
\ir ../../../migrations/0091_mb_release_barcode.sql
\ir ../../../migrations/0105_mb_track_title.sql
\ir ../../../migrations/0114_mb_release_disambiguation.sql

CREATE EXTENSION roaringbitmap WITH SCHEMA public;

INSERT INTO public.mb_cc0_refresh_state
    (singleton, sequence, schema_sequence, published_at, snapshot_sha256)
VALUES (true, 100, 31, '2026-01-01T00:00:00Z', repeat('a', 64));
INSERT INTO public.mb_artist (mbid, name, sort_name, country) VALUES
    ('20000000-0000-0000-0000-000000000001', 'Performer', 'Performer', 'US'),
    ('20000000-0000-0000-0000-000000000002', '100% Été Performer', 'Été Performer', NULL);
INSERT INTO public.mb_release_group (mbid, name, artist_mbid, type) VALUES
    ('30000000-0000-0000-0000-000000000001', 'Group', '20000000-0000-0000-0000-000000000001', 'Album'),
    ('30000000-0000-0000-0000-000000000002', 'No artist', NULL, NULL);
INSERT INTO public.mb_url (mbid, url) VALUES
    ('40000000-0000-0000-0000-000000000001', 'https://example.test/performer'),
    ('40000000-0000-0000-0000-000000000002', 'https://example.test/video'),
    ('40000000-0000-0000-0000-000000000003', 'https://example.test/audio');
INSERT INTO public.mb_release (mbid, title, disambiguation) VALUES
    ('00000000-0000-0000-0000-000000000001', 'Original', 'first pressing'),
    ('00000000-0000-0000-0000-000000000002', 'Reissue', 'second pressing'),
    ('00000000-0000-0000-0000-000000000003', 'No known tracks', NULL),
    ('80000000-0000-0000-0000-000000000001', 'Different UUID prefix', NULL);
UPDATE public.mb_release SET caa_url =
    'https://coverartarchive.org/release/00000000-0000-0000-0000-000000000001/front-250'
WHERE mbid = '00000000-0000-0000-0000-000000000001';
UPDATE public.mb_release SET caa_url = 'https://example.test/alternate-cover'
WHERE mbid = '00000000-0000-0000-0000-000000000002';
UPDATE public.mb_release SET artist_mbid = '20000000-0000-0000-0000-000000000001',
    release_group_mbid = '30000000-0000-0000-0000-000000000001'
WHERE mbid IN ('00000000-0000-0000-0000-000000000001', '00000000-0000-0000-0000-000000000002');
INSERT INTO public.mb_recording (mbid, release_mbid, title, track_no, duration_ms) VALUES
    ('10000000-0000-0000-0000-000000000001', '00000000-0000-0000-0000-000000000001', 'Track', 0, 1000),
    ('10000000-0000-0000-0000-000000000002', NULL, 'Unreleased', NULL, NULL),
    ('ffff0000-0000-0000-0000-000000000001', 'ffff0000-0000-0000-0000-000000000002', 'Track', 2, NULL),
    ('10000000-0000-0000-0000-000000000003', NULL, 'Amélie (Live)', NULL, 4000),
    ('10000000-0000-0000-0000-000000000004', '00000000-0000-0000-0000-000000000002', 'Track (Live)', 3, 5000);
-- One recording can print a different title on each edition, or none of its own.
INSERT INTO public.mb_track (release_mbid, recording_mbid, medium_no, track_no, title) VALUES
    ('00000000-0000-0000-0000-000000000002', '10000000-0000-0000-0000-000000000001', 2, 1, 'Track (radio edit)'),
    ('00000000-0000-0000-0000-000000000001', '10000000-0000-0000-0000-000000000001', 1, 0, NULL),
    ('00000000-0000-0000-0000-000000000002', '10000000-0000-0000-0000-000000000001', 1, 1, 'Track (album version)'),
    ('80000000-0000-0000-0000-000000000001', '10000000-0000-0000-0000-000000000004', 1, 1, 'Track (live in Paris)'),
    ('80000000-0000-0000-0000-000000000001', 'ffff0000-0000-0000-0000-000000000001', 1, 2, NULL),
    ('80000000-0000-0000-0000-000000000001', '10000000-0000-0000-0000-000000000001', 1, 3, NULL);
INSERT INTO public.mb_recording_isrc (recording_mbid, isrc)
VALUES ('10000000-0000-0000-0000-000000000001', 'USABC2400001'),
       ('ffff0000-0000-0000-0000-000000000001', 'USABC2400001'),
       ('10000000-0000-0000-0000-000000000001', 'USABC2400002');
INSERT INTO public.mb_artist_url (artist_mbid, url_mbid, link_name)
VALUES ('20000000-0000-0000-0000-000000000001', '40000000-0000-0000-0000-000000000001', 'official homepage');
INSERT INTO public.mb_recording_url (recording_mbid, url_mbid, link_name, is_video)
VALUES ('10000000-0000-0000-0000-000000000001', '40000000-0000-0000-0000-000000000002', 'streaming', true),
       ('10000000-0000-0000-0000-000000000001', '40000000-0000-0000-0000-000000000003', 'streaming', false);

-- A dictionary page boundary, including duplicate trigrams and multibyte labels.
INSERT INTO public.mb_recording (mbid, title)
SELECT ('b0000000-0000-0000-0000-' || lpad(slot::text, 12, '0'))::uuid,
       'Été étété ' || slot
FROM generate_series(1, 260) slot;

-- "Planet" shares 7 of 10 trigrams with this label. The ordinary search excludes it at 0.7.
INSERT INTO public.mb_artist (mbid, name, sort_name)
VALUES ('20000000-0000-0000-0000-000000000003', 'Planet Go', 'Planet Go');
INSERT INTO public.mb_release (mbid, title)
VALUES ('a0000000-0000-0000-0000-000000000001', 'Planet Go');
INSERT INTO public.mb_recording (mbid, title, track_no)
VALUES ('10000000-0000-0000-0000-000000000005', 'Planet Go', 1);

INSERT INTO public.mb_artist (mbid, name)
SELECT ('20000000-0000-0000-0001-' || lpad(slot::text, 12, '0'))::uuid, name
FROM unnest(ARRAY['椎名林檎', '椎名林檎と東京事変 100%', '椎名', '林檎', 'КИНО', 'Kino Кино', 'BJÖRK']) WITH ORDINALITY AS a(name, slot);
INSERT INTO public.mb_release (mbid, title)
SELECT ('a0000000-0000-0000-0001-' || lpad(slot::text, 12, '0'))::uuid, title
FROM unnest(ARRAY['椎名林檎 Live', '林檎の唄', 'Кино']) WITH ORDINALITY AS r(title, slot);

\ir ../prune-mirror.sql

DO $$
DECLARE
    reissue uuid := '00000000-0000-0000-0000-000000000002';
    wanted text;
    floor text;
    page_at integer;
BEGIN
    FOREACH wanted IN ARRAY ARRAY[
        '%mEr%', '%FORM%', '%nal%', E'%100\\%%', '%Été%', '%er%', '%missing%',
        '%椎名林檎%', '椎名林檎', '%名林檎と東京%', '%椎名_檎%', '%椎名%live%', E'%\\椎名\\林檎%', '%椎名%', '%檎%', '%見つからない%',
        '%кИНо%', '%kino кино%', '%björk%', '%%', '%'
    ] LOOP
        IF (SELECT array_agg(mbid ORDER BY mbid) FROM mb_pruned.mb_artist_like(wanted))
           IS DISTINCT FROM (SELECT array_agg(mbid ORDER BY mbid) FROM public.mb_artist WHERE name ILIKE wanted)
           OR (SELECT array_agg(mbid ORDER BY mbid) FROM mb_pruned.mb_release_like(wanted) AS r(mbid))
           IS DISTINCT FROM (SELECT array_agg(mbid ORDER BY mbid) FROM public.mb_release WHERE title ILIKE wanted) THEN
            RAISE EXCEPTION 'substring search mismatch for %', wanted;
        END IF;
    END LOOP;
    IF public.rb_cardinality(mb_pruned.mb_substring_candidates(1::smallint, '%椎名林檎%')) IS DISTINCT FROM 2
       OR public.rb_cardinality(mb_pruned.mb_substring_candidates(2::smallint, '%椎名林檎%')) IS DISTINCT FROM 1
       OR mb_pruned.mb_substring_candidates(1::smallint, '%椎名%') IS NOT NULL THEN
        RAISE EXCEPTION 'a selective name reads every label, or a short name lost its full scan';
    END IF;
    IF EXISTS (
        SELECT FROM public.mb_artist source
        JOIN mb_pruned.mb_artist_lookup(ARRAY[source.mbid]) candidate USING (mbid)
        WHERE (source.name, source.sort_name, source.type, source.country)
           IS DISTINCT FROM (candidate.name, candidate.sort_name, candidate.type, candidate.country)
    ) THEN
        RAISE EXCEPTION 'artist name or country changed during packing';
    END IF;
    IF (SELECT count(*) FROM mb_pruned.mb_artist_search('Performer', 25, 0)
        WHERE label = 'Performer' AND score = 1) <> 1
       OR (SELECT artist_name FROM mb_pruned.mb_release_search('Reissue', 1, 0))
          IS DISTINCT FROM 'Performer'
       OR (SELECT score FROM mb_pruned.mb_release_search('Reissue', 1, 0))
          IS DISTINCT FROM 1::real THEN
        RAISE EXCEPTION 'label score or release artist changed during search';
    END IF;
    IF EXISTS (
        SELECT FROM public.mb_release source JOIN mb_pruned.mb_release candidate USING (mbid)
        WHERE source.caa_url IS DISTINCT FROM candidate.caa_url
    ) OR (SELECT count(*) FROM mb_pruned.mb_release_pages p
          CROSS JOIN LATERAL unnest(p.art_url_overrides) AS u(url) WHERE url IS NOT NULL) <> 1
       OR (SELECT caa_url FROM mb_pruned.mb_release_lookup(ARRAY[reissue]))
          IS DISTINCT FROM 'https://example.test/alternate-cover'
       OR (SELECT count(*) FROM mb_pruned.mb_linked_releases('30000000-0000-0000-0000-000000000001', 'group')) <> 2
       OR (SELECT count(*) FROM mb_pruned.mb_linked_releases('20000000-0000-0000-0000-000000000001', 'artist')) <> 2 THEN
        RAISE EXCEPTION 'stored, generated or absent release artwork changed';
    END IF;
    IF (SELECT name FROM mb_pruned.mb_release_group_lookup('30000000-0000-0000-0000-000000000002'))
          IS DISTINCT FROM 'No artist'
       OR EXISTS (SELECT FROM mb_pruned.mb_release_group_lookup('30000000-0000-0000-0000-000000000003'))
       OR mb_pruned.mb_url_lookup('40000000-0000-0000-0000-000000000002')
          IS DISTINCT FROM 'https://example.test/video'
       OR mb_pruned.mb_url_lookup('40000000-0000-0000-0000-000000000003') IS NOT NULL
       OR mb_pruned.mb_url_lookup('40000000-0000-0000-0000-000000000004') IS NOT NULL
       OR (SELECT link_name FROM mb_pruned.mb_artist_urls('20000000-0000-0000-0000-000000000001'))
          IS DISTINCT FROM 'official homepage'
       OR (SELECT is_video FROM mb_pruned.mb_recording_urls('10000000-0000-0000-0000-000000000001'))
          IS DISTINCT FROM true THEN
        RAISE EXCEPTION 'release group or URL lookup changed';
    END IF;
    FOREACH wanted IN ARRAY ARRAY['view', 'release', 'recording'] LOOP
        IF EXISTS (
            WITH expected AS (
                SELECT release_mbid, recording_mbid, medium_no, track_no, title FROM public.mb_track
            ), actual AS (
                SELECT release_mbid, recording_mbid, medium_no, track_no, title
                FROM mb_pruned.mb_track WHERE wanted = 'view'
                UNION ALL
                SELECT r.mbid, t.recording_mbid, t.medium_no, t.track_no, t.title
                FROM public.mb_release r CROSS JOIN LATERAL mb_pruned.mb_tracks_for_release(r.mbid) t
                WHERE wanted = 'release'
                UNION ALL
                SELECT t.release_mbid, r.mbid, t.medium_no, t.track_no, t.title
                FROM public.mb_recording r CROSS JOIN LATERAL mb_pruned.mb_tracks_for_recording(r.mbid) t
                WHERE wanted = 'recording'
            )
            (SELECT * FROM expected EXCEPT ALL SELECT * FROM actual)
            UNION ALL
            (SELECT * FROM actual EXCEPT ALL SELECT * FROM expected)
        ) THEN
            RAISE EXCEPTION 'track membership or edition title changed in the % read', wanted;
        END IF;
    END LOOP;
    IF EXISTS (
        WITH expected AS (
            SELECT t.recording_mbid, t.release_mbid, t.medium_no, t.track_no, r.artist_mbid, r.year, r.release_group_mbid
            FROM public.mb_track t JOIN public.mb_release r ON r.mbid = t.release_mbid
        ), actual AS (
            SELECT r.mbid, c.* FROM public.mb_recording r CROSS JOIN LATERAL mb_pruned.mb_credits_for_recording(r.mbid) c
        )
        (SELECT * FROM expected EXCEPT ALL SELECT * FROM actual)
        UNION ALL
        (SELECT * FROM actual EXCEPT ALL SELECT * FROM expected)
    ) THEN
        RAISE EXCEPTION 'a release credit changed in the recording read';
    END IF;
    IF (SELECT array_agg(ARRAY[medium_no, track_no] ORDER BY medium_no, track_no)
        FROM mb_pruned.mb_tracks_for_release(reissue)) IS DISTINCT FROM ARRAY[[1, 1], [2, 1]]::smallint[]
       OR EXISTS (SELECT FROM mb_pruned.mb_tracks_for_release('00000000-0000-0000-0000-000000000003'))
       OR EXISTS (SELECT FROM mb_pruned.mb_tracks_for_release('00000000-0000-0000-0000-000000000004'))
       OR EXISTS (SELECT FROM mb_pruned.mb_tracks_for_recording('10000000-0000-0000-0000-000000000009'))
       OR (SELECT count(*) FROM mb_pruned.mb_track_pages) <> 2
       OR (SELECT track_ends FROM mb_pruned.mb_track_pages WHERE bucket = 0)
           IS DISTINCT FROM ARRAY[1, 3, 3]
       OR (SELECT count(*) FROM mb_pruned.mb_release) <> 8 THEN
        RAISE EXCEPTION 'release packing lost multiplicity or an empty release';
    END IF;
    IF (SELECT count(*) FROM mb_pruned.mb_recording WHERE release_mbid IS NULL AND track_no IS NULL) <> 262
       OR (SELECT count(*) FROM mb_pruned.mb_recording_isrc WHERE isrc = 'USABC2400001') <> 2
       OR (SELECT count(*) FROM mb_pruned.mb_isrc_recordings(ARRAY[
           'USABC2400001', 'USABC2400001', 'USABC240xxxx'
       ])) <> 2
       OR (SELECT count(*) FROM mb_pruned.mb_recording_isrcs('10000000-0000-0000-0000-000000000001')) <> 2
       OR EXISTS (
           (SELECT * FROM public.mb_cc0_refresh_state EXCEPT ALL SELECT * FROM mb_pruned.mb_cc0_refresh_state)
           UNION ALL
           (SELECT * FROM mb_pruned.mb_cc0_refresh_state EXCEPT ALL SELECT * FROM public.mb_cc0_refresh_state)
       ) THEN
        RAISE EXCEPTION 'recording, ISRC, or checkpoint projection changed';
    END IF;
    IF EXISTS (
        (SELECT recording_mbid, isrc FROM public.mb_recording_isrc
         EXCEPT ALL SELECT * FROM mb_pruned.mb_recording_isrc)
        UNION ALL
        (SELECT * FROM mb_pruned.mb_recording_isrc EXCEPT ALL
         SELECT recording_mbid, isrc FROM public.mb_recording_isrc)
    ) THEN
        RAISE EXCEPTION 'ISRC membership or code changed';
    END IF;
    IF EXISTS (
        (SELECT mbid, release_mbid, title, track_no, duration_ms FROM public.mb_recording
         EXCEPT ALL SELECT * FROM mb_pruned.mb_recording)
        UNION ALL
        (SELECT * FROM mb_pruned.mb_recording EXCEPT ALL
         SELECT mbid, release_mbid, title, track_no, duration_ms FROM public.mb_recording)
    ) OR (SELECT count(*) FROM mb_pruned.mb_recording_lookup(ARRAY[
        '10000000-0000-0000-0000-000000000001',
        '10000000-0000-0000-0000-000000000001',
        'ffff0000-0000-0000-0000-000000000001',
        'ffff0000-0000-0000-0000-000000000003',
        NULL
    ]::uuid[]) WHERE title = 'Track') <> 2
    OR EXISTS (
        (SELECT mbid, title, similarity(title, 'Amélie') FROM public.mb_recording WHERE title % 'Amélie'
         EXCEPT ALL SELECT * FROM mb_pruned.mb_recording_search('Amélie', 100, 0))
        UNION ALL
        (SELECT * FROM mb_pruned.mb_recording_search('Track', 100, 0) EXCEPT ALL
         SELECT mbid, title, similarity(title, 'Track') FROM public.mb_recording WHERE title % 'Track')
    ) OR (SELECT count(*) FROM mb_pruned.mb_recording_search('Track', 100, 0) WHERE label = 'Track') <> 2
    OR (SELECT array_agg(mbid ORDER BY score DESC, label, mbid::text)
        FROM mb_pruned.mb_recording_search('Track', 2, 1)) IS DISTINCT FROM ARRAY[
        'ffff0000-0000-0000-0000-000000000001',
        '10000000-0000-0000-0000-000000000004'
    ]::uuid[]
    OR EXISTS (SELECT FROM mb_pruned.mb_recording_search('Track', 1, 3)) THEN
        RAISE EXCEPTION 'recording pages or title dictionary changed lookup results';
    END IF;
    FOREACH floor IN ARRAY ARRAY['0.7', '0.5', '0.4', '0.3'] LOOP
        PERFORM set_config('pg_trgm.similarity_threshold', floor, true);
        FOREACH wanted IN ARRAY ARRAY['Été étété', 'Track', 'Amélie', 'Planet', 'zxxzzqzz', '!!!'] LOOP
            FOREACH page_at IN ARRAY ARRAY[0, 2, 255] LOOP
                IF EXISTS (
                    WITH expected AS (
                        (SELECT 'artist' AS kind, mbid, name AS label, similarity(name, wanted) AS score
                         FROM public.mb_artist WHERE name % wanted
                         ORDER BY 4 DESC, 3, 2 LIMIT 8 OFFSET page_at)
                        UNION ALL
                        (SELECT 'release', mbid, title, similarity(title, wanted)
                         FROM public.mb_release WHERE title % wanted
                         ORDER BY 4 DESC, 3, 2 LIMIT 8 OFFSET page_at)
                        UNION ALL
                        (SELECT 'recording', mbid, title, similarity(title, wanted)
                         FROM public.mb_recording WHERE title % wanted
                         ORDER BY 4 DESC, 3, 2 LIMIT 8 OFFSET page_at)
                    ), actual AS (
                        SELECT 'artist', * FROM mb_pruned.mb_artist_search(wanted, 8, page_at)
                        UNION ALL
                        SELECT 'release', mbid, label, score FROM mb_pruned.mb_release_search(wanted, 8, page_at)
                        UNION ALL
                        SELECT 'recording', * FROM mb_pruned.mb_recording_search(wanted, 8, page_at)
                    )
                    (SELECT * FROM expected EXCEPT ALL SELECT * FROM actual)
                    UNION ALL
                    (SELECT * FROM actual EXCEPT ALL SELECT * FROM expected)
                ) THEN
                    RAISE EXCEPTION 'search mismatch for % at threshold %, offset %', wanted, floor, page_at;
                END IF;
            END LOOP;
        END LOOP;
    END LOOP;
END
$$;

-- Call the search functions before pg_trgm loads in each new session.
\connect -
DO $$ BEGIN
    IF NOT EXISTS (SELECT FROM mb_pruned.mb_recording_search('Track', 10, 0) WHERE label = 'Track') THEN
        RAISE EXCEPTION 'recording search did not use the default similarity threshold';
    END IF;
END $$;
\connect -
DO $$ BEGIN
    IF NOT EXISTS (SELECT FROM mb_pruned.mb_release_search('Original', 10, 0)) THEN
        RAISE EXCEPTION 'release search did not use the default similarity threshold';
    END IF;
END $$;

CREATE ROLE compact_test_reader NOLOGIN;
GRANT USAGE ON SCHEMA mb_pruned TO compact_test_reader;
GRANT SELECT ON ALL TABLES IN SCHEMA mb_pruned TO compact_test_reader;
REVOKE SELECT ON mb_pruned.mb_track FROM compact_test_reader;
GRANT SELECT ON mb_pruned.mb_track TO PUBLIC;
\ir ../compact-delta.sql

INSERT INTO mb_pruned.delta_release (mbid, artist_mbid, title, release_type, year, caa_url,
                                    release_group_mbid, disambiguation)
SELECT mbid, artist_mbid, title, release_type, year, caa_url, release_group_mbid, disambiguation || ' (corrected)'
FROM mb_pruned.mb_release
WHERE mbid = '00000000-0000-0000-0000-000000000002';

INSERT INTO mb_pruned.delta_track (release_mbid, medium_no, track_no, recording_mbid, title, deleted) VALUES
    ('00000000-0000-0000-0000-000000000002', 1, 1, NULL, NULL, true),
    ('00000000-0000-0000-0000-000000000002', 2, 1, '10000000-0000-0000-0000-000000000002', 'New edit', false),
    ('00000000-0000-0000-0000-000000000002', 2, 2, '10000000-0000-0000-0000-000000000002', 'Encore', false);

INSERT INTO mb_pruned.delta_recording (mbid, deleted)
VALUES ('ffff0000-0000-0000-0000-000000000001', true);
INSERT INTO mb_pruned.delta_artist (mbid, name, sort_name, type, country)
SELECT mbid, 'Renamed', sort_name, type, country FROM mb_pruned.mb_artist
WHERE mbid = '20000000-0000-0000-0000-000000000001';

INSERT INTO mb_pruned.delta_recording_url (recording_mbid, url_mbid, link_name, is_video)
SELECT recording_mbid, url_mbid, link_name, false FROM mb_pruned.mb_recording_url
WHERE recording_mbid = '10000000-0000-0000-0000-000000000001';

INSERT INTO mb_pruned.delta_recording_url (recording_mbid, url_mbid, link_name, is_video)
VALUES ('10000000-0000-0000-0000-000000000001', '40000000-0000-0000-0000-000000000001', 'streaming', true);

SET ROLE compact_test_reader;
DO $$ BEGIN
    IF (SELECT array_agg(disambiguation ORDER BY mbid)
        FROM mb_pruned.mb_release_lookup(ARRAY[
            '00000000-0000-0000-0000-000000000001',
            '00000000-0000-0000-0000-000000000002',
            '00000000-0000-0000-0000-000000000003'
        ]::uuid[])) IS DISTINCT FROM ARRAY['first pressing', 'second pressing (corrected)', NULL] THEN
        RAISE EXCEPTION 'release lookup lost a packed, replaced or null disambiguation';
    END IF;
    IF (SELECT count(*) = 1 AND bool_and(is_video AND url_mbid = '40000000-0000-0000-0000-000000000001')
        FROM mb_pruned.mb_recording_urls('10000000-0000-0000-0000-000000000001')) IS NOT TRUE THEN
        RAISE EXCEPTION 'expected only the new video after reclassifying the old link as audio';
    END IF;
    IF (SELECT label FROM mb_pruned.mb_recording_search('Track', 1, 1)) IS DISTINCT FROM 'Track (Live)' THEN
        RAISE EXCEPTION 'a key-only deletion shortened the next page';
    END IF;
    IF (SELECT name FROM mb_pruned.mb_artist_lookup(ARRAY['20000000-0000-0000-0000-000000000001']::uuid[]))
        IS DISTINCT FROM 'Renamed' THEN
        RAISE EXCEPTION 'a replacement without a deletion flag disappeared';
    END IF;
    IF (SELECT array_agg(title ORDER BY track_no) FROM mb_pruned.mb_tracks_for_release('00000000-0000-0000-0000-000000000002'))
        IS DISTINCT FROM ARRAY['New edit', 'Encore']
       OR has_table_privilege('mb_pruned.delta_track', 'INSERT') THEN
        RAISE EXCEPTION 'PUBLIC reader did not get read-only access to the current track list';
    END IF;
    IF EXISTS (SELECT FROM mb_pruned.mb_tracks_for_recording('10000000-0000-0000-0000-000000000001')
               WHERE release_mbid = '00000000-0000-0000-0000-000000000002')
       OR (SELECT array_agg(title ORDER BY track_no) FROM mb_pruned.mb_tracks_for_recording('10000000-0000-0000-0000-000000000002'))
           IS DISTINCT FROM ARRAY['New edit', 'Encore'] THEN
        RAISE EXCEPTION 'reverse track lookup missed a deletion, reassignment or addition';
    END IF;
END $$;
RESET ROLE;
REVOKE SELECT ON mb_pruned.mb_track, mb_pruned.delta_track FROM PUBLIC;
INSERT INTO mb_pruned.delta_recording (mbid, title, base_title)
VALUES ('10000000-0000-0000-0000-000000000002', 'Track', 'Unreleased');
DO $$ BEGIN
    IF (SELECT mbid FROM mb_pruned.mb_recording_search('Track', 1, 1))
        IS DISTINCT FROM '10000000-0000-0000-0000-000000000002'::uuid
       OR (SELECT label FROM mb_pruned.mb_recording_search('Track', 1, 2)) IS DISTINCT FROM 'Track (Live)' THEN
        RAISE EXCEPTION 'a renamed recording or the following hit disappeared on a later page';
    END IF;
END $$;
REVOKE SELECT ON ALL TABLES IN SCHEMA mb_pruned FROM compact_test_reader;
REVOKE USAGE ON SCHEMA mb_pruned FROM compact_test_reader;
DROP ROLE compact_test_reader;

-- ICU folds a sigma by the letters around it, across the apostrophe below. pg_trgm folds each word alone.
SELECT current_database() AS home \gset
CREATE DATABASE "ts-nntunev2-folding-db" TEMPLATE template0 LOCALE_PROVIDER icu ICU_LOCALE 'en-US';
\connect "ts-nntunev2-folding-db"
\ir ../../../migrations/0001_mb_mirror.sql
\ir ../../../migrations/0014_mb_import_resume_dlq.sql
\ir ../../../migrations/0016_mb_track.sql
\ir ../../../migrations/0030_mb_mirror_w6b.sql
\ir ../../../migrations/0064_mb_cc0_refresh_state.sql
\ir ../../../migrations/0065_mb_mirror_slim.sql
\ir ../../../migrations/0077_mb_search_views.sql
\ir ../../../migrations/0086_mb_recording_credit.sql
\ir ../../../migrations/0088_mb_recording_display_title.sql
\ir ../../../migrations/0091_mb_release_barcode.sql
\ir ../../../migrations/0105_mb_track_title.sql
CREATE EXTENSION roaringbitmap WITH SCHEMA public;
INSERT INTO public.mb_cc0_refresh_state
    (singleton, sequence, schema_sequence, published_at, snapshot_sha256)
VALUES (true, 100, 31, '2026-01-01T00:00:00Z', repeat('a', 64));
INSERT INTO public.mb_artist (mbid, name) VALUES
    ('20000000-0000-0000-0000-000000000001', 'ΜΑΣ''ΑΡΕΣΕΙ'),
    ('20000000-0000-0000-0000-000000000002', 'ΟΔΥΣΣΕΥΣ');
INSERT INTO public.mb_release (mbid, title) VALUES
    ('00000000-0000-0000-0000-000000000001', 'ΜΑΣ''ΑΡΕΣΕΙ'),
    ('00000000-0000-0000-0000-000000000002', 'ΟΔΥΣΣΕΥΣ');
-- Two artists share a word. The one with most releases also has the longer titles, so any
-- limit on the matches before they are sorted shows only that artist.
INSERT INTO public.mb_artist (mbid, name) VALUES
    ('20000000-0000-0000-0000-000000000003', '櫻庭椎と仲間'),
    ('20000000-0000-0000-0000-000000000004', '櫻庭椎'),
    ('20000000-0000-0000-0000-000000000005', 'Solo' || chr(1) || 'Act');
INSERT INTO public.mb_release (mbid, artist_mbid, title, year)
SELECT ('10000000-0000-0000-0000-' || lpad(slot::text, 12, '0'))::uuid, '20000000-0000-0000-0000-000000000003'::uuid, 'Live 100% ' || slot, 1999
FROM generate_series(1, 1100) slot
UNION ALL
SELECT ('f0000000-0000-0000-0000-' || lpad(slot::text, 12, '0'))::uuid, '20000000-0000-0000-0000-000000000004', 'Live', 2000 + slot
FROM generate_series(1, 25) slot;
INSERT INTO public.mb_release (mbid, artist_mbid, title) VALUES
    ('f0000000-0000-0000-0000-000000000099', '20000000-0000-0000-0000-000000000004', '櫻庭椎'),
    ('f0000000-0000-0000-0001-000000000001', NULL, ''),
    ('f0000000-0000-0000-0001-000000000002', NULL, 'Alpha' || chr(1) || 'Live'),
    ('f0000000-0000-0000-0001-000000000003', '20000000-0000-0000-0000-000000000005', 'Quiet'),
    ('f0000000-0000-0000-0001-000000000004', NULL, chr(1));
\ir ../prune-mirror.sql
DO $$
DECLARE
    wanted text;
BEGIN
    FOREACH wanted IN ARRAY ARRAY['%μασ''αρ%', '%ΟΔΥΣΣΕ%'] LOOP
        IF (SELECT count(*) FROM public.mb_artist WHERE name ILIKE wanted) <> 1
           OR (SELECT count(*) FROM mb_pruned.mb_artist_like(wanted)) <> 1
           OR (SELECT count(*) FROM mb_pruned.mb_release_like(wanted)) <> 1 THEN
            RAISE EXCEPTION 'substring search mismatch for % under ICU', wanted;
        END IF;
    END LOOP;
END $$;
CREATE FUNCTION pg_temp.check_first_releases(state text) RETURNS void
LANGUAGE plpgsql
AS $$
DECLARE
    wanted text;
BEGIN
    FOREACH wanted IN ARRAY ARRAY['%櫻庭椎%', '%櫻庭%', '%仲間%', '%LIVE%', '%100\%%', '%100\% 1_1%', '%live%5%', 'live', '%μασ''αρ%', '%οδυσσε%', '%missing%', '%! ?%', '%', '', '%' || chr(1) || '%', '%alpha_live%', '%alpha' || chr(1) || 'live%', '%solo' || chr(1) || 'act%', '%quiet%', '_', '%新星%'] LOOP
        IF (SELECT jsonb_agg(to_jsonb(r) ORDER BY r.place) FROM mb_pruned.mb_release_first(wanted, 20) WITH ORDINALITY AS r(mbid, title, artist_name, year, place))
           IS DISTINCT FROM (SELECT jsonb_agg(to_jsonb(r) ORDER BY r.place) FROM (
               SELECT r.mbid, r.title, a.name AS artist_name, r.year, row_number() OVER (ORDER BY length(r.title), r.title, r.mbid) AS place
               FROM public.mb_release r LEFT JOIN public.mb_artist a ON a.mbid = r.artist_mbid
               WHERE r.title ILIKE wanted OR a.name ILIKE wanted ORDER BY place LIMIT 20
           ) r) THEN
            RAISE EXCEPTION 'the first releases for % differ from a full ranking, %', wanted, state;
        END IF;
    END LOOP;
    IF state = 'packed' AND NOT EXISTS (SELECT FROM mb_pruned.mb_release_rank_pages WHERE exact_titles IS NULL AND exact_artist_names IS NULL) THEN
        RAISE EXCEPTION 'clean rank pages unexpectedly stored exact label arrays';
    END IF;
END
$$;
SELECT pg_temp.check_first_releases('packed');

\ir ../compact-delta.sql
SELECT pg_temp.check_first_releases('with an empty overlay');

BEGIN;
-- Exercise the packed rank fallback with changed titles, membership and artist names.
UPDATE public.mb_artist SET name = 'Live' WHERE mbid = '20000000-0000-0000-0000-000000000005';
INSERT INTO mb_pruned.delta_artist (mbid, name)
SELECT mbid, name FROM public.mb_artist WHERE name = 'Live';
UPDATE public.mb_release SET title = 'Live!' WHERE mbid = 'f0000000-0000-0000-0001-000000000001';
INSERT INTO public.mb_release (mbid, title) VALUES ('f0000000-0000-0000-0001-000000000005', 'Live');
INSERT INTO mb_pruned.delta_release (mbid, title)
SELECT mbid, title FROM public.mb_release WHERE mbid IN ('f0000000-0000-0000-0001-000000000001', 'f0000000-0000-0000-0001-000000000005');
DELETE FROM public.mb_release WHERE mbid = 'f0000000-0000-0000-0000-000000000001';
INSERT INTO mb_pruned.delta_release (mbid, deleted) VALUES ('f0000000-0000-0000-0000-000000000001', true);
DO $$ BEGIN
    IF mb_pruned.mb_few_matching_releases('%live%', 256) IS NOT NULL
       OR (SELECT array_agg(r.mbid ORDER BY r.place) FROM mb_pruned.mb_release_first('%live%', 30)
           WITH ORDINALITY AS r(mbid, title, artist_name, year, place))
          IS DISTINCT FROM ARRAY(
              SELECT r.mbid FROM public.mb_release r LEFT JOIN public.mb_artist a ON a.mbid = r.artist_mbid
              WHERE r.title ILIKE '%live%' OR a.name ILIKE '%live%'
              ORDER BY length(r.title), r.title, r.mbid LIMIT 30
          ) THEN
        RAISE EXCEPTION 'broad search did not rank current releases and artists';
    END IF;
END $$;
ROLLBACK;

-- Write every difference between the rows and the packed answers to the overlay, as replay does.
CREATE FUNCTION pg_temp.replay() RETURNS void
LANGUAGE sql
AS $$
    INSERT INTO mb_pruned.delta_artist (mbid, name, deleted)
    SELECT coalesce(r.mbid, p.mbid), coalesce(r.name, p.name), r.mbid IS NULL
    FROM public.mb_artist r
    FULL JOIN mb_pruned.mb_artist_lookup(ARRAY(SELECT mbid FROM mb_pruned.mb_artist UNION SELECT mbid FROM public.mb_artist)) p USING (mbid)
    WHERE r.name IS DISTINCT FROM p.name
    ON CONFLICT (mbid) DO UPDATE SET name = EXCLUDED.name, deleted = EXCLUDED.deleted;
    INSERT INTO mb_pruned.delta_release (mbid, artist_mbid, title, year, deleted)
    SELECT coalesce(r.mbid, p.mbid), r.artist_mbid, coalesce(r.title, p.title), r.year, r.mbid IS NULL
    FROM public.mb_release r
    FULL JOIN mb_pruned.mb_release_lookup(ARRAY(SELECT mbid FROM mb_pruned.mb_release UNION SELECT mbid FROM public.mb_release)) p USING (mbid)
    WHERE (r.mbid, r.artist_mbid, r.title, r.year) IS DISTINCT FROM (p.mbid, p.artist_mbid, p.title, p.year)
    ON CONFLICT (mbid) DO UPDATE SET artist_mbid = EXCLUDED.artist_mbid, title = EXCLUDED.title, year = EXCLUDED.year, deleted = EXCLUDED.deleted;
$$;

-- The artist with the shortest titles loses a word that stays broad without it, and then takes it back.
UPDATE public.mb_artist SET name = '椎' WHERE mbid = '20000000-0000-0000-0000-000000000004';
SELECT pg_temp.replay();
SELECT pg_temp.check_first_releases('after an artist lost a word');
UPDATE public.mb_artist SET name = '櫻庭椎' WHERE mbid = '20000000-0000-0000-0000-000000000004';

-- The artist with most releases loses one word and gains another, which changes no release row.
UPDATE public.mb_artist SET name = '新星と仲間' WHERE mbid = '20000000-0000-0000-0000-000000000003';
SELECT pg_temp.replay();
SELECT pg_temp.check_first_releases('after a renamed artist');

-- On the first page of "live", one title grows, one release goes, one moves to an artist of its own and one arrives.
UPDATE public.mb_release SET title = 'Live 100% again' WHERE mbid = 'f0000000-0000-0000-0000-000000000001';
DELETE FROM public.mb_release WHERE mbid = 'f0000000-0000-0000-0000-000000000002';
INSERT INTO public.mb_artist (mbid, name) VALUES ('20000000-0000-0000-0000-000000000006', '新星');
UPDATE public.mb_release SET artist_mbid = '20000000-0000-0000-0000-000000000006' WHERE mbid = 'f0000000-0000-0000-0000-000000000003';
INSERT INTO public.mb_release (mbid, artist_mbid, title, year) VALUES
    ('00000000-0000-0000-0000-000000000003', '20000000-0000-0000-0000-000000000003', 'Live', 2026),
    ('00000000-0000-0000-0000-000000000004', '20000000-0000-0000-0000-000000000004', 'B', 2026);
SELECT pg_temp.replay();
SELECT pg_temp.check_first_releases('after changed releases');

-- Pending releases change again: one moves to an artist only the packed copy holds, and one loses its artist.
UPDATE public.mb_release SET artist_mbid = '20000000-0000-0000-0000-000000000004' WHERE mbid = '00000000-0000-0000-0000-000000000003';
UPDATE public.mb_release SET artist_mbid = '20000000-0000-0000-0000-000000000002' WHERE mbid = '00000000-0000-0000-0000-000000000004';
DELETE FROM public.mb_artist WHERE mbid = '20000000-0000-0000-0000-000000000006';
SELECT pg_temp.replay();
SELECT pg_temp.check_first_releases('after pending releases changed again');
\connect :"home"
DROP DATABASE "ts-nntunev2-folding-db";

CREATE DATABASE "ts-nntunev2-edge-db";
\connect "ts-nntunev2-edge-db"
\ir ../../../migrations/0001_mb_mirror.sql
\ir ../../../migrations/0014_mb_import_resume_dlq.sql
\ir ../../../migrations/0016_mb_track.sql
\ir ../../../migrations/0030_mb_mirror_w6b.sql
\ir ../../../migrations/0064_mb_cc0_refresh_state.sql
\ir ../../../migrations/0065_mb_mirror_slim.sql
\ir ../../../migrations/0105_mb_track_title.sql
CREATE EXTENSION roaringbitmap WITH SCHEMA public;
INSERT INTO public.mb_cc0_refresh_state
    (singleton, sequence, schema_sequence, published_at, snapshot_sha256)
VALUES (true, 100, 31, '2026-01-01T00:00:00Z', repeat('a', 64));

-- Singleton page with an empty title.
INSERT INTO public.mb_release (mbid, artist_mbid, title) VALUES
    ('f0000000-0000-0000-0001-000000000001', NULL, '');
\ir ../prune-mirror.sql
DO $$
DECLARE
    wanted text;
BEGIN
    IF (SELECT exact_titles = ARRAY[''] AND exact_artist_names = ARRAY['']
        FROM mb_pruned.mb_release_rank_pages WHERE page = 0) IS NOT TRUE THEN
        RAISE EXCEPTION 'singleton empty title page did not store exact label arrays';
    END IF;
    FOREACH wanted IN ARRAY ARRAY['', '%', '_', '%a%'] LOOP
        IF (SELECT jsonb_agg(to_jsonb(r) ORDER BY r.place) FROM mb_pruned.mb_release_first(wanted, 20) WITH ORDINALITY AS r(mbid, title, artist_name, year, place))
           IS DISTINCT FROM (SELECT jsonb_agg(to_jsonb(r) ORDER BY r.place) FROM (
               SELECT r.mbid, r.title, a.name AS artist_name, r.year, row_number() OVER (ORDER BY length(r.title), r.title, r.mbid) AS place
               FROM public.mb_release r LEFT JOIN public.mb_artist a ON a.mbid = r.artist_mbid
               WHERE r.title ILIKE wanted OR a.name ILIKE wanted ORDER BY place LIMIT 20
           ) r) THEN
            RAISE EXCEPTION 'singleton empty title mismatch for %', wanted;
        END IF;
    END LOOP;
END $$;

-- 257 releases where the 257th sits alone on page 1 with an empty artist name.
DROP SCHEMA mb_pruned CASCADE;
TRUNCATE public.mb_release, public.mb_artist CASCADE;
INSERT INTO public.mb_artist (mbid, name) VALUES
    ('20000000-0000-0000-0000-000000000099', '');
INSERT INTO public.mb_release (mbid, title)
SELECT ('10000000-0000-0000-0000-' || lpad(slot::text, 12, '0'))::uuid, 'Pad ' || lpad(slot::text, 3, '0')
FROM generate_series(1, 256) slot;
INSERT INTO public.mb_release (mbid, artist_mbid, title) VALUES
    ('f0000000-0000-0000-0000-000000000257', '20000000-0000-0000-0000-000000000099', 'ZZZZ Singleton Empty Artist');
\ir ../prune-mirror.sql
DO $$
DECLARE
    wanted text;
BEGIN
    IF (SELECT exact_titles IS NULL AND exact_artist_names IS NULL
        FROM mb_pruned.mb_release_rank_pages WHERE page = 0) IS NOT TRUE THEN
        RAISE EXCEPTION 'clean page 0 unexpectedly stored exact label arrays';
    END IF;
    IF (SELECT exact_titles IS NULL AND exact_artist_names = ARRAY['']
        FROM mb_pruned.mb_release_rank_pages WHERE page = 1) IS NOT TRUE THEN
        RAISE EXCEPTION 'singleton empty artist page 1 did not store exact_artist_names';
    END IF;
    FOREACH wanted IN ARRAY ARRAY['', '%', '%zzzz%', '%pad%'] LOOP
        IF (SELECT jsonb_agg(to_jsonb(r) ORDER BY r.place) FROM mb_pruned.mb_release_first(wanted, 20) WITH ORDINALITY AS r(mbid, title, artist_name, year, place))
           IS DISTINCT FROM (SELECT jsonb_agg(to_jsonb(r) ORDER BY r.place) FROM (
               SELECT r.mbid, r.title, a.name AS artist_name, r.year, row_number() OVER (ORDER BY length(r.title), r.title, r.mbid) AS place
               FROM public.mb_release r LEFT JOIN public.mb_artist a ON a.mbid = r.artist_mbid
               WHERE r.title ILIKE wanted OR a.name ILIKE wanted ORDER BY place LIMIT 20
           ) r) THEN
            RAISE EXCEPTION '257-release empty artist mismatch for %', wanted;
        END IF;
    END LOOP;
    BEGIN
        UPDATE mb_pruned.mb_release_rank_pages SET exact_artist_names = NULL WHERE page = 1;
        RAISE EXCEPTION 'clearing exact_artist_names on singleton empty page was allowed';
    EXCEPTION WHEN check_violation THEN
        NULL;
    END;
    BEGIN
        UPDATE mb_pruned.mb_release_rank_pages SET exact_artist_names = ARRAY['wrong'] WHERE page = 1;
        RAISE EXCEPTION 'mismatched exact_artist_names on singleton empty page was allowed';
    EXCEPTION WHEN check_violation THEN
        NULL;
    END;
    BEGIN
        UPDATE mb_pruned.mb_release_rank_pages SET exact_artist_names = ARRAY[NULL::text] WHERE page = 1;
        RAISE EXCEPTION 'NULL element in exact_artist_names was allowed';
    EXCEPTION WHEN check_violation THEN
        NULL;
    END;
END $$;

-- Singleton page with a U+0001 title.
DROP SCHEMA mb_pruned CASCADE;
TRUNCATE public.mb_release, public.mb_artist CASCADE;
INSERT INTO public.mb_release (mbid, artist_mbid, title) VALUES
    ('f0000000-0000-0000-0001-000000000004', NULL, chr(1));
\ir ../prune-mirror.sql
DO $$
DECLARE
    wanted text;
BEGIN
    FOREACH wanted IN ARRAY ARRAY['%' || chr(1) || '%', '_', '', '%'] LOOP
        IF (SELECT jsonb_agg(to_jsonb(r) ORDER BY r.place) FROM mb_pruned.mb_release_first(wanted, 20) WITH ORDINALITY AS r(mbid, title, artist_name, year, place))
           IS DISTINCT FROM (SELECT jsonb_agg(to_jsonb(r) ORDER BY r.place) FROM (
               SELECT r.mbid, r.title, a.name AS artist_name, r.year, row_number() OVER (ORDER BY length(r.title), r.title, r.mbid) AS place
               FROM public.mb_release r LEFT JOIN public.mb_artist a ON a.mbid = r.artist_mbid
               WHERE r.title ILIKE wanted OR a.name ILIKE wanted ORDER BY place LIMIT 20
           ) r) THEN
            RAISE EXCEPTION 'singleton U+0001 title mismatch for %', wanted;
        END IF;
    END LOOP;
END $$;
\connect :"home"
DROP DATABASE "ts-nntunev2-edge-db";
