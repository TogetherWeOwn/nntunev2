-- 0112: a title prefix index on release groups (mirror target), so album search
-- and typeahead find albums of one release, which mb_search_album (0077) leaves
-- out. They read the first 300 groups whose title starts with the text, in this
-- index's order, and leave the groups the view holds to the view.
-- The key is the first 200 characters of the title, lowercased, so a replayed
-- group with a longer name still fits the btree row limit; readers recheck the
-- whole name. The key is in byte order (COLLATE "C"), so a prefix search reads
-- it in title order and stops after 300 rows; a text_pattern_ops key matches
-- the prefix but cannot give that order. The plain CREATE INDEX blocks replay
-- writes, not reads, while it builds.
-- Rollback: deploy the API before this change, then a forward migration drops
-- the index. An API that reads it without the index scans mb_release_group.
SET search_path = public, pg_catalog;

CREATE INDEX IF NOT EXISTS mb_release_group_title_prefix_idx
    ON public.mb_release_group ((lower(left(name, 200)) COLLATE "C"));
