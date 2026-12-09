-- $1 free text, $2 limit, $3 `like_pattern(text)`, $4 the release groups to keep or
-- NULL for all, $5 and $6 the `artist:` and `album:` ILIKE patterns, $7 and $8 the `year:`
-- range, $9 `tag:new` (each NULL or false when absent), $10 the free text as an ILIKE
-- pattern when a tag narrows the search, else NULL: it then matches anywhere in "title artist". Empty text matches every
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
WITH starts AS MATERIALIZED (
    SELECT s.mbid, s.name, s.artist_name, s.releases, s.search_text
    FROM (SELECT mbid, name, artist_name, releases, year,
                 name || ' ' || coalesce(artist_name, '') AS search_text
          FROM public.mb_search_album) s
    WHERE lower(s.name) LIKE $3 || '%'
      AND ($4::text[] IS NULL OR s.mbid = ANY($4::text[]::uuid[]))
      AND ($5::text IS NULL OR (s.search_text ILIKE $5 AND s.artist_name ILIKE $5))
      AND ($6::text IS NULL OR (s.search_text ILIKE $6 AND s.name ILIKE $6))
      AND ($7::int IS NULL OR s.year BETWEEN $7 AND $8)
      AND (NOT $9::bool OR s.year >= extract(year FROM now() AT TIME ZONE 'UTC'))
    ORDER BY lower(s.name) LIKE $3 DESC, s.releases DESC, s.mbid ASC LIMIT 300),
cand AS (
    SELECT mbid, name, artist_name, releases, search_text FROM starts
    UNION
    SELECT s.mbid, s.name, s.artist_name, s.releases, s.search_text
    FROM public.mb_search_album s
    WHERE ((position(' ' in $1) > 0 AND ($1 ~ '[^ ]{4}' OR (SELECT count(*) FROM starts) < $2)
            AND $1 <% s.search_text)
           OR s.search_text ILIKE $10)
      AND ($4::text[] IS NULL OR s.mbid = ANY($4::text[]::uuid[]))
      AND ($5::text IS NULL OR (s.search_text ILIKE $5 AND s.artist_name ILIKE $5))
      AND ($6::text IS NULL OR (s.search_text ILIKE $6 AND s.name ILIKE $6))
      AND ($7::int IS NULL OR s.year BETWEEN $7 AND $8)
      AND (NOT $9::bool OR s.year >= extract(year FROM now() AT TIME ZONE 'UTC')))
SELECT h.mbid::text AS mbid, h.name AS title, a."type" AS type, a.year,
       a.artist_mbid::text AS artist_mbid, h.artist_name AS artist
FROM (SELECT c.mbid, c.name, c.artist_name,
             greatest(similarity(c.name, $1), similarity(c.search_text, $1),
                      0.8 * word_similarity($1, c.search_text))
             + CASE WHEN lower(c.name) LIKE $3 || '%' THEN 0.35 ELSE 0 END
             + CASE WHEN lower(c.name) LIKE $3 THEN 0.5 ELSE 0 END
             + 0.3 * ln(1 + c.releases) AS score
      FROM cand c
      ORDER BY score DESC, c.name ASC, c.mbid ASC LIMIT $2) h
JOIN public.mb_search_album a ON a.mbid = h.mbid
ORDER BY h.score DESC, h.name ASC, h.mbid ASC
