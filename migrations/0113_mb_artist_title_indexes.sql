-- 0113: two indexes (mirror target), so album search finds an album of one
-- release, which mb_search_album (0077) leaves out, by the artist a search
-- names with its title ("world vud rac hits", `artist:rac hits`). The first
-- reads the first 20 artists with a name, or with a name that starts with the
-- text, in its order; the second then reads each such artist's first 20
-- release groups whose title starts with the rest of the text. Both keys use
-- the first 200 characters of the name, lowercased, in byte order (COLLATE
-- "C") like 0112's, so a prefix is a range read in name order. The plain
-- CREATE INDEX blocks replay writes, not reads, while it builds.
-- Rollback: deploy the API before this change, then a forward migration drops
-- the indexes. An API that reads them without the indexes scans mb_artist.
SET search_path = public, pg_catalog;

CREATE INDEX IF NOT EXISTS mb_artist_name_prefix_idx
    ON public.mb_artist ((lower(left(name, 200)) COLLATE "C")) INCLUDE (mbid);

CREATE INDEX IF NOT EXISTS mb_release_group_artist_title_idx
    ON public.mb_release_group (artist_mbid, (lower(left(name, 200)) COLLATE "C"));
