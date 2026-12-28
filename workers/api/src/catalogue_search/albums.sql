-- $1 free text, $2 limit, $3 `like_pattern(text)`, $4 the release groups to keep or
-- NULL for all, $5 and $6 the `artist:` and `album:` ILIKE patterns, $7 and $8 the `year:`
-- range, $9 `tag:new` (each NULL or false when absent), $10 the free text as an ILIKE
-- pattern when a tag narrows the search, else NULL: it then matches anywhere in "title artist". $11 the
-- `genre:` LIKE pattern, a whole genre name, kept when it is one of the album artist's genres, $12 the
-- `label:` LIKE pattern, a whole label name, kept when the album has a release on it (both NULL when
-- absent). $13 to $17 are regular expressions that hold the punctuation of the free text, `artist:`,
-- `album:`, `genre:` and `label:` to its own spellings, where the LIKE patterns take any character;
-- each is NULL when its value has no punctuation. Empty text matches every
-- title and ranks by release count alone. Candidates are the 300 most released titles that
-- start with the query, read from the covering prefix index (migration 0078) without visiting
-- the heap, so a short prefix costs the same as a long one. Several words add what `<%` finds
-- inside "title artist" (either order), which is how "taylor swift" reaches her albums past the
-- karaoke titles that start with it; a single word never does: it would score tens of thousands
-- of rows ("lover"). Nor does a query whose words are all under 4 characters ("the w", "the we":
-- ~11,000 heap blocks, a tenth of the view) while the prefix list fills the page ("u2 war" has
-- none, so it still searches). Score is the best of the title,
-- whole-text and in-text similarities, bonuses for a prefix and an exact title, and the log of
-- the release count. The tag filters appear twice, once before the 300 cut.
WITH labelled AS MATERIALIZED (
    -- Read through `= ANY(ARRAY(..))`, not `IN (SELECT ..)`: under the parameter OR the planner cannot pull
    -- an `IN` up into a join, so it scanned all of mb_search_album (17,000 pages) for a label of 600 albums.
    -- `label:` reads at most the label's first 2000 releases (by id): a big label has tens of thousands, and
    -- each one's album is a random read. A smaller label is read whole.
    SELECT DISTINCT r.release_group_mbid AS mbid
    FROM (SELECT rl.release_mbid FROM public.mb_release_label rl
          JOIN public.mb_label l ON l.mbid = rl.label_mbid
          WHERE $12::text IS NOT NULL AND lower(l.name) LIKE $12
            AND ($17::text IS NULL OR l.name ~* ('^' || $17 || '$'))
          ORDER BY rl.release_mbid LIMIT 2000) held
    JOIN public.mb_release r ON r.mbid = held.release_mbid),
starts AS MATERIALIZED (
    SELECT s.mbid, s.name, s.artist_name, s.releases, s.search_text
    FROM (SELECT mbid, name, artist_mbid, artist_name, releases, year,
                 name || ' ' || coalesce(artist_name, '') AS search_text
          FROM public.mb_search_album) s
    WHERE lower(s.name) LIKE $3 || '%'
      AND ($13::text IS NULL OR s.name ~* ('^' || $13))
      AND ($4::text[] IS NULL OR s.mbid = ANY($4::text[]::uuid[]))
      AND ($5::text IS NULL OR (s.search_text ILIKE $5 AND s.artist_name ILIKE $5))
      AND ($14::text IS NULL OR s.artist_name ~* $14)
      AND ($6::text IS NULL OR (s.search_text ILIKE $6 AND s.name ILIKE $6))
      AND ($15::text IS NULL OR s.name ~* $15)
      AND ($7::int IS NULL OR s.year BETWEEN $7 AND $8)
      AND (NOT $9::bool OR s.year = extract(year FROM now() AT TIME ZONE 'UTC'))
      AND ($11::text IS NULL OR s.artist_mbid IN (SELECT ag.artist_mbid FROM public.mb_artist_genre ag
                                        JOIN public.mb_genre g ON g.mbid = ag.genre_mbid
                                        WHERE lower(g.name) LIKE $11
                                          AND ($16::text IS NULL OR g.name ~* ('^' || $16 || '$'))))
      AND ($12::text IS NULL OR s.mbid = ANY(ARRAY(SELECT mbid FROM labelled)))
    ORDER BY lower(s.name) LIKE $3 DESC, s.releases DESC, s.mbid ASC LIMIT 300),
cand AS (
    SELECT mbid, name, artist_name, releases, search_text FROM starts
    UNION
    SELECT s.mbid, s.name, s.artist_name, s.releases, s.search_text
    FROM public.mb_search_album s
    WHERE ((position(' ' in $1) > 0 AND ($1 ~ '[^ ]{4}' OR (SELECT count(*) FROM starts) < $2)
            AND $1 <% s.search_text)
           OR (s.search_text ILIKE $10 AND ($13::text IS NULL OR s.search_text ~* $13)))
      AND ($4::text[] IS NULL OR s.mbid = ANY($4::text[]::uuid[]))
      AND ($5::text IS NULL OR (s.search_text ILIKE $5 AND s.artist_name ILIKE $5))
      AND ($14::text IS NULL OR s.artist_name ~* $14)
      AND ($6::text IS NULL OR (s.search_text ILIKE $6 AND s.name ILIKE $6))
      AND ($15::text IS NULL OR s.name ~* $15)
      AND ($7::int IS NULL OR s.year BETWEEN $7 AND $8)
      AND (NOT $9::bool OR s.year = extract(year FROM now() AT TIME ZONE 'UTC'))
      AND ($11::text IS NULL OR s.artist_mbid IN (SELECT ag.artist_mbid FROM public.mb_artist_genre ag
                                        JOIN public.mb_genre g ON g.mbid = ag.genre_mbid
                                        WHERE lower(g.name) LIKE $11
                                          AND ($16::text IS NULL OR g.name ~* ('^' || $16 || '$'))))
      AND ($12::text IS NULL OR s.mbid = ANY(ARRAY(SELECT mbid FROM labelled))))
SELECT h.mbid::text AS mbid, h.name AS title, a."type" AS type, a.year,
       a.artist_mbid::text AS artist_mbid, h.artist_name AS artist, h.score::float8 AS score
FROM (SELECT c.mbid, c.name, c.artist_name,
             greatest(similarity(c.name, $1), similarity(c.search_text, $1),
                      0.8 * word_similarity($1, c.search_text))
             + CASE WHEN lower(c.name) LIKE $3 || '%' AND ($13::text IS NULL OR c.name ~* ('^' || $13)) THEN 0.35 ELSE 0 END
             + CASE WHEN lower(c.name) LIKE $3 AND ($13::text IS NULL OR c.name ~* ('^' || $13 || '$')) THEN 0.5 ELSE 0 END
             + 0.3 * ln(1 + c.releases) AS score
      FROM cand c
      ORDER BY score DESC, c.name ASC, c.mbid ASC LIMIT $2) h
JOIN public.mb_search_album a ON a.mbid = h.mbid
ORDER BY h.score DESC, h.name ASC, h.mbid ASC
