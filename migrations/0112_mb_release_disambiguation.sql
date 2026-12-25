-- 0111: the disambiguation MusicBrainz gives a release (mirror target), such as
-- "clean" or "deluxe", so a listener can tell editions of one album apart. NULL
-- means MusicBrainz names none, or the loader has not filled it yet.
-- containers/mb-import/release_disambiguation_load.py fills it from the CC0
-- core dump; import and replay upsert only the columns they list, so they keep
-- it. Readers use to_jsonb(r) ->> 'disambiguation', so a mirror without the
-- column shows no label. The column is nullable with no default, so adding it
-- neither rewrites nor scans mb_release, and applying the file again changes
-- nothing.
-- Rollback clears the column (UPDATE public.mb_release SET disambiguation =
-- NULL); a forward migration may drop it, since no reader names it directly.
SET search_path = public, pg_catalog;

ALTER TABLE public.mb_release ADD COLUMN IF NOT EXISTS disambiguation TEXT;
