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
-- $18 holds the marks a title may open with before the text, empty when a tag narrows the search; a text of
-- marks alone comes as an empty $1 and its escaped marks in $3.
WITH marks AS MATERIALIZED (
    -- Where the titles start that open with a mark and then the query: `low`, up to the query's first wildcard, is
    -- read from the prefix index, and `pattern` and `exact` check the rest.
    SELECT mark || split_part(replace($3, '%', '_'), '_', 1) AS low, repeat('_', length(mark)) || $3 AS pattern,
           '^' || repeat('.', length(mark)) || $13 AS exact
    FROM unnest($18::text[]) mark),
labelled AS MATERIALIZED (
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
named AS MATERIALIZED (
    -- Artist and title start pairs the search names, for albums of one release by that artist: its leading
    -- words as an artist's whole name with the rest starting the title ("rac hits world vud"), its trailing
    -- words as the start of an artist's name, the last perhaps half typed, with the leading words starting the
    -- title ("world vud rac hi"), and an `artist:` tag's start or a `genre:` tag's artists with the text starting
    -- the title. At most 20 artists each, by name in order from migration 0115's name index, so a common word
    -- costs the same as a rare one. Each row keeps the words it read as the artist (null for a genre).
    SELECT a.mbid, s.title, s.artist, true AS whole
    FROM (SELECT regexp_split_to_array(lower(btrim($1)), '\s+') AS w) q
    CROSS JOIN LATERAL generate_series(1, cardinality(q.w) - 1) k
    CROSS JOIN LATERAL (SELECT array_to_string(q.w[1:k], ' ') AS artist, array_to_string(q.w[k + 1:], ' ') AS title) s
    CROSS JOIN LATERAL (SELECT mbid FROM public.mb_artist
                        WHERE lower(left(name, 200)) COLLATE "C" = s.artist LIMIT 20) a
    UNION ALL
    SELECT a.mbid, s.title, s.artist, false
    FROM (SELECT regexp_split_to_array(lower(btrim($1)), '\s+') AS w) q
    CROSS JOIN LATERAL generate_series(2, cardinality(q.w)) k
    CROSS JOIN LATERAL (SELECT array_to_string(q.w[k:], ' ') AS artist, array_to_string(q.w[1:k - 1], ' ') AS title) s
    CROSS JOIN LATERAL (SELECT mbid FROM public.mb_artist
                        WHERE lower(left(name, 200)) COLLATE "C" >= s.artist
                          AND lower(left(name, 200)) COLLATE "C" < s.artist || chr(1114111)
                        ORDER BY lower(left(name, 200)) COLLATE "C" LIMIT 20) a
    UNION ALL
    (SELECT mbid, lower(btrim($1)), substr($5, 2, length($5) - 2), false FROM public.mb_artist
     WHERE $5::text IS NOT NULL AND lower(left(name, 200)) COLLATE "C" LIKE substr($5, 2, length($5) - 2) || '%'
     ORDER BY lower(left(name, 200)) COLLATE "C" LIMIT 20)
    UNION ALL
    (SELECT ag.artist_mbid, lower(btrim($1)), NULL, false FROM public.mb_genre g
     JOIN public.mb_artist_genre ag ON ag.genre_mbid = g.mbid
     WHERE $11::text IS NOT NULL AND lower(g.name) LIKE $11
       AND ($16::text IS NULL OR g.name ~* ('^' || $16 || '$'))
     LIMIT 20)),
crowded AS MATERIALIZED (
    -- Pairs whose artist read stopped at 20 names, so the artist may be past them ("and caberoz the", with
    -- thousands of artists named The): their albums are read by the whole title instead, below, and, where more
    -- than 20 albums share that title too, from 0116's view of such albums by title and artist name.
    SELECT title, artist, whole FROM named
    WHERE artist IS NOT NULL AND title <> ''
    GROUP BY title, artist, whole HAVING count(*) = 20),
single AS MATERIALIZED (
    -- Albums the view leaves out for having one release, each with its live release count and first year:
    -- the first 300 release groups whose title starts with the text, or with an `album:` tag, in title order
    -- from the prefix index (migration 0114); for each named pair, the artist's first 20 albums whose title
    -- starts with the pair's, from 0115's artist and title index, 100 in all, pairs with a title first; for each
    -- crowded pair, the first 20 groups with exactly its title (0114) whose artist's name is the pair's, and the
    -- first 20 with that title and artist name in mb_search_album_pair (0116), which holds the albums whose title
    -- and artist's name more than 20 others share as of its last refresh, an arm between the `pairs` markers that
    -- is left out until the mirror has that view and the API may read it; and the label's albums. A group the view holds is left to the view, so no album is a candidate twice. The whole name and
    -- its punctuation are checked below, as every candidate's are; checking them in the title reads too makes
    -- the planner expect a few rows, and it then sorts every group with the prefix (40,000 heap blocks for
    -- "love") instead of stopping at 300.
    SELECT g.mbid, g.name, g."type" AS type, g.artist_mbid, a.name AS artist_name, r.year, r.releases,
           g.name || ' ' || coalesce(a.name, '') AS search_text
    FROM ((SELECT mbid, name, "type", artist_mbid FROM public.mb_release_group
           WHERE $3 <> '' AND lower(left(name, 200)) COLLATE "C" LIKE $3 || '%'
             AND ($4::text[] IS NULL OR mbid = ANY($4::text[]::uuid[]))
           ORDER BY lower(left(name, 200)) COLLATE "C" LIMIT 300)
          UNION
          (SELECT mbid, name, "type", artist_mbid FROM public.mb_release_group
           WHERE $6::text IS NOT NULL AND lower(left(name, 200)) COLLATE "C" LIKE substr($6, 2, length($6) - 2) || '%'
           ORDER BY lower(left(name, 200)) COLLATE "C" LIMIT 300)
          UNION
          (SELECT x.mbid, x.name, x."type", x.artist_mbid FROM marks m
           CROSS JOIN LATERAL (SELECT mbid, name, "type", artist_mbid FROM public.mb_release_group
                               WHERE $13::text IS NULL
                                 AND lower(left(name, 200)) COLLATE "C" >= m.low
                                 AND lower(left(name, 200)) COLLATE "C" < m.low || chr(1114111)
                                 AND ($4::text[] IS NULL OR mbid = ANY($4::text[]::uuid[]))
                               ORDER BY lower(left(name, 200)) COLLATE "C" LIMIT 100) x
           ORDER BY length(x.name), x.mbid LIMIT 300)
          UNION
          (WITH RECURSIVE walk AS (
               SELECT m.low, hit.k COLLATE "default" AS k,
                      substr(hit.k COLLATE "default", length(m.low) + 1) !~ '[[:alnum:]]' AS whole
               FROM marks m
               CROSS JOIN LATERAL (
                   SELECT lower(left(name, 200)) COLLATE "C" AS k
                   FROM public.mb_release_group
                   WHERE $13::text IS NULL AND $3 <> ''
                     AND lower(left(name, 200)) COLLATE "C" >= m.low
                     AND lower(left(name, 200)) COLLATE "C" < m.low || chr(1114111)
                   ORDER BY lower(left(name, 200)) COLLATE "C"
                   LIMIT 1) hit
               UNION ALL
               SELECT w.low, hit.k COLLATE "default",
                      substr(hit.k COLLATE "default", length(w.low) + 1) !~ '[[:alnum:]]'
               FROM walk w
               CROSS JOIN LATERAL (
                   SELECT CASE WHEN w.whole THEN NULL::text[]
                               ELSE regexp_match(substr(w.k, length(w.low) + 1), '^([^[:alnum:]]*)([[:alnum:]])')
                          END AS rm) r
               CROSS JOIN LATERAL (
                   SELECT CASE
                       WHEN w.whole OR r.rm IS NULL OR ascii(r.rm[2]) >= 1114111 THEN w.k || chr(1)
                       ELSE w.low || r.rm[1] || CASE
                           WHEN ascii(r.rm[2]) BETWEEN 48 AND 57 THEN ':'
                           WHEN ascii(r.rm[2]) BETWEEN 65 AND 90 THEN '['
                           WHEN ascii(r.rm[2]) BETWEEN 97 AND 122 THEN '{'
                           WHEN ascii(r.rm[2]) BETWEEN 223 AND 246 THEN chr(247)
                           WHEN ascii(r.rm[2]) BETWEEN 248 AND 687 THEN chr(688)
                           WHEN ascii(r.rm[2]) BETWEEN 945 AND 969 THEN chr(970)
                           WHEN ascii(r.rm[2]) BETWEEN 1072 AND 1103 THEN chr(1104)
                           WHEN ascii(r.rm[2]) BETWEEN 1488 AND 1514 THEN chr(1515)
                           WHEN ascii(r.rm[2]) BETWEEN 1569 AND 1594 THEN chr(1595)
                           WHEN ascii(r.rm[2]) BETWEEN 1601 AND 1610 THEN chr(1611)
                           WHEN ascii(r.rm[2]) BETWEEN 2309 AND 2361 THEN chr(2362)
                           WHEN ascii(r.rm[2]) BETWEEN 3585 AND 3630 THEN chr(3631)
                           WHEN ascii(r.rm[2]) BETWEEN 12353 AND 12438 THEN chr(12439)
                           WHEN ascii(r.rm[2]) BETWEEN 12449 AND 12538 THEN chr(12539)
                           WHEN ascii(r.rm[2]) BETWEEN 19968 AND 40959 THEN chr(40960)
                           WHEN ascii(r.rm[2]) BETWEEN 44032 AND 55203 THEN chr(55204)
                           WHEN ascii(r.rm[2]) = 55295 THEN chr(57344)
                           ELSE chr(ascii(r.rm[2]) + 1)
                       END
                   END AS probe) nxt
               CROSS JOIN LATERAL (
                   SELECT lower(left(name, 200)) COLLATE "C" AS k
                   FROM public.mb_release_group
                   WHERE lower(left(name, 200)) COLLATE "C" >= nxt.probe
                     AND lower(left(name, 200)) COLLATE "C" < w.low || chr(1114111)
                   ORDER BY lower(left(name, 200)) COLLATE "C"
                   LIMIT 1) hit)
           SELECT g.mbid, g.name, g."type", g.artist_mbid
           FROM walk w
           CROSS JOIN LATERAL (
               SELECT rg.mbid, rg.name, rg."type", rg.artist_mbid
               FROM public.mb_release_group rg
               WHERE lower(left(rg.name, 200)) COLLATE "C" = w.k
                 AND substr(lower(rg.name), length(w.low) + 1) !~ '[[:alnum:]]'
                 AND ($4::text[] IS NULL OR rg.mbid = ANY($4::text[]::uuid[]))
                 AND EXISTS (SELECT FROM public.mb_release r WHERE r.release_group_mbid = rg.mbid)
                 AND NOT EXISTS (SELECT FROM public.mb_search_album v WHERE v.mbid = rg.mbid)
               LIMIT 20) g
           WHERE w.whole
           LIMIT 100)
          UNION
          (SELECT x.mbid, x.name, x."type", x.artist_mbid FROM marks m
           CROSS JOIN LATERAL (SELECT mbid, name, "type", artist_mbid,
                                      name ~* (m.exact || '[^[:alnum:]]*$') AS whole
                               FROM public.mb_release_group
                               WHERE $13::text IS NOT NULL
                                 AND lower(left(name, 200)) COLLATE "C" >= m.low
                                 AND lower(left(name, 200)) COLLATE "C" < m.low || chr(1114111)
                                 AND lower(name) LIKE m.pattern || '%' AND name ~* m.exact
                                 AND ($4::text[] IS NULL OR mbid = ANY($4::text[]::uuid[]))
                               ORDER BY whole DESC, lower(left(name, 200)) COLLATE "C" LIMIT 100) x
           ORDER BY x.whole DESC, length(x.name), x.mbid LIMIT 300)
          UNION
          (SELECT x.mbid, x.name, x."type", x.artist_mbid FROM (SELECT DISTINCT mbid, title FROM named) n
           CROSS JOIN LATERAL (SELECT mbid, name, "type", artist_mbid FROM public.mb_release_group
                               WHERE artist_mbid = n.mbid AND lower(left(name, 200)) COLLATE "C" >= n.title
                                 AND lower(left(name, 200)) COLLATE "C" < n.title || chr(1114111)
                               ORDER BY lower(left(name, 200)) COLLATE "C" LIMIT 20) x
           ORDER BY n.title = '' LIMIT 100)
          UNION
          SELECT g.mbid, g.name, g."type", g.artist_mbid FROM crowded c
          CROSS JOIN LATERAL (SELECT mbid, name, "type", artist_mbid FROM public.mb_release_group
                              WHERE lower(left(name, 200)) COLLATE "C" = c.title LIMIT 20) g
          JOIN public.mb_artist a ON a.mbid = g.artist_mbid
          WHERE CASE WHEN c.whole THEN lower(left(a.name, 200)) = c.artist
                     ELSE lower(left(a.name, 200)) LIKE c.artist || '%' END
          UNION
          /* pairs:begin */SELECT g.mbid, g.name, g."type", g.artist_mbid FROM crowded c
          CROSS JOIN LATERAL (SELECT p.mbid FROM public.mb_search_album_pair p
                              WHERE p.title = c.title COLLATE "C" AND p.artist >= c.artist COLLATE "C"
                                AND p.artist < (CASE WHEN c.whole THEN c.artist || chr(1) ELSE c.artist || chr(1114111) END) COLLATE "C"
                              LIMIT 20) p
          JOIN public.mb_release_group g ON g.mbid = p.mbid
          UNION
          /* pairs:end */SELECT mbid, name, "type", artist_mbid FROM public.mb_release_group
          WHERE mbid = ANY(ARRAY(SELECT mbid FROM labelled))) g
    CROSS JOIN LATERAL (SELECT count(*)::integer AS releases, min(x.year) AS year
                        FROM public.mb_release x WHERE x.release_group_mbid = g.mbid) r
    LEFT JOIN public.mb_artist a ON a.mbid = g.artist_mbid
    WHERE r.releases > 0 AND ($4::text[] IS NULL OR g.mbid = ANY($4::text[]::uuid[]))
      AND NOT EXISTS (SELECT FROM public.mb_search_album v WHERE v.mbid = g.mbid)),
album AS NOT MATERIALIZED (
    SELECT mbid, name, type, artist_mbid, artist_name, year, releases, search_text FROM public.mb_search_album
    UNION ALL
    SELECT mbid, name, type, artist_mbid, artist_name, year, releases, search_text FROM single),
opened AS MATERIALIZED (
    -- Titles that open with a mark the query lacks, or that the query lost ("#SELFIE", "“Heroes”"): the 300 most
    -- released behind each mark, those with the query's words and no others first. They score as if the mark
    -- were not there. No tag is checked, as there are no marks when one is set.
    SELECT s.* FROM marks m
    CROSS JOIN LATERAL (
        SELECT mbid, name, artist_name, releases, name || ' ' || coalesce(artist_name, '') AS search_text,
               CASE WHEN m.exact IS NULL THEN substr(lower(name), length(m.low) + 1) !~ '[[:alnum:]]'
                    ELSE name ~* (m.exact || '[^[:alnum:]]*$') END AS whole
        FROM album
        WHERE lower(name) ~>=~ m.low AND lower(name) ~<~ (m.low || chr(1114111))
          AND lower(name) LIKE m.pattern || '%' AND (m.exact IS NULL OR name ~* m.exact)
          AND ($4::text[] IS NULL OR mbid = ANY($4::text[]::uuid[]))
        ORDER BY whole DESC, releases DESC, mbid LIMIT 300) s),
starts AS MATERIALIZED (
    SELECT s.mbid, s.name, s.artist_name, s.releases, s.search_text
    FROM (SELECT mbid, name, artist_mbid, artist_name, releases, year,
                 name || ' ' || coalesce(artist_name, '') AS search_text, search_text AS indexed
          FROM album) s
    WHERE lower(s.name) LIKE $3 || '%'
      AND ($13::text IS NULL OR s.name ~* ('^' || $13))
      AND ($4::text[] IS NULL OR s.mbid = ANY($4::text[]::uuid[]))
      AND ($5::text IS NULL OR (s.indexed ILIKE $5 AND s.artist_name ILIKE $5))
      AND ($14::text IS NULL OR s.artist_name ~* $14)
      AND ($6::text IS NULL OR (s.indexed ILIKE $6 AND s.name ILIKE $6))
      AND ($15::text IS NULL OR s.name ~* $15)
      AND ($7::int IS NULL OR s.year BETWEEN $7 AND $8)
      AND (NOT $9::bool OR s.year = extract(year FROM now() AT TIME ZONE 'UTC'))
      AND ($11::text IS NULL OR s.artist_mbid IN (SELECT ag.artist_mbid FROM public.mb_artist_genre ag
                                        JOIN public.mb_genre g ON g.mbid = ag.genre_mbid
                                        WHERE lower(g.name) LIKE $11
                                          AND ($16::text IS NULL OR g.name ~* ('^' || $16 || '$'))))
      AND ($12::text IS NULL OR s.mbid = ANY(ARRAY(SELECT mbid FROM labelled)))
    ORDER BY lower(s.name) LIKE $3 DESC, s.releases DESC, s.mbid ASC LIMIT 300),
bar AS MATERIALIZED (
    -- A score is a similarity, at most 1, plus up to 0.85 for how the title starts, plus the release count's
    -- part. `least` is at most the lowest score in a full page of prefix rows, so a row with fewer releases than
    -- `plain` (`prefixed` when its title starts with the query) cannot reach the page. 0.001 allows for rounding.
    SELECT ceil(exp((least - 1) / 0.3) - 1.001)::bigint AS plain, ceil(exp((least - 1.85) / 0.3) - 1.001)::bigint AS prefixed
    FROM (SELECT min(0.8 * word_similarity($1, search_text) + 0.35
                     + CASE WHEN lower(name) LIKE $3 AND ($13::text IS NULL OR name ~* ('^' || $13 || '$')) THEN 0.5 ELSE 0 END
                     + 0.3 * ln(1 + releases)) AS least
          FROM (SELECT * FROM starts LIMIT $2) f HAVING count(*) = $2) b),
cand AS (
    SELECT mbid, name, artist_name, releases, search_text FROM starts
    UNION
    SELECT mbid, name, artist_name, releases, search_text FROM opened
    UNION
    SELECT s.mbid, s.name, s.artist_name, s.releases, s.search_text
    FROM album s
    WHERE s.releases >= coalesce((SELECT prefixed FROM bar), 0)
      AND (s.releases >= coalesce((SELECT plain FROM bar), 0) OR lower(s.name) LIKE $3 || '%')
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
      AND ((position(' ' in $1) > 0 AND ($1 ~ '[^ ]{4}' OR (SELECT count(*) FROM starts) < $2)
            AND $1 <% s.search_text)
           OR (s.search_text ILIKE $10 AND ($13::text IS NULL OR s.search_text ~* $13)))),
kept AS MATERIALIZED (
    SELECT c.mbid, c.name, c.artist_name, c.search_text,
           CASE WHEN (lower(c.name) LIKE $3 || '%' AND ($13::text IS NULL OR c.name ~* ('^' || $13)))
                     OR c.mbid IN (SELECT mbid FROM opened) THEN 0.35 ELSE 0 END AS starting,
           CASE WHEN (lower(c.name) LIKE $3 AND ($13::text IS NULL OR c.name ~* ('^' || $13 || '$')))
                     OR c.mbid IN (SELECT mbid FROM opened WHERE whole) THEN 0.5 ELSE 0 END AS whole,
           0.3 * ln(1 + c.releases) AS weight
    FROM cand c)
SELECT h.mbid::text AS mbid, h.name AS title, a."type" AS type, a.year,
       a.artist_mbid::text AS artist_mbid, h.artist_name AS artist
FROM (SELECT c.mbid, c.name, c.artist_name,
             greatest(similarity(c.name, $1), similarity(c.search_text, $1),
                      0.8 * word_similarity($1, c.search_text))
             + c.starting + c.whole + c.weight AS score
      FROM kept c
      -- `bar`'s cut again, over every candidate: a row goes when even a similarity of 1 would score it under a
      -- full page of others. A common word ("man man") brings thousands of candidates, and most go here.
      WHERE c.starting + c.whole + c.weight >= coalesce((
          SELECT min(0.8 * word_similarity($1, f.search_text) + f.starting + f.whole + f.weight)
          FROM (SELECT * FROM kept ORDER BY starting + whole + weight DESC LIMIT $2) f
          HAVING count(*) = $2) - 1.001, 0)
      ORDER BY score DESC, c.name ASC, c.mbid ASC LIMIT $2) h
-- One lookup per shown album: a join against the whole union is planned as a hash over every row of the view.
CROSS JOIN LATERAL (SELECT "type", year, artist_mbid FROM album x WHERE x.mbid = h.mbid LIMIT 1) a
ORDER BY h.score DESC, h.name ASC, h.mbid ASC
