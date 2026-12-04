-- 0071: index the url side of the MusicBrainz mirror's url link tables (mirror target).
--
-- mb_artist_url.url_mbid and mb_recording_url.url_mbid reference mb_url ON
-- DELETE CASCADE (0030), but only the (entity, url, link_name) primary keys
-- index them. Each deleted mb_url row therefore scans both link tables to find
-- cascade rows. Live replay deletes urls inside one packet transaction with a
-- 300 s statement timeout; on the Rank 157 mirror (1.8M artist and 2.8M
-- recording links) a packet deleting ~74 urls exceeded it. With these indexes
-- the same packet applies in about 12 s. Plain CREATE INDEX: it runs inside
-- the tracked runner's transaction while the replay applier is stopped, and
-- blocks writes, not reads.
SET search_path = public, pg_catalog;

CREATE INDEX IF NOT EXISTS mb_artist_url_url_idx ON public.mb_artist_url (url_mbid);
CREATE INDEX IF NOT EXISTS mb_recording_url_url_idx ON public.mb_recording_url (url_mbid);
