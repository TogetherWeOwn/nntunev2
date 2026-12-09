-- $1 free text, $2 limit, $3 `like_pattern(text)`, $4 the artists to keep or NULL
-- for all, $5 the `artist:` ILIKE pattern or NULL, $6 as albums.sql's $10. Empty text matches every name
-- and ranks by release count alone. Candidates are the 300 most released names that
-- start with the query, read from the covering prefix index without visiting the heap;
-- from 4 characters, trigram matches (the pg_trgm thresholds stay at their defaults) join
-- them, as the famous artist often does not start with the query ("killers": The Killers;
-- "mana": Maná). Below 4 a trigram match reads tens of thousands of names ("zq": 4,153) and
-- the prefix list alone serves. Score is similarity, bonuses for a prefix and an exact name,
-- and the log of the artist's release count.
WITH starts AS MATERIALIZED (
    SELECT s.mbid, s.name, s.releases
    FROM public.mb_search_artist s
    WHERE lower(s.name) LIKE $3 || '%'
      AND ($4::text[] IS NULL OR s.mbid = ANY($4::text[]::uuid[]))
      AND ($5::text IS NULL OR s.name ILIKE $5)
    ORDER BY lower(s.name) LIKE $3 DESC, s.releases DESC, s.mbid ASC LIMIT 300),
cand AS (
    SELECT mbid, name, releases FROM starts
    UNION
    SELECT s.mbid, s.name, s.releases
    FROM public.mb_search_artist s
    WHERE ((char_length($3) >= 4 AND s.name % $1) OR s.name ILIKE $6)
      AND ($4::text[] IS NULL OR s.mbid = ANY($4::text[]::uuid[]))
      AND ($5::text IS NULL OR s.name ILIKE $5))
SELECT h.mbid::text AS mbid, h.name, a.type, a.country::text AS country
FROM (SELECT c.mbid, c.name,
             similarity(c.name, $1)
             + CASE WHEN lower(c.name) LIKE $3 || '%' THEN 0.35 ELSE 0 END
             + CASE WHEN lower(c.name) LIKE $3 THEN 0.5 ELSE 0 END
             + 0.3 * ln(1 + c.releases) AS score
      FROM cand c
      ORDER BY score DESC, c.name ASC, c.mbid ASC LIMIT $2) h
JOIN public.mb_artist a ON a.mbid = h.mbid
ORDER BY h.score DESC, h.name ASC, h.mbid ASC
