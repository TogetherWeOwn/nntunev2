-- Synthetic catalogue for mirror_compact_postgres_tests.rs. prune-mirror.sql packs it and compact-delta.sql adds the overlay.
CREATE EXTENSION roaringbitmap WITH SCHEMA public;
CREATE FUNCTION pg_temp.id(kind text, n bigint) RETURNS uuid LANGUAGE sql IMMUTABLE
RETURN (kind || '0000000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid;
CREATE FUNCTION pg_temp.isrc(n bigint) RETURNS text LANGUAGE sql IMMUTABLE
RETURN 'GBFIX' || lpad(n::text, 7, '0');

ALTER TABLE mb_cc0_refresh_state ADD COLUMN filled_sequence bigint;
INSERT INTO mb_cc0_refresh_state
    (singleton, sequence, schema_sequence, published_at, snapshot_sha256, filled_sequence)
VALUES (true, 100, 31, '2026-01-01T00:00:00Z', repeat('a', 64), 100);
INSERT INTO mb_artist (mbid, name) VALUES
    (pg_temp.id('a', 1), 'Fixture Band'), (pg_temp.id('a', 2), 'Bare Duo'),
    (pg_temp.id('a', 3), 'Prolific Band'), (pg_temp.id('a', 4), 'Many Takes'), (pg_temp.id('a', 5), 'BARE DUO'),
    ('89ad4ac3-39f7-470e-963a-56509c546377', 'Various Artists');
INSERT INTO mb_artist (mbid, name) SELECT pg_temp.id('a', n), 'Common Name' FROM generate_series(101, 121) n;
INSERT INTO mb_release_group (mbid, name) SELECT pg_temp.id('9', n), 'Group' FROM generate_series(1, 4) n;

-- 1 to 4 are editions of one album: 2 is the same edition as 1, 3 a remaster, and 4 swaps the
-- first two songs. 5 is a compilation, 6 has no artist, 7 has no ISRC and 8 is a single.
-- 13 is a compilation whose barcode sorts before those of 14 and 15, two editions of one album.
INSERT INTO mb_release (mbid, artist_mbid, title, year, release_group_mbid) VALUES
    (pg_temp.id('e', 1), pg_temp.id('a', 1), 'Night Drive', 2001, pg_temp.id('9', 1)),
    (pg_temp.id('e', 2), pg_temp.id('a', 1), 'Night Drive', 2001, pg_temp.id('9', 1)),
    (pg_temp.id('e', 3), pg_temp.id('a', 1), 'Night Drive', 2011, pg_temp.id('9', 1)),
    (pg_temp.id('e', 4), pg_temp.id('a', 1), 'Night Drive (Deluxe)', 2001, pg_temp.id('9', 1)),
    (pg_temp.id('e', 5), '89ad4ac3-39f7-470e-963a-56509c546377', 'City Hits', 2005, NULL),
    (pg_temp.id('e', 6), NULL, 'Uncredited', NULL, NULL),
    (pg_temp.id('e', 7), pg_temp.id('a', 2), 'Bare', NULL, NULL),
    (pg_temp.id('e', 8), pg_temp.id('a', 1), 'Song', 2001, pg_temp.id('9', 2)),
    (pg_temp.id('e', 9), pg_temp.id('a', 2), 'Endless', NULL, NULL),
    (pg_temp.id('e', 10), pg_temp.id('a', 4), 'Takes', NULL, NULL),
    (pg_temp.id('e', 11), pg_temp.id('a', 3), 'First', NULL, NULL),
    (pg_temp.id('e', 12), pg_temp.id('a', 101), 'Common', NULL, NULL),
    (pg_temp.id('e', 13), '89ad4ac3-39f7-470e-963a-56509c546377', 'Road Hits', 2003, NULL),
    (pg_temp.id('e', 14), pg_temp.id('a', 1), 'Day Drive', 2002, pg_temp.id('9', 4)),
    (pg_temp.id('e', 15), pg_temp.id('a', 1), 'Day Drive', 2002, pg_temp.id('9', 4)),
    (pg_temp.id('e', 16), pg_temp.id('a', 5), 'Alone', NULL, NULL);
INSERT INTO mb_release (mbid, artist_mbid, title)
SELECT md5('prolific' || n)::uuid, pg_temp.id('a', 3), 'More' FROM generate_series(1, 1000) n;
INSERT INTO mb_release (mbid, artist_mbid, title, release_group_mbid)
SELECT pg_temp.id('e', n), pg_temp.id('a', 1), 'Crowded', pg_temp.id('9', 3) FROM generate_series(1000, 1201) n;
INSERT INTO mb_release_barcode (release_mbid, barcode)
SELECT pg_temp.id('e', n), '00602577' || lpad(n::text, 6, '0')
FROM unnest(ARRAY[1, 2, 3, 4, 5, 6, 8, 13, 14, 15, 1201] || ARRAY(SELECT generate_series(1000, 1012))) n;

INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms) VALUES
    (pg_temp.id('c', 1), pg_temp.id('e', 1), 'Intro', 60000),
    (pg_temp.id('c', 2), pg_temp.id('e', 1), 'Song', 200000),
    (pg_temp.id('c', 3), pg_temp.id('e', 1), 'Song', 200500),
    (pg_temp.id('c', 4), pg_temp.id('e', 1), 'Outro', 90000),
    (pg_temp.id('c', 5), pg_temp.id('e', 4), 'Bonus', 120000),
    (pg_temp.id('c', 6), pg_temp.id('e', 1), 'Lost Take', 130000),
    (pg_temp.id('c', 7), pg_temp.id('e', 5), 'Guest Song', 140000),
    (pg_temp.id('c', 8), pg_temp.id('e', 6), 'Nobody', 150000),
    (pg_temp.id('c', 9), pg_temp.id('e', 8), 'Twin', 160000),
    (pg_temp.id('c', 10), pg_temp.id('e', 8), 'Twin', 170000),
    (pg_temp.id('c', 11), pg_temp.id('e', 7), 'Skit', 10000),
    (pg_temp.id('c', 12), pg_temp.id('e', 7), 'Skit', 20000),
    (pg_temp.id('c', 13), pg_temp.id('e', 7), 'End', 30000),
    (pg_temp.id('c', 14), NULL, 'Loose', 180000),
    (pg_temp.id('c', 15), pg_temp.id('e', 1), 'Hidden', 5000),
    (pg_temp.id('c', 16), pg_temp.id('e', 11), 'Only Song', 100000),
    (pg_temp.id('c', 17), pg_temp.id('e', 12), 'Common Song', 100000),
    (pg_temp.id('c', 18), pg_temp.id('e', 1199), 'Near', 100000),
    (pg_temp.id('c', 19), pg_temp.id('e', 1201), 'Far', 100000),
    (pg_temp.id('c', 20), pg_temp.id('e', 7), 'Coda', 40000),
    (pg_temp.id('c', 21), pg_temp.id('e', 15), 'Detour', 110000),
    (pg_temp.id('c', 22), pg_temp.id('e', 15), 'Unmarked', 115000),
    (pg_temp.id('c', 23), pg_temp.id('e', 16), 'Solo', 175000);
INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms)
SELECT pg_temp.id('c', n), pg_temp.id('e', 10), 'Take', n * 10000 FROM generate_series(101, 151) n;
INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms)
SELECT pg_temp.id('c', n), pg_temp.id('e', 9), 'Loop', 1000 FROM generate_series(201, 401) n;

INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no)
SELECT pg_temp.id('e', release), pg_temp.id('c', recording), medium, track FROM (VALUES
    (1, 15, 1, 0), (1, 1, 1, 1), (1, 2, 1, 2), (1, 3, 2, 1), (1, 4, 2, 2),
    (2, 15, 1, 0), (2, 1, 1, 1), (2, 2, 1, 2), (2, 3, 2, 1), (2, 4, 2, 2),
    (3, 15, 1, 0), (3, 1, 1, 1), (3, 2, 1, 2), (3, 3, 2, 1), (3, 4, 2, 2),
    (4, 2, 1, 1), (4, 1, 1, 2), (4, 5, 1, 3),
    (5, 2, 1, 1), (5, 7, 1, 2), (6, 8, 1, 1), (7, 11, 1, 1), (7, 12, 1, 2), (7, 13, 1, 3), (7, 20, 2, 1),
    (8, 2, 1, 1), (8, 7, 1, 2), (8, 9, 1, 3), (8, 10, 1, 4),
    (11, 16, 1, 1), (12, 17, 1, 1), (1199, 18, 1, 1), (1201, 19, 1, 1), (1201, 18, 1, 2),
    (13, 21, 1, 1), (13, 22, 1, 2), (14, 21, 1, 1), (14, 22, 1, 2), (15, 21, 1, 1), (15, 22, 1, 2),
    (16, 23, 1, 1)
) t(release, recording, medium, track);
INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no)
SELECT pg_temp.id('e', 10), pg_temp.id('c', n), 1, n - 100 FROM generate_series(101, 151) n
UNION ALL SELECT pg_temp.id('e', 9), pg_temp.id('c', n), 1, n - 200 FROM generate_series(201, 401) n;

UPDATE mb_track SET title = 'Printed opening'
WHERE release_mbid = pg_temp.id('e', 7) AND medium_no = 1 AND track_no = 1;
UPDATE mb_cc0_refresh_state SET titles_sequence = sequence;

-- Recording n has ISRC n, except 22 and 23. Recordings 9 and 10 share one, and 14 has more than are read.
-- 15 sits at position 0 of an album, so its ISRC is not one of the album's.
INSERT INTO mb_recording_isrc (recording_mbid, isrc)
SELECT pg_temp.id('c', n), pg_temp.isrc(n)
FROM unnest(ARRAY[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 15, 18, 19, 21] || ARRAY(SELECT generate_series(101, 151))) n
UNION ALL SELECT pg_temp.id('c', n), pg_temp.isrc(90) FROM unnest(ARRAY[9, 10]) n
UNION ALL SELECT pg_temp.id('c', 14), pg_temp.isrc(n) FROM generate_series(1401, 1421) n;

-- Stands in for the API's mirror login, which cannot open mb_pruned before activation.
CREATE ROLE fulfilment_reader;
GRANT SELECT ON ALL TABLES IN SCHEMA public TO fulfilment_reader;
