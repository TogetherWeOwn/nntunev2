-- 0087: artist, release, genre and credit facts for the catalogue pages
-- (mirror target). Importer-owned tables loaded whole from the ETL sidecars by
-- containers/mb-import/load_extras.py, not by import or replay; the hourly
-- replay and refresh never touch them. No foreign keys, so replay deletes
-- never cascade into them, and no audit columns. Dates are a date padded to a
-- full day plus a precision (4 year, 7 month, 10 day). Indexes are the primary
-- keys plus the ones a documented read needs. mb_extras_load is the loader's
-- ledger (one row per loaded sidecar, with its sha256).
-- The new tables copy mb_search_track's SELECT grants, as no default
-- privileges cover a new table; the ledger is not granted.
-- Additive only. Rollback is a forward migration dropping the tables.
SET search_path = public, pg_catalog;

CREATE TABLE IF NOT EXISTS public.mb_area (
    mbid       UUID PRIMARY KEY,
    name       TEXT NOT NULL,
    iso_3166_1 CHAR(2)
);

CREATE TABLE IF NOT EXISTS public.mb_artist_info (
    artist_mbid     UUID PRIMARY KEY,
    area_mbid       UUID,
    begin_area_mbid UUID,
    begin_date      DATE,
    begin_prec      SMALLINT,
    end_date        DATE,
    end_prec        SMALLINT,
    ended           BOOLEAN NOT NULL
);

CREATE TABLE IF NOT EXISTS public.mb_artist_alias (
    artist_mbid UUID NOT NULL,
    name        TEXT NOT NULL,
    locale      TEXT NOT NULL DEFAULT '',
    is_primary  BOOLEAN NOT NULL,
    PRIMARY KEY (artist_mbid, name, locale)
);

CREATE TABLE IF NOT EXISTS public.mb_genre (
    mbid UUID PRIMARY KEY,
    name TEXT NOT NULL UNIQUE
);

CREATE TABLE IF NOT EXISTS public.mb_artist_genre (
    artist_mbid UUID NOT NULL,
    genre_mbid  UUID NOT NULL,
    PRIMARY KEY (artist_mbid, genre_mbid)
);
CREATE INDEX IF NOT EXISTS mb_artist_genre_genre_idx
    ON public.mb_artist_genre (genre_mbid, artist_mbid);

-- secondary_types bit n is the n-th MusicBrainz secondary type by upstream id
-- (bit = 1 << (id - 1)).
CREATE TABLE IF NOT EXISTS public.mb_release_group_info (
    release_group_mbid  UUID PRIMARY KEY,
    first_release_date  DATE,
    first_release_prec  SMALLINT,
    secondary_types     SMALLINT NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS mb_release_group_info_first_release_idx
    ON public.mb_release_group_info (first_release_date DESC)
    WHERE first_release_date IS NOT NULL;

CREATE TABLE IF NOT EXISTS public.mb_release_info (
    release_mbid  UUID PRIMARY KEY,
    release_date  DATE,
    release_prec  SMALLINT,
    country       CHAR(2)
);

CREATE TABLE IF NOT EXISTS public.mb_label (
    mbid UUID PRIMARY KEY,
    name TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS public.mb_release_label (
    release_mbid     UUID NOT NULL,
    label_mbid       UUID NOT NULL,
    catalogue_number TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (release_mbid, label_mbid, catalogue_number)
);

CREATE TABLE IF NOT EXISTS public.mb_link_type (
    id          SMALLINT PRIMARY KEY,
    entity_pair TEXT NOT NULL,
    name        TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS public.mb_artist_recording (
    recording_mbid UUID NOT NULL,
    link_type      SMALLINT NOT NULL,
    artist_mbid    UUID NOT NULL,
    detail         TEXT,
    PRIMARY KEY (recording_mbid, link_type, artist_mbid)
);

CREATE TABLE IF NOT EXISTS public.mb_work (
    mbid      UUID PRIMARY KEY,
    name      TEXT NOT NULL,
    work_type TEXT
);

CREATE TABLE IF NOT EXISTS public.mb_recording_work (
    recording_mbid UUID NOT NULL,
    work_mbid      UUID NOT NULL,
    PRIMARY KEY (recording_mbid, work_mbid)
);

CREATE TABLE IF NOT EXISTS public.mb_artist_work (
    work_mbid   UUID NOT NULL,
    link_type   SMALLINT NOT NULL,
    artist_mbid UUID NOT NULL,
    PRIMARY KEY (work_mbid, link_type, artist_mbid)
);

CREATE TABLE IF NOT EXISTS public.mb_artist_relation (
    source_mbid UUID NOT NULL,
    target_mbid UUID NOT NULL,
    link_type   SMALLINT NOT NULL,
    PRIMARY KEY (source_mbid, target_mbid, link_type)
);
CREATE INDEX IF NOT EXISTS mb_artist_relation_target_idx
    ON public.mb_artist_relation (target_mbid);

-- kind is official_site only for now (the column stays so more kinds can
-- return). No primary key: the url text would double the index. The ETL dedups
-- (artist, url).
CREATE TABLE IF NOT EXISTS public.mb_artist_link (
    artist_mbid UUID NOT NULL,
    kind        TEXT NOT NULL,
    url         TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS mb_artist_link_artist_idx ON public.mb_artist_link (artist_mbid);

CREATE TABLE IF NOT EXISTS public.mb_extras_load (
    table_name    TEXT PRIMARY KEY,
    source_sha256 TEXT NOT NULL,
    rows          BIGINT NOT NULL,
    loaded_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);

DO $$
DECLARE
    role text;
    tbl  text;
BEGIN
    FOR role IN
        SELECT DISTINCT x.grantee::regrole::text
        FROM pg_catalog.pg_class c, pg_catalog.aclexplode(c.relacl) x
        WHERE c.oid = 'public.mb_search_track'::regclass AND x.privilege_type = 'SELECT'
          AND x.grantee NOT IN (0, c.relowner)
    LOOP
        FOREACH tbl IN ARRAY ARRAY['mb_area', 'mb_artist_info', 'mb_artist_alias', 'mb_genre',
            'mb_artist_genre', 'mb_release_group_info', 'mb_release_info', 'mb_label',
            'mb_release_label', 'mb_link_type', 'mb_artist_recording', 'mb_work',
            'mb_recording_work', 'mb_artist_work', 'mb_artist_relation', 'mb_artist_link'] LOOP
            EXECUTE format('GRANT SELECT ON public.%I TO %s', tbl, role);
        END LOOP;
    END LOOP;
END
$$;
