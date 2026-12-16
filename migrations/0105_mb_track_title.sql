-- 0105: the MusicBrainz track title where it differs from its recording's
-- title (mirror target). Editions credit the same recording under different
-- names ("Shaved Women (John Peel session 28/3/79)"), and only the track
-- carries that name. NULL means the track shows its recording's title.
-- The importer and live replay write it. Rows that exist when this applies stay
-- NULL until replay publishes every title in one checkpointed transaction.
-- The column is nullable with no default, and the check is NOT VALID, so the
-- statement neither rewrites nor scans mb_track. Every existing row is NULL.
-- Applying it again keeps the column and its titles. Any other mb_track.title
-- is refused, never adopted.
-- Rollback is a forward migration dropping the column.
SET search_path = public, pg_catalog;

DO $$
DECLARE
    found text;
BEGIN
    SELECT concat_ws('|', format_type(a.atttypid, a.atttypmod), a.attnotnull, a.atthasdef,
        (SELECT string_agg(o.conname || ' ' || pg_get_constraintdef(o.oid), ',' ORDER BY o.conname)
         FROM pg_constraint o WHERE o.conrelid = a.attrelid AND a.attnum = ANY (o.conkey)))
    INTO found
    FROM pg_attribute a
    WHERE a.attrelid = 'public.mb_track'::regclass AND a.attname = 'title' AND NOT a.attisdropped;
    IF found IS NULL THEN
        ALTER TABLE public.mb_track ADD COLUMN title TEXT,
            ADD CONSTRAINT mb_track_title_check CHECK (title <> '') NOT VALID;
    ELSIF found NOT IN ('text|f|f|mb_track_title_check CHECK ((title <> ''''::text)) NOT VALID',
                        'text|f|f|mb_track_title_check CHECK ((title <> ''''::text))') THEN
        RAISE EXCEPTION 'mb_track.title exists with another definition: %', found;
    END IF;
END
$$;
