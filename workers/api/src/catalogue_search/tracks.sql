-- $1 free text, $2 limit, $3 `like_pattern(text)`, $4 `artist:`, $5 `album:` and $6 `track:`
-- ILIKE patterns, $7 and $8 the `year:` range, $9 `tag:new`, $10 as albums.sql's $9, $11
-- whether the search is one plain word. As albums.sql, with the release group's release
-- count as popularity; the year is the canonical release's, the album the group's.
-- A symbol-only title is shown as its alias (`mb_recording_display_title`) and is
-- found by both: the second arm scores the alias the way the first scores the title,
-- and the best of a recording's two scores is kept.
-- A short word names thousands of titles ("lov": 11k, 17 s cold): scoring reads
-- `search_text`, one random heap page per row. For a plain word `plain` ranks the matches
-- from the index alone first, and only its best 300 are scored. Every title that starts
-- with the word scores at least 0.8 (its first word is the query), so what the index cannot
-- see only reorders the near-ties.
WITH plain AS MATERIALIZED (
    SELECT p.mbid FROM public.mb_search_track p
    WHERE $11::bool AND lower(p.title) LIKE $3 || '%'
    ORDER BY greatest(similarity(p.title, $1), 0.8)
             + CASE WHEN lower(p.title) LIKE $3 THEN 0.85 ELSE 0.35 END
             + 0.3 * ln(1 + p.pop) DESC, p.mbid
    LIMIT 300),
albums AS MATERIALIZED (
    -- `album:` keeps the tracks of the 10 most released matching albums: "love" names thousands, and
    -- each track costs a random read.
    SELECT al.mbid FROM public.mb_search_album al
    WHERE $5::text IS NOT NULL AND al.search_text ILIKE $5 AND al.name ILIKE $5
    ORDER BY al.releases DESC, al.mbid LIMIT 10)
SELECT h.mbid::text AS mbid, h.title, h.artist_mbid::text AS artist_mbid, h.artist_name AS artist,
       h.release_mbid::text AS release_mbid, rel.title AS release_title, rel.year, h.duration_ms
FROM (SELECT DISTINCT ON (c.mbid) c.*
      FROM ((SELECT s.mbid, coalesce(d.title, s.title) AS title, s.artist_mbid, s.artist_name,
                    s.release_mbid, s.duration_ms,
                    greatest(similarity(s.title, $1), similarity(s.search_text, $1),
                             0.8 * word_similarity($1, s.search_text))
                    + CASE WHEN lower(s.title) LIKE $3 || '%' THEN 0.35 ELSE 0 END
                    + CASE WHEN lower(s.title) LIKE $3 THEN 0.5 ELSE 0 END
                    + 0.3 * ln(1 + s.pop) AS score
             FROM public.mb_search_track s
             LEFT JOIN public.mb_recording_display_title d ON d.recording_mbid = s.mbid
             WHERE ((position(' ' in $1) > 0 AND $1 <% s.search_text)
                    OR lower(s.title) LIKE $3 || '%'
                    OR s.search_text ILIKE $10)
               AND (NOT $11::bool OR s.mbid = ANY (ARRAY(SELECT mbid FROM plain)))
               AND ($4::text IS NULL OR (s.search_text ILIKE $4 AND s.artist_name ILIKE $4))
               AND ($5::text IS NULL
                    OR (s.release_group_mbid = ANY (ARRAY(SELECT mbid FROM albums))
                        -- No index leads from a group to its recordings but mb_track's: reach them that way.
                        AND s.mbid = ANY (ARRAY(SELECT t.recording_mbid FROM albums g
                                                JOIN public.mb_release r ON r.release_group_mbid = g.mbid
                                                JOIN public.mb_track t ON t.release_mbid = r.mbid))))
               AND ($6::text IS NULL OR (s.search_text ILIKE $6 AND s.title ILIKE $6))
               AND (($7::int IS NULL AND NOT $9::bool)
                    OR EXISTS (SELECT 1 FROM public.mb_release r
                               WHERE r.mbid = s.release_mbid
                                 AND ($7::int IS NULL OR r.year BETWEEN $7 AND $8)
                                 AND (NOT $9::bool OR r.year >= extract(year FROM now() AT TIME ZONE 'UTC'))))
             ORDER BY score DESC, title ASC, s.mbid ASC LIMIT $2)
            UNION ALL
            (SELECT s.mbid, d.title, s.artist_mbid, s.artist_name, s.release_mbid, s.duration_ms,
                    greatest(similarity(d.title, $1),
                             similarity(d.title || ' ' || coalesce(s.artist_name, ''), $1),
                             0.8 * word_similarity($1, d.title || ' ' || coalesce(s.artist_name, '')))
                    + CASE WHEN lower(d.title) LIKE $3 || '%' THEN 0.35 ELSE 0 END
                    + CASE WHEN lower(d.title) LIKE $3 THEN 0.5 ELSE 0 END
                    + 0.3 * ln(1 + s.pop) AS score
             FROM public.mb_recording_display_title d
             JOIN public.mb_search_track s ON s.mbid = d.recording_mbid
             WHERE ((position(' ' in $1) > 0
                     AND $1 <% (d.title || ' ' || coalesce(s.artist_name, '')))
                    OR lower(d.title) LIKE $3 || '%'
                    OR (d.title || ' ' || coalesce(s.artist_name, '')) ILIKE $10)
               AND ($4::text IS NULL
                    OR ((d.title || ' ' || coalesce(s.artist_name, '')) ILIKE $4 AND s.artist_name ILIKE $4))
               AND ($5::text IS NULL
                    OR (s.release_group_mbid = ANY (ARRAY(SELECT mbid FROM albums))
                        AND s.mbid = ANY (ARRAY(SELECT t.recording_mbid FROM albums g
                                                JOIN public.mb_release r ON r.release_group_mbid = g.mbid
                                                JOIN public.mb_track t ON t.release_mbid = r.mbid))))
               AND ($6::text IS NULL
                    OR ((d.title || ' ' || coalesce(s.artist_name, '')) ILIKE $6 AND d.title ILIKE $6))
               AND (($7::int IS NULL AND NOT $9::bool)
                    OR EXISTS (SELECT 1 FROM public.mb_release r
                               WHERE r.mbid = s.release_mbid
                                 AND ($7::int IS NULL OR r.year BETWEEN $7 AND $8)
                                 AND (NOT $9::bool OR r.year >= extract(year FROM now() AT TIME ZONE 'UTC'))))
             ORDER BY score DESC, d.title ASC, s.mbid ASC LIMIT $2)) c
      ORDER BY c.mbid, c.score DESC) h
LEFT JOIN public.mb_release rel ON rel.mbid = h.release_mbid
ORDER BY h.score DESC, h.title ASC, h.mbid ASC LIMIT $2
