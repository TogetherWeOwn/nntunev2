-- Synthetic catalogue for compact_postgres_tests.rs. prune-mirror.sql packs it.
CREATE EXTENSION roaringbitmap WITH SCHEMA public;

INSERT INTO mb_cc0_refresh_state (singleton, sequence, schema_sequence, published_at, snapshot_sha256, revision, titles_sequence)
VALUES (true, 100, 31, '2026-01-01T00:00:00Z', repeat('a', 64), 1, 100);

-- The hash spreads one kind over many pages. The last twelve digits are n.
CREATE FUNCTION pg_temp.id(kind text, n bigint) RETURNS uuid LANGUAGE sql IMMUTABLE
RETURN (kind || left(md5(n::text), 7) || '-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid;

INSERT INTO mb_artist (mbid, name, sort_name, type, country) VALUES
    (pg_temp.id('a', 1), 'Nightfall', 'Nightfall', 'Person', 'US'),
    (pg_temp.id('a', 2), 'Nightfall Choir', 'Choir, Nightfall', 'Group', 'GB'),
    (pg_temp.id('a', 3), 'Été', 'Ete', NULL, NULL);
INSERT INTO mb_release_group (mbid, name, artist_mbid, type) VALUES
    (pg_temp.id('b', 1), 'Nightfall', pg_temp.id('a', 1), 'Album'),
    (pg_temp.id('b', 2), 'No releases', NULL, NULL),
    (pg_temp.id('b', 3), 'Many editions', pg_temp.id('a', 2), 'Single');

-- 1 to 3 are editions of one album, 4 has no artist, group or tracks, and 5 is a long box set.
INSERT INTO mb_release (mbid, artist_mbid, title, release_type, year, caa_url, release_group_mbid) VALUES
    (pg_temp.id('e', 1), pg_temp.id('a', 1), 'Nightfall', 'Album', 1999,
     'https://coverartarchive.org/release/' || pg_temp.id('e', 1) || '/front-250', pg_temp.id('b', 1)),
    (pg_temp.id('e', 2), pg_temp.id('a', 1), 'Nightfall (Deluxe)', 'Album', 1999,
     'r2://nntunev2-art-prod/art/2', pg_temp.id('b', 1)),
    (pg_temp.id('e', 3), pg_temp.id('a', 1), 'Nightfall', 'Album', NULL, NULL, pg_temp.id('b', 1)),
    (pg_temp.id('e', 4), NULL, 'Night', NULL, NULL, NULL, NULL),
    (pg_temp.id('e', 5), pg_temp.id('a', 2), 'Box Set', 'Album', 2010, NULL, NULL);
INSERT INTO mb_release (mbid, artist_mbid, title, year, release_group_mbid)
SELECT pg_temp.id('e', n), pg_temp.id('a', 2), 'Edition ' || n % 7, 1990 + nullif(n % 5, 0), pg_temp.id('b', 3)
FROM generate_series(101, 1105) n;

-- 3 names a release the mirror does not hold. 5 is the video of 1, and 6 has more than 500.
INSERT INTO mb_recording (mbid, release_mbid, title, track_no, duration_ms) VALUES
    (pg_temp.id('c', 1), pg_temp.id('e', 1), 'Nightfall', 1, 1000),
    (pg_temp.id('c', 2), pg_temp.id('e', 1), 'Falling', 2, NULL),
    (pg_temp.id('c', 3), pg_temp.id('e', 99), 'Nightfall (Live)', 3, 3000),
    (pg_temp.id('c', 4), NULL, 'Unreleased', NULL, 4000),
    (pg_temp.id('c', 5), NULL, 'Nightfall (Video)', NULL, 1000),
    (pg_temp.id('c', 6), NULL, 'Often Filmed', NULL, 6000);
INSERT INTO mb_recording (mbid, release_mbid, title, track_no, duration_ms)
SELECT pg_temp.id('c', n), pg_temp.id('e', 5), 'Part ' || n, n, n * 1000 FROM generate_series(101, 1105) n;

INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES
    (pg_temp.id('e', 1), pg_temp.id('c', 1), 1, 1),
    (pg_temp.id('e', 1), pg_temp.id('c', 2), 1, 2),
    (pg_temp.id('e', 1), pg_temp.id('c', 3), 2, 1),
    (pg_temp.id('e', 1), pg_temp.id('c', 1), 2, 2),
    (pg_temp.id('e', 2), pg_temp.id('c', 2), 1, 1),
    (pg_temp.id('e', 2), pg_temp.id('c', 1), 1, 3);
UPDATE mb_track SET title = 'Nightfall (Printed)'
WHERE release_mbid = pg_temp.id('e', 1) AND medium_no = 1 AND track_no = 1;
INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no)
SELECT pg_temp.id('e', 5), pg_temp.id('c', n), n / 100, n % 100 FROM generate_series(101, 1105) n;

INSERT INTO mb_url (mbid, url)
SELECT pg_temp.id('d', n), 'https://example.test/' || n FROM generate_series(1, 620) n
UNION ALL SELECT pg_temp.id('d', 1000), 'https://example.test/3';
INSERT INTO mb_artist_url (artist_mbid, url_mbid, link_name)
SELECT pg_temp.id('a', 1), pg_temp.id('d', n), 'streaming' FROM generate_series(1, 105) n
UNION ALL SELECT pg_temp.id('a', 1), pg_temp.id('d', 50), 'official homepage';
INSERT INTO mb_recording_url (recording_mbid, url_mbid, link_name, is_video) VALUES
    (pg_temp.id('c', 1), pg_temp.id('d', 1), 'free streaming', false),
    (pg_temp.id('c', 1), pg_temp.id('d', 2), 'free streaming', true),
    (pg_temp.id('c', 5), pg_temp.id('d', 3), 'free streaming', true),
    (pg_temp.id('c', 5), pg_temp.id('d', 3), 'streaming', true),
    (pg_temp.id('c', 5), pg_temp.id('d', 1000), 'streaming', true);
INSERT INTO mb_recording_url (recording_mbid, url_mbid, link_name, is_video)
SELECT pg_temp.id('c', n), pg_temp.id('d', n), 'streaming', true FROM generate_series(101, 620) n;
INSERT INTO mb_recording_music_video (recording_a_mbid, recording_b_mbid)
SELECT least(a, b), greatest(a, b) FROM (
    SELECT pg_temp.id('c', 1) AS a, pg_temp.id('c', 5) AS b
    UNION ALL SELECT pg_temp.id('c', 6), pg_temp.id('c', n) FROM generate_series(101, 620) n
) pair;
INSERT INTO mb_recording_isrc (recording_mbid, isrc)
SELECT pg_temp.id('c', 1), 'GBAAA' || lpad(n::text, 7, '0') FROM generate_series(1, 105) n
UNION ALL SELECT pg_temp.id('c', 2), 'GBAAA0000001';

-- Stands in for the Worker's mirror login, which cannot open mb_pruned before activation.
CREATE ROLE worker_reader;
GRANT SELECT ON ALL TABLES IN SCHEMA public TO worker_reader;
