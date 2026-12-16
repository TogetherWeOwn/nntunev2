-- 0105: the MusicBrainz track title where it differs from its recording's
-- title (mirror target). Editions credit the same recording under different
-- names ("Shaved Women (John Peel session 28/3/79)"), and only the track
-- carries that name. NULL means the track shows its recording's title.
-- The importer and live replay write it. Rows that exist when this applies stay
-- NULL until replay publishes every title in one checkpointed transaction.
-- The column is nullable with no default, and the check is NOT VALID, so the
-- statement neither rewrites nor scans mb_track. Every existing row is NULL.
-- Rollback is a forward migration dropping the column.
SET search_path = public, pg_catalog;

ALTER TABLE public.mb_track ADD COLUMN title TEXT,
    ADD CONSTRAINT mb_track_title_check CHECK (title <> '') NOT VALID;
