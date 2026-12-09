-- $1 free text, $2 limit, $3 `like_pattern(text)`, $4 the artists to keep or NULL
-- for all, $5 the `artist:` ILIKE pattern or NULL, $6 as albums.sql's $10. Empty text matches every name
-- and ranks by release count alone. Candidates are trigram matches
-- and name prefixes (the pg_trgm thresholds stay at their defaults); score is
-- similarity, bonuses for a prefix and an exact name, and the log of the
-- artist's release count.
SELECT h.mbid::text AS mbid, h.name, a.type, a.country::text AS country
FROM (SELECT s.mbid, s.name,
             similarity(s.name, $1)
             + CASE WHEN lower(s.name) LIKE $3 || '%' THEN 0.35 ELSE 0 END
             + CASE WHEN lower(s.name) LIKE $3 THEN 0.5 ELSE 0 END
             + 0.3 * ln(1 + s.releases) AS score
      FROM public.mb_search_artist s
      WHERE (s.name % $1 OR lower(s.name) LIKE $3 || '%' OR s.name ILIKE $6)
        AND ($4::text[] IS NULL OR s.mbid = ANY($4::text[]::uuid[]))
        AND ($5::text IS NULL OR s.name ILIKE $5)
      ORDER BY score DESC, s.name ASC, s.mbid ASC LIMIT $2) h
JOIN public.mb_artist a ON a.mbid = h.mbid
ORDER BY h.score DESC, h.name ASC, h.mbid ASC
