-- 0105: the MusicBrainz track title where it differs from its recording's
-- title (mirror target). Editions credit the same recording under different
-- names ("Shaved Women (John Peel session 28/3/79)"), and only the track
-- carries that name. NULL means the track shows its recording's title.
-- The importer and live replay write it. Rows that exist when this applies stay
-- NULL until replay publishes every title in one checkpointed transaction.
-- The column is nullable with no default, so adding it neither rewrites nor
-- scans mb_track, and applying the file again changes nothing. The protected
-- mirror modes refuse any mirror whose schema differs from the reviewed pins.
-- Rollback keeps the column and clears the titles
-- (containers/mb-import/README.md).
SET search_path = public, pg_catalog;

ALTER TABLE public.mb_track ADD COLUMN IF NOT EXISTS title TEXT;
