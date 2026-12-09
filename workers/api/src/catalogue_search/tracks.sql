-- $1 query, $2 limit, $3 `like_pattern(query)`, $4 the recordings to keep or NULL
-- for all. As albums.sql, with the release
-- group's release count as popularity.
SELECT h.mbid::text AS mbid, h.title, h.artist_mbid::text AS artist_mbid, h.artist_name AS artist,
       h.release_mbid::text AS release_mbid, rel.title AS release_title, rel.year, h.duration_ms
FROM (SELECT s.mbid, s.title, s.artist_mbid, s.artist_name, s.release_mbid, s.duration_ms,
             greatest(similarity(s.title, $1), similarity(s.search_text, $1),
                      0.8 * word_similarity($1, s.search_text))
             + CASE WHEN lower(s.title) LIKE $3 || '%' THEN 0.35 ELSE 0 END
             + CASE WHEN lower(s.title) LIKE $3 THEN 0.5 ELSE 0 END
             + 0.3 * ln(1 + s.pop) AS score
      FROM public.mb_search_track s
      WHERE ((position(' ' in $1) > 0 AND $1 <% s.search_text)
             OR lower(s.title) LIKE $3 || '%')
        AND ($4::text[] IS NULL OR s.mbid = ANY($4::text[]::uuid[]))
      ORDER BY score DESC, s.title ASC, s.mbid ASC LIMIT $2) h
LEFT JOIN public.mb_release rel ON rel.mbid = h.release_mbid
ORDER BY h.score DESC, h.title ASC, h.mbid ASC
