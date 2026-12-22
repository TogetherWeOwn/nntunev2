-- NNTune v2 migration 0090: lyrics text search index.
--
-- `track_lyrics` is a one-hour cache of what LRCLIB returned; this table keeps
-- the words of each track's lyrics past that hour so `GET /v1/search/lyrics`
-- can find a song by a line of it. Only the matching line is ever shown. The
-- API writes a row in the transaction that caches a hit and deletes the rows of
-- every track a takedown covers in the transaction that records it (`lrclib_id`
-- lets it reach tracks that share a purged LRCLIB record); the search also
-- re-checks both takedown tables.
--
-- Existing cached hits are copied in below. Additive: a build that does not know
-- the table ignores it. A build older than this one does not purge it on a
-- takedown, but only a newer build reads it, and that one checks the takedown
-- tables itself.
-- Rollback: drop the table in a later forward migration.

SET search_path = public, pg_catalog;

CREATE TABLE IF NOT EXISTS public.track_lyrics_index (
    track_id  UUID PRIMARY KEY,
    lrclib_id BIGINT NOT NULL CHECK (lrclib_id > 0),
    body      TEXT NOT NULL CHECK (body <> '')
);
CREATE INDEX IF NOT EXISTS track_lyrics_index_search
    ON public.track_lyrics_index USING gin (to_tsvector('simple', body));
CREATE INDEX IF NOT EXISTS track_lyrics_index_lrclib_id ON public.track_lyrics_index (lrclib_id);

INSERT INTO public.track_lyrics_index (track_id, lrclib_id, body)
SELECT DISTINCT ON (c.track_id) c.track_id, c.lrclib_id, b.body
FROM public.track_lyrics c
CROSS JOIN LATERAL (
    SELECT coalesce(
        nullif(btrim(c.lyrics ->> 'plain', E' \t\r\n'), ''),
        (SELECT nullif(string_agg(btrim(t.line ->> 'text', E' \t\r\n'), E'\n' ORDER BY t.n), '')
         FROM jsonb_array_elements(CASE WHEN jsonb_typeof(c.lyrics -> 'lines') = 'array'
                                        THEN c.lyrics -> 'lines' ELSE '[]'::jsonb END)
              WITH ORDINALITY AS t(line, n)
         WHERE btrim(t.line ->> 'text', E' \t\r\n') <> '')) AS body) b
WHERE c.lyrics IS NOT NULL AND c.lrclib_id IS NOT NULL AND b.body IS NOT NULL
  AND NOT coalesce((c.lyrics ->> 'instrumental')::boolean, false)
  AND NOT EXISTS (SELECT 1 FROM public.track_lyrics_takedowns d WHERE d.track_id = c.track_id)
  AND NOT EXISTS (SELECT 1 FROM public.lrclib_takedowns d WHERE d.lrclib_id = c.lrclib_id)
ORDER BY c.track_id, c.expires_at DESC
ON CONFLICT (track_id) DO NOTHING;

REVOKE ALL ON public.track_lyrics_index FROM PUBLIC;
-- Production's launch runtime role is granted table by table (see 0085); the
-- role exists only there.
DO $grant$
BEGIN
    IF current_database() = 'nntunev2_production' THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON public.track_lyrics_index TO nntune_launch_runtime;
    END IF;
END
$grant$;
