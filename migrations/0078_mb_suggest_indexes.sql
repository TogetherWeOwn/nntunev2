-- 0078: covering prefix indexes for search typeahead (mirror target).
--
-- A suggest query ranks every name that starts with what was typed, and those
-- rows are scattered across the search views, so a new prefix read hundreds to
-- thousands of heap blocks from disk. These indexes carry every column the
-- query reads, in name order, so it never visits the heap. `name` and `title`
-- are repeated as plain columns because an expression key alone does not allow
-- an index-only scan. The narrow 0077 prefix indexes stay for /v1/search.
-- Rollback is a forward migration dropping the three indexes.
SET search_path = public, pg_catalog;

CREATE INDEX IF NOT EXISTS mb_search_artist_suggest_idx
    ON public.mb_search_artist (lower(name) text_pattern_ops)
    INCLUDE (name, releases, mbid);
CREATE INDEX IF NOT EXISTS mb_search_album_suggest_idx
    ON public.mb_search_album (lower(name) text_pattern_ops)
    INCLUDE (name, releases, mbid, artist_name, type);
CREATE INDEX IF NOT EXISTS mb_search_track_suggest_idx
    ON public.mb_search_track (lower(title) text_pattern_ops)
    INCLUDE (title, pop, mbid, artist_name, release_mbid, release_group_mbid);

-- An index-only scan still reads the heap for pages not yet vacuumed, and a
-- concurrent refresh changes far less than the default 20% that triggers one.
ALTER MATERIALIZED VIEW public.mb_search_artist
    SET (autovacuum_vacuum_scale_factor = 0.01, autovacuum_vacuum_insert_scale_factor = 0.01);
ALTER MATERIALIZED VIEW public.mb_search_album
    SET (autovacuum_vacuum_scale_factor = 0.01, autovacuum_vacuum_insert_scale_factor = 0.01);
ALTER MATERIALIZED VIEW public.mb_search_track
    SET (autovacuum_vacuum_scale_factor = 0.01, autovacuum_vacuum_insert_scale_factor = 0.01);
