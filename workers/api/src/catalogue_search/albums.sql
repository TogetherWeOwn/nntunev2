-- $1 query, $2 limit, $3 `like_pattern(query)`, $4 the release groups to keep or
-- NULL for all. Candidates are titles that
-- start with the query and, for several words, `<%` finds it inside "title
-- artist" (either order). A single word skips `<%`: it would score tens of
-- thousands of rows ("lover"). Score is the best of the title, whole-text and
-- in-text similarities, bonuses for a prefix and an exact title, and the log of
-- the release count.
SELECT h.mbid::text AS mbid, h.name AS title, h."type" AS type, h.year,
       h.artist_mbid::text AS artist_mbid, h.artist_name AS artist
FROM (SELECT s.mbid, s.name, s."type", s.year, s.artist_mbid, s.artist_name,
             greatest(similarity(s.name, $1), similarity(s.search_text, $1),
                      0.8 * word_similarity($1, s.search_text))
             + CASE WHEN lower(s.name) LIKE $3 || '%' THEN 0.35 ELSE 0 END
             + CASE WHEN lower(s.name) LIKE $3 THEN 0.5 ELSE 0 END
             + 0.3 * ln(1 + s.releases) AS score
      FROM public.mb_search_album s
      WHERE ((position(' ' in $1) > 0 AND $1 <% s.search_text)
             OR lower(s.name) LIKE $3 || '%')
        AND ($4::text[] IS NULL OR s.mbid = ANY($4::text[]::uuid[]))
      ORDER BY score DESC, s.name ASC, s.mbid ASC LIMIT $2) h
ORDER BY h.score DESC, h.name ASC, h.mbid ASC
