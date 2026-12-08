-- 0080: covering index for the artist page's release reads (mirror target).
--
-- The artist page reads every release of one artist for its album list and
-- its candidate tracks. Those rows are scattered across the table, so a
-- prolific artist's first visit reads over a thousand heap blocks from disk.
-- This index keeps one artist's releases together and carries every column
-- those reads use, so they never visit the heap. It is not UNIQUE and holds
-- no free-text column, so a replayed row cannot exceed the btree row limit.
-- The narrow mb_release_artist_idx stays.
-- Rollback is a forward migration dropping the index.
SET search_path = public, pg_catalog;

CREATE INDEX IF NOT EXISTS mb_release_artist_covering_idx
    ON public.mb_release (artist_mbid)
    INCLUDE (release_group_mbid, year, release_type, mbid);

-- An index-only scan still reads the heap for pages not yet vacuumed.
ALTER TABLE public.mb_release
    SET (autovacuum_vacuum_scale_factor = 0.01, autovacuum_vacuum_insert_scale_factor = 0.01);
