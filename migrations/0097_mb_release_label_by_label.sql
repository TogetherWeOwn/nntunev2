-- 0097: index from a label to its releases (mirror target).
--
-- `label:` in a search finds the releases of one label. mb_release_label's
-- primary key leads with the release, so that read scanned the whole table
-- (2 million rows, 139 MB, 0.3 to 1.5 s). Not UNIQUE and holds no free text.
-- Rollback is a forward migration dropping the index.
SET search_path = public, pg_catalog;

CREATE INDEX IF NOT EXISTS mb_release_label_label_idx
    ON public.mb_release_label (label_mbid, release_mbid);
