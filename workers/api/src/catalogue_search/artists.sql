-- $12 to $13 are optional NFD alternatives for $5, $7.
-- $1 free text, $2 limit, $3 `like_pattern(text)`, $4 the artists to keep or NULL
-- for all, $5 the `artist:` ILIKE pattern or NULL, $6 as albums.sql's $10, $7 the `genre:` LIKE pattern, a
-- whole genre name, or NULL (the artists with that genre; it also narrows the 300), $8 to $10 as
-- albums.sql's $13 to $17 for the free text, `artist:` and `genre:`.
-- $11 is the searched text before LIKE expansion. Count its letters for both gates:
-- a single letter can take two pattern characters (e.g. ΐ becomes _%). Empty text matches every name
-- and ranks by release count alone. Candidates are the 300 most released names that
-- start with the query or with "The " and the query, read from the covering prefix index
-- without visiting the heap ("who": The Who). Trigram matches (the pg_trgm thresholds stay at
-- their defaults) join them from 4 characters, when a word has 4 or the prefix names do not fill
-- the page, as the famous artist often does not start with the query ("killers": The Killers;
-- "mana": Maná). Otherwise a trigram match reads thousands of names ("zq": 4,153; "the w"), so
-- the query adds only the names with a word that starts with it ("xx": Jamie xx), and only when
-- fewer than 50 names start with it: those are about as many as the word-start ones, so the
-- heap reads stay in the tens.
-- Score is similarity, bonuses for a prefix and an exact name, and the log of the artist's
-- release count.
-- $14 holds the marks a title may open with before the text, empty when a tag narrows the search; a text of
-- marks alone comes as an empty $1 and its escaped marks in $3.
WITH marks AS MATERIALIZED (
    -- Where the titles start that open with a mark and then the query: `low`, up to the query's first wildcard, is
    -- read from the prefix index, and `pattern` and `exact` check the rest.
    SELECT mark || split_part(replace($3, '%', '_'), '_', 1) AS low, repeat('_', length(mark)) || $3 AS pattern,
           '^' || repeat('.', length(mark)) || $8 AS exact
    FROM unnest($14::text[]) mark),
opened AS MATERIALIZED (
    -- Titles that open with a mark the query lacks, or that the query lost ("#SELFIE", "“Heroes”"): the 300 most
    -- released behind each mark, those with the query's words and no others first. They score as if the mark
    -- were not there. No tag is checked, as there are no marks when one is set.
    SELECT s.* FROM marks m
    CROSS JOIN LATERAL (
        SELECT mbid, name, releases,
               CASE WHEN m.exact IS NULL THEN substr(lower(name), length(m.low) + 1) !~ '[[:alnum:]]'
                    ELSE name ~* (m.exact || '[^[:alnum:]]*$') END AS whole
        FROM public.mb_search_artist
        WHERE lower(name) ~>=~ m.low AND lower(name) ~<~ (m.low || chr(1114111))
          AND lower(name) LIKE m.pattern || '%' AND (m.exact IS NULL OR name ~* m.exact)
          AND ($4::text[] IS NULL OR mbid = ANY($4::text[]::uuid[]))
        ORDER BY whole DESC, releases DESC, mbid LIMIT 300) s),
starts AS MATERIALIZED (
    (SELECT s.mbid, s.name, s.releases
     FROM public.mb_search_artist s
     WHERE lower(s.name) LIKE $3 || '%'
       AND ($8::text IS NULL OR s.name ~* ('^' || $8))
       AND ($4::text[] IS NULL OR s.mbid = ANY($4::text[]::uuid[]))
       AND ($5::text IS NULL OR (s.name ILIKE $5 OR s.name ILIKE $12))
       AND ($9::text IS NULL OR s.name ~* $9)
       AND ($7::text IS NULL OR s.mbid IN (SELECT ag.artist_mbid FROM public.mb_artist_genre ag
                                        JOIN public.mb_genre g ON g.mbid = ag.genre_mbid
                                        WHERE (lower(g.name) LIKE $7 OR lower(g.name) LIKE $13)
                                          AND ($10::text IS NULL OR g.name ~* ('^' || $10 || '$'))))
     ORDER BY lower(s.name) LIKE $3 DESC, s.releases DESC, s.mbid ASC LIMIT 300)
    UNION ALL
    (SELECT s.mbid, s.name, s.releases
     FROM public.mb_search_artist s
     WHERE lower(s.name) LIKE 'the ' || $3 || '%'
       AND ($8::text IS NULL OR s.name ~* ('^the ' || $8))
       AND ($4::text[] IS NULL OR s.mbid = ANY($4::text[]::uuid[]))
       AND ($5::text IS NULL OR (s.name ILIKE $5 OR s.name ILIKE $12))
       AND ($9::text IS NULL OR s.name ~* $9)
       AND ($7::text IS NULL OR s.mbid IN (SELECT ag.artist_mbid FROM public.mb_artist_genre ag
                                        JOIN public.mb_genre g ON g.mbid = ag.genre_mbid
                                        WHERE (lower(g.name) LIKE $7 OR lower(g.name) LIKE $13)
                                          AND ($10::text IS NULL OR g.name ~* ('^' || $10 || '$'))))
     ORDER BY s.releases DESC, s.mbid ASC LIMIT 300)),
cand AS (
    SELECT mbid, name, releases FROM starts
    UNION
    SELECT mbid, name, releases FROM opened
    UNION
    -- One arm each, so a closed gate skips its scan: inside an OR it would not.
    SELECT s.mbid, s.name, s.releases
    FROM public.mb_search_artist s
    WHERE $1 <> '' AND char_length($11) >= 4 AND ($11 ~ '[^ ]{4}' OR (SELECT count(*) FROM starts) < $2)
      AND s.name % $1
      AND ($4::text[] IS NULL OR s.mbid = ANY($4::text[]::uuid[]))
      AND ($5::text IS NULL OR (s.name ILIKE $5 OR s.name ILIKE $12))
      AND ($9::text IS NULL OR s.name ~* $9)
    UNION
    SELECT s.mbid, s.name, s.releases
    FROM public.mb_search_artist s
    WHERE $1 <> '' AND $11 !~ '[^ ]{4}' AND (SELECT count(*) FROM starts) < 50
      AND s.name ILIKE '% ' || $3 || '%'
      AND ($8::text IS NULL OR s.name ~* (' ' || $8))
      AND ($4::text[] IS NULL OR s.mbid = ANY($4::text[]::uuid[]))
      AND ($5::text IS NULL OR (s.name ILIKE $5 OR s.name ILIKE $12))
      AND ($9::text IS NULL OR s.name ~* $9)
    UNION
    SELECT s.mbid, s.name, s.releases
    FROM public.mb_search_artist s
    WHERE s.name ILIKE $6
      AND ($8::text IS NULL OR s.name ~* $8)
      AND ($4::text[] IS NULL OR s.mbid = ANY($4::text[]::uuid[]))
      AND ($5::text IS NULL OR (s.name ILIKE $5 OR s.name ILIKE $12))
      AND ($9::text IS NULL OR s.name ~* $9))
SELECT h.mbid::text AS mbid, h.name, a.type, a.country::text AS country, h.name AS sort_name, h.score::float8 AS score
FROM (SELECT c.mbid, c.name,
             similarity(c.name, $1)
             + CASE WHEN (lower(c.name) LIKE $3 || '%' AND ($8::text IS NULL OR c.name ~* ('^' || $8)))
                         OR c.mbid IN (SELECT mbid FROM opened) THEN 0.35 ELSE 0 END
             + CASE WHEN (lower(c.name) LIKE $3 AND ($8::text IS NULL OR c.name ~* ('^' || $8 || '$')))
                         OR c.mbid IN (SELECT mbid FROM opened WHERE whole) THEN 0.5 ELSE 0 END
             + 0.3 * ln(1 + c.releases) AS score
      FROM cand c
      -- `genre:` is applied to every arm here, and to the two prefix arms before their 300 cut.
      WHERE ($7::text IS NULL OR c.mbid IN (SELECT ag.artist_mbid FROM public.mb_artist_genre ag
                                           JOIN public.mb_genre g ON g.mbid = ag.genre_mbid
                                           WHERE (lower(g.name) LIKE $7 OR lower(g.name) LIKE $13)
                                             AND ($10::text IS NULL OR g.name ~* ('^' || $10 || '$'))))
      ORDER BY score DESC, c.name ASC, c.mbid ASC LIMIT $2) h
JOIN public.mb_artist a ON a.mbid = h.mbid
ORDER BY h.score DESC, h.name ASC, h.mbid ASC
