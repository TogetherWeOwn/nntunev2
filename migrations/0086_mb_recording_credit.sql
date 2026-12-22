-- 0086: every credited artist of a searchable recording, as MusicBrainz names
-- them (mirror target). mb_recording_artist (0070) holds only the artist MBID
-- and stays empty; this table adds the credited name and join phrase, and is
-- filled for the recordings in mb_search_track by
-- containers/mb-import/recording_credit_load.py, not by import or replay.
-- Rows cascade away with their recording. It copies mb_search_track's SELECT
-- grants, as no default privileges cover a new table.
-- Rollback is a forward migration dropping the table.
SET search_path = public, pg_catalog;

CREATE TABLE IF NOT EXISTS public.mb_recording_credit (
    recording_mbid UUID NOT NULL REFERENCES public.mb_recording (mbid) ON DELETE CASCADE,
    position       SMALLINT NOT NULL CHECK (position >= 0),
    artist_mbid    UUID NOT NULL,
    credited_name  TEXT NOT NULL,
    join_phrase    TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (recording_mbid, position)
);

DO $$
DECLARE
    role text;
BEGIN
    FOR role IN
        SELECT DISTINCT x.grantee::regrole::text
        FROM pg_catalog.pg_class c, pg_catalog.aclexplode(c.relacl) x
        WHERE c.oid = 'public.mb_search_track'::regclass AND x.privilege_type = 'SELECT'
          AND x.grantee NOT IN (0, c.relowner)
    LOOP
        EXECUTE format('GRANT SELECT ON public.mb_recording_credit TO %s', role);
    END LOOP;
END
$$;
