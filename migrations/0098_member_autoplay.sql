-- NNTune v2 migration 0098: the member's Autoplay choice.
--
-- `autoplay` is true when a queue that runs out keeps playing similar songs
-- (radio). A member who never saved anything, and every existing row, reads
-- true. Table grant: 0085's `GRANT SELECT, INSERT, UPDATE` on
-- public.member_settings is table-wide, so it already covers this column.
--
-- Rollback: a build that does not read the column ignores it; drop it in a
-- later forward migration.

SET search_path = public, pg_catalog;

ALTER TABLE public.member_settings
    ADD COLUMN IF NOT EXISTS autoplay BOOLEAN NOT NULL DEFAULT TRUE;
