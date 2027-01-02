-- One synthetic row for everything prune-mirror.sql packs, so each lookup in check_runtime_privileges.py finds something.
CREATE EXTENSION roaringbitmap WITH SCHEMA public;

INSERT INTO mb_cc0_refresh_state (singleton, sequence, schema_sequence, published_at, snapshot_sha256)
VALUES (true, 100, 31, '2026-01-01T00:00:00Z', repeat('a', 64));

\set id '\'00000000-0000-0000-0000-000000000001\''
\set other '\'00000000-0000-0000-0000-000000000002\''
INSERT INTO mb_artist (mbid, name, sort_name) VALUES (:id, 'Performer', 'Performer');
INSERT INTO mb_release_group (mbid, name, artist_mbid, type) VALUES (:id, 'Album', :id, 'Album');
INSERT INTO mb_release (mbid, title, artist_mbid, release_group_mbid) VALUES (:id, 'Album', :id, :id);
INSERT INTO mb_recording (mbid, release_mbid, title) VALUES (:id, :id, 'Track'), (:other, :id, 'Video');
INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES (:id, :id, 1, 1);
INSERT INTO mb_recording_isrc (recording_mbid, isrc) VALUES (:id, 'USAAA2600001');
INSERT INTO mb_recording_music_video (recording_a_mbid, recording_b_mbid) VALUES (:id, :other);
INSERT INTO mb_url (mbid, url) VALUES (:id, 'https://example.test/1');
INSERT INTO mb_artist_url (artist_mbid, url_mbid, link_name) VALUES (:id, :id, 'official homepage');
INSERT INTO mb_recording_url (recording_mbid, url_mbid, link_name, is_video) VALUES (:id, :id, 'streaming', true);
