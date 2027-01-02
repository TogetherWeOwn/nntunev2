-- Synthetic catalogue for catalogue_compact_postgres_tests.rs. prune-mirror.sql packs it and compact-delta.sql adds the overlay.
CREATE EXTENSION roaringbitmap WITH SCHEMA public;

INSERT INTO mb_cc0_refresh_state (singleton, sequence, schema_sequence, published_at, snapshot_sha256)
VALUES (true, 100, 31, '2026-01-01T00:00:00Z', repeat('a', 64));
INSERT INTO mb_artist (mbid, name, sort_name, type, country) VALUES
    ('a0000000-0000-0000-0000-000000000001', 'Performer', 'Performer', 'Person', 'US'),
    ('a0000000-0000-0000-0000-000000000002', '100% Été', 'Été, 100%', NULL, NULL),
    ('a0000000-0000-0000-0000-000000000003', 'Bulk Band', 'Bulk Band', 'Group', 'GB'),
    ('89ad4ac3-39f7-470e-963a-56509c546377', 'Various Artists', 'Various Artists', 'Other', NULL);
INSERT INTO mb_release_group (mbid, name, artist_mbid, type) VALUES
    ('90000000-0000-0000-0000-000000000001', 'Album', 'a0000000-0000-0000-0000-000000000001', 'Album'),
    ('90000000-0000-0000-0000-000000000002', 'Single', 'a0000000-0000-0000-0000-000000000001', 'Single');

-- 1 and 2 are editions of one album, 3 has no tracks, 5 has no artist and 9 is a compilation.
INSERT INTO mb_release (mbid, title, artist_mbid, release_type, year, release_group_mbid) VALUES
    ('00000000-0000-0000-0000-000000000001', 'Album', 'a0000000-0000-0000-0000-000000000001', 'Album', 1999, '90000000-0000-0000-0000-000000000001'),
    ('00000000-0000-0000-0000-000000000002', 'Album (Reissue)', 'a0000000-0000-0000-0000-000000000001', 'Album', 2005, '90000000-0000-0000-0000-000000000001'),
    ('00000000-0000-0000-0000-000000000003', 'No known tracks', 'a0000000-0000-0000-0000-000000000002', NULL, NULL, NULL),
    ('80000000-0000-0000-0000-000000000004', 'Live 100%_Été', 'a0000000-0000-0000-0000-000000000002', 'Live', 2010, NULL),
    ('ffff0000-0000-0000-0000-000000000005', 'Uncredited', NULL, 'Album', 2011, NULL),
    ('00000000-0000-0000-0000-000000000006', 'Box Set', 'a0000000-0000-0000-0000-000000000003', 'Album', 2012, NULL),
    ('00000000-0000-0000-0000-000000000007', 'Single', 'a0000000-0000-0000-0000-000000000001', 'Single', 1998, '90000000-0000-0000-0000-000000000002'),
    ('c0000000-0000-0000-0000-000000000009', 'Compilation', '89ad4ac3-39f7-470e-963a-56509c546377', 'Compilation', 2001, NULL);
-- More hits than one search answers, all with one title.
INSERT INTO mb_release (mbid, title, artist_mbid, year)
SELECT ('d0000000-0000-0000-0000-' || lpad(n::text, 12, '0'))::uuid, 'Same Name',
       'a0000000-0000-0000-0000-000000000003', 1900 + n
FROM generate_series(1, 30) n;
-- More matches for one word than the row search ranks. Its first page is the last 20 releases of the artist.
INSERT INTO mb_artist (mbid, name) VALUES ('a0000000-0000-0000-0000-000000000005', 'Encore');
INSERT INTO mb_release (mbid, title, artist_mbid, year)
SELECT ('e0000000-0000-0000-0000-' || lpad(n::text, 12, '0'))::uuid,
       CASE WHEN n <= 600 THEN 'Encore Evening ' WHEN n <= 980 THEN 'Interlude ' ELSE 'Z' END || n,
       CASE WHEN n > 600 THEN 'a0000000-0000-0000-0000-000000000005'::uuid END, 2000
FROM generate_series(1, 1000) n;

-- Track search indexes groups with at least five releases.
UPDATE mb_release SET release_group_mbid = '90000000-0000-0000-0000-000000000001'
WHERE title = 'Same Name' AND year BETWEEN 1901 AND 1903;

-- The shortest title comes first in the rows but last in its packed page.
INSERT INTO mb_artist (mbid, name) VALUES ('a0000000-0000-0000-0000-000000000004', '北極星');
INSERT INTO mb_release (mbid, title, artist_mbid) VALUES
    ('ee000000-0000-0000-0000-000000000201', '向日葵', 'a0000000-0000-0000-0000-000000000004');
INSERT INTO mb_release (mbid, title, artist_mbid)
SELECT ('ee000000-0000-0000-0000-' || lpad(n::text, 12, '0'))::uuid,
       '向日葵 ' || n, 'a0000000-0000-0000-0000-000000000004'
FROM generate_series(1, 200) n;

INSERT INTO mb_recording (mbid, release_mbid, title, track_no, duration_ms) VALUES
    ('10000000-0000-0000-0000-000000000001', '00000000-0000-0000-0000-000000000001', 'Track', 0, 1000),
    ('10000000-0000-0000-0000-000000000002', '00000000-0000-0000-0000-000000000001', '🔴', 1, 2000),
    ('10000000-0000-0000-0000-000000000003', '80000000-0000-0000-0000-000000000004', 'Amélie (Live)', 2, NULL),
    ('10000000-0000-0000-0000-000000000004', NULL, 'Unreleased', NULL, 4000),
    ('ffff0000-0000-0000-0000-000000000005', '0ff00000-0000-0000-0000-000000000000', 'Track', 1, 5000),
    ('10000000-0000-0000-0000-000000000006', 'c0000000-0000-0000-0000-000000000009', 'Collected', 1, 6000),
    ('10000000-0000-0000-0000-000000000007', 'c0000000-0000-0000-0000-000000000009', 'Exclusive', 2, 7000),
    ('10000000-0000-0000-0000-000000000008', NULL, 'Unlinked', NULL, 8000);
INSERT INTO mb_recording (mbid, release_mbid, title, track_no, duration_ms)
SELECT ('b0000000-0000-0000-0000-' || lpad(n::text, 12, '0'))::uuid,
       '00000000-0000-0000-0000-000000000006', 'Part ' || n, n, n * 1000
FROM generate_series(1, 48) n;
INSERT INTO mb_recording_display_title VALUES ('10000000-0000-0000-0000-000000000002', 'Red Bar');

INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES
    ('00000000-0000-0000-0000-000000000001', '10000000-0000-0000-0000-000000000001', 1, 0),
    ('00000000-0000-0000-0000-000000000001', '10000000-0000-0000-0000-000000000002', 1, 1),
    ('00000000-0000-0000-0000-000000000001', '10000000-0000-0000-0000-000000000006', 1, 2),
    ('00000000-0000-0000-0000-000000000001', '10000000-0000-0000-0000-000000000008', 1, 3),
    ('00000000-0000-0000-0000-000000000002', '10000000-0000-0000-0000-000000000001', 2, 1),
    ('00000000-0000-0000-0000-000000000002', '10000000-0000-0000-0000-000000000001', 1, 1),
    ('00000000-0000-0000-0000-000000000002', '10000000-0000-0000-0000-000000000002', 1, 2),
    ('80000000-0000-0000-0000-000000000004', '10000000-0000-0000-0000-000000000003', 2, 1),
    ('80000000-0000-0000-0000-000000000004', '10000000-0000-0000-0000-000000000003', 1, 2),
    ('80000000-0000-0000-0000-000000000004', '10000000-0000-0000-0000-000000000002', 1, 1),
    ('ffff0000-0000-0000-0000-000000000005', 'ffff0000-0000-0000-0000-000000000005', 1, 1),
    ('00000000-0000-0000-0000-000000000007', '10000000-0000-0000-0000-000000000006', 1, 1),
    ('00000000-0000-0000-0000-000000000007', '10000000-0000-0000-0000-000000000008', 1, 2),
    ('c0000000-0000-0000-0000-000000000009', '10000000-0000-0000-0000-000000000006', 1, 1),
    ('c0000000-0000-0000-0000-000000000009', '10000000-0000-0000-0000-000000000007', 1, 2);
INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no)
SELECT '00000000-0000-0000-0000-000000000006', mbid, 1 + track_no / 25, track_no % 25
FROM mb_recording WHERE release_mbid = '00000000-0000-0000-0000-000000000006';

-- Only the 201st occurrence gives this recording a second credited release group.
INSERT INTO mb_recording (mbid, title) VALUES ('10000000-0000-0000-0000-000000000009', 'Repeated');
INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no)
SELECT '00000000-0000-0000-0000-000000000002', '10000000-0000-0000-0000-000000000009', 3, n
FROM generate_series(1, 200) n;
INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no)
VALUES ('00000000-0000-0000-0000-000000000007', '10000000-0000-0000-0000-000000000009', 1, 3);

-- Track listings show the printed title, while recording requests use the recording title.
UPDATE mb_track SET title = 'Track (radio edit)' WHERE recording_mbid = '10000000-0000-0000-0000-000000000001';

-- Each recording on release a is credited to two performers one release apart, so leaving out any credit can name
-- the wrong one. 'Fewer' has the earlier releases, so it also wins a tie. The release IDs follow the row order.
INSERT INTO mb_artist (mbid, name) VALUES
    ('a1000000-0000-0000-0000-000000000004', 'Fewer'),
    ('a1000000-0000-0000-0000-000000000005', 'More');
INSERT INTO mb_release (mbid, title, artist_mbid)
VALUES ('c0000000-0000-0000-0000-00000000000a', 'Counted', '89ad4ac3-39f7-470e-963a-56509c546377');
CREATE TEMP TABLE counted AS
SELECT c.credits, o.name AS row_order, n,
       ('f0000000-0000-0000-0000-' || lpad(dense_rank() OVER (ORDER BY c.credits, o.name)::text, 12, '0'))::uuid AS recording,
       row_number() OVER (ORDER BY c.credits, o.name,
                          CASE o.name WHEN 'rising' THEN n WHEN 'falling' THEN -n ELSE hashint4(n) END) AS place
FROM (VALUES (199), (200), (201), (1000)) c(credits)
CROSS JOIN (VALUES ('rising'), ('falling'), ('mixed')) o(name)
CROSS JOIN LATERAL generate_series(1, c.credits) n;
ALTER TABLE counted ADD release uuid;
UPDATE counted SET release = ('e' || lpad(to_hex(place * 64), 7, '0') || '-0000-0000-0000-' || lpad(n::text, 12, '0'))::uuid;
INSERT INTO mb_recording (mbid, title) SELECT DISTINCT recording, credits || ' ' || row_order FROM counted;
INSERT INTO mb_release (mbid, title, artist_mbid, year)
SELECT release, 'Counted', CASE WHEN n < credits / 2.0 THEN 'a1000000-0000-0000-0000-000000000004'
                                ELSE 'a1000000-0000-0000-0000-000000000005' END::uuid, 1000 + n
FROM counted ORDER BY place;
INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no)
SELECT release, recording, 1, 1 FROM counted ORDER BY place;
INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no)
SELECT 'c0000000-0000-0000-0000-00000000000a', recording, 1, row_number() OVER (ORDER BY recording)
FROM (SELECT DISTINCT recording FROM counted) r;

-- How one performer is chosen over another. 'Single groups' has two artists on several releases of one group each.
-- The other two tie on release groups: in 'Earlier' the higher artist ID has the earlier year, in 'Lower ID' the
-- years tie too.
INSERT INTO mb_release (mbid, title, artist_mbid)
VALUES ('c0000000-0000-0000-0000-00000000000b', 'Chosen', '89ad4ac3-39f7-470e-963a-56509c546377');
INSERT INTO mb_recording (mbid, title) VALUES
    ('f1000000-0000-0000-0000-000000000001', 'Single groups'),
    ('f1000000-0000-0000-0000-000000000002', 'Earlier'),
    ('f1000000-0000-0000-0000-000000000003', 'Lower ID');
INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no)
SELECT 'c0000000-0000-0000-0000-00000000000b', mbid, 1, right(mbid::text, 1)::smallint
FROM mb_recording WHERE mbid::text LIKE 'f1%';
CREATE TEMP TABLE chosen (n integer, recording integer, artist integer, year integer, release_group integer);
INSERT INTO chosen VALUES
    (1, 1, 5, 1990, 1), (2, 1, 5, 1991, 1), (3, 1, 4, 1992, 2), (4, 1, 4, 1993, 2),
    (5, 2, 5, 1990, NULL), (6, 2, 5, 1999, NULL), (7, 2, 4, 1991, NULL), (8, 2, 4, 1992, NULL),
    (9, 3, 5, 1990, NULL), (10, 3, 5, 1991, NULL), (11, 3, 4, 1990, NULL), (12, 3, 4, 1999, NULL);
INSERT INTO mb_release (mbid, title, artist_mbid, year, release_group_mbid)
SELECT ('f1000000-0000-0000-0001-' || lpad(n::text, 12, '0'))::uuid, 'Chosen',
       ('a1000000-0000-0000-0000-00000000000' || artist)::uuid, year,
       ('90000000-0000-0000-0000-00000000000' || release_group)::uuid
FROM chosen ORDER BY n;
INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no)
SELECT ('f1000000-0000-0000-0001-' || lpad(n::text, 12, '0'))::uuid,
       ('f1000000-0000-0000-0000-00000000000' || recording)::uuid, 1, 1
FROM chosen ORDER BY n;

INSERT INTO mb_recording_isrc (recording_mbid, isrc) VALUES
    ('10000000-0000-0000-0000-000000000001', 'USABC2400001'),
    ('ffff0000-0000-0000-0000-000000000005', 'USABC2400001'),
    ('10000000-0000-0000-0000-000000000001', 'USABC2400002'),
    ('10000000-0000-0000-0000-000000000003', 'GBXYZ9900003');

UPDATE mb_cc0_refresh_state SET titles_sequence = sequence;
UPDATE mb_release SET disambiguation = 'First pressing'
WHERE mbid = '00000000-0000-0000-0000-000000000001';
UPDATE mb_track SET title = 'Printed version'
WHERE release_mbid = '00000000-0000-0000-0000-000000000002' AND medium_no = 2 AND track_no = 1;

-- Stands in for the API's mirror login, which cannot open mb_pruned before activation.
CREATE ROLE compact_reader;
GRANT SELECT ON ALL TABLES IN SCHEMA public TO compact_reader;
