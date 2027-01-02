-- $18 to $21 are optional NFD alternatives for $5, $6, $11, $12.
-- $1 free text, $2 limit, $3 `like_pattern(text)`, $4 the release groups to keep or
-- NULL for all, $5 and $6 the `artist:` and `album:` ILIKE patterns, $7 and $8 the `year:`
-- range, $9 `tag:new` (each NULL or false when absent), $10 the free text as an ILIKE
-- pattern when a tag narrows the search, else NULL: it then matches anywhere in "title artist". $11 the
-- `genre:` LIKE pattern, a whole genre name, kept when it is one of the album artist's genres, $12 the
-- `label:` LIKE pattern, a whole label name, kept when the album has a release on it (both NULL when
-- absent). $13 to $17 are regular expressions that hold the punctuation of the free text, `artist:`,
-- `album:`, `genre:` and `label:` to its own spellings, where the LIKE patterns take any character;
-- each is NULL when its value has no punctuation.
--
-- A title prefix can match on its own. Several words can also match inside "title artist"
-- by word similarity. A single word uses the prefix path. For groups outside the search
-- view, the title and artist/title indexes supply live candidates. Ordinary searches rank
-- all of those matches by similarity, title bonuses and log release count before the limit.
-- $22 lists opening marks that the query may omit.
WITH marks AS MATERIALIZED (
    -- Where the titles start that open with a mark and then the query: `low`, up to the query's first wildcard, is
    -- read from the prefix index, and `pattern` and `exact` check the rest.
    SELECT mark || split_part(replace($3, '%', '_'), '_', 1) AS low, repeat('_', length(mark)) || $3 AS pattern,
           '^' || repeat('.', length(mark)) || $13 AS exact
    FROM unnest($22::text[]) mark),
tagged AS NOT MATERIALIZED (
    SELECT $5::text IS NOT NULL OR $6::text IS NOT NULL OR $7::int IS NOT NULL OR $9::bool
           OR $10::text IS NOT NULL OR $11::text IS NOT NULL OR $12::text IS NOT NULL AS value),
labelled AS MATERIALIZED (
    -- Read through `= ANY(ARRAY(..))`, not `IN (SELECT ..)`: under the parameter OR the planner cannot pull
    -- an `IN` up into a join, so it scanned all of mb_search_album (17,000 pages) for a label of 600 albums.
    -- `label:` reads at most the label's first 2000 releases (by id): a big label has tens of thousands, and
    -- each one's album is a random read. A smaller label is read whole.
    SELECT DISTINCT r.release_group_mbid AS mbid
    FROM (SELECT rl.release_mbid FROM public.mb_release_label rl
          JOIN public.mb_label l ON l.mbid = rl.label_mbid
          WHERE $12::text IS NOT NULL AND (lower(l.name) LIKE $12 OR lower(l.name) LIKE $21)
            AND ($17::text IS NULL OR l.name ~* ('^' || $17 || '$'))
          ORDER BY rl.release_mbid LIMIT 2000) held
    JOIN public.mb_release r ON r.mbid = held.release_mbid),
named AS MATERIALIZED (
    -- Artist and title start pairs the search names, for albums of one release by that artist: its leading
    -- words as an artist's whole name with the rest starting the title ("rac hits world vud"), its trailing
    -- words as the start of an artist's name, the last perhaps half typed, with the leading words starting the
    -- title ("world vud rac hi"), and an `artist:` tag's start or a `genre:` tag's artists with the text starting
    -- the title. Explicit tag searches still use bounded lookups. Each row keeps the
    -- words it read as the artist (null for a genre).
    SELECT a.mbid, s.title, s.artist, true AS whole
    FROM (SELECT regexp_split_to_array(lower(btrim($1)), '\s+') AS w) q
    CROSS JOIN LATERAL generate_series(1, cardinality(q.w) - 1) k
    CROSS JOIN LATERAL (SELECT array_to_string(q.w[1:k], ' ') AS artist, array_to_string(q.w[k + 1:], ' ') AS title) s
    CROSS JOIN LATERAL (SELECT mbid FROM public.mb_artist
                        WHERE lower(left(name, 200)) COLLATE "C" = s.artist
                        LIMIT CASE WHEN (SELECT value FROM tagged) THEN 20 END) a
    UNION ALL
    SELECT a.mbid, s.title, s.artist, false
    FROM (SELECT regexp_split_to_array(lower(btrim($1)), '\s+') AS w) q
    CROSS JOIN LATERAL generate_series(2, cardinality(q.w)) k
    CROSS JOIN LATERAL (SELECT array_to_string(q.w[k:], ' ') AS artist, array_to_string(q.w[1:k - 1], ' ') AS title) s
    CROSS JOIN LATERAL (SELECT mbid FROM public.mb_artist
                        WHERE lower(left(name, 200)) COLLATE "C" >= s.artist
                          AND lower(left(name, 200)) COLLATE "C" < s.artist || chr(1114111)
                        ORDER BY lower(left(name, 200)) COLLATE "C"
                        LIMIT CASE WHEN (SELECT value FROM tagged) THEN 20 END) a
    UNION ALL
    (SELECT mbid, lower(btrim($1)), substr($5, 2, length($5) - 2), false FROM public.mb_artist
     WHERE $5::text IS NOT NULL AND lower(left(name, 200)) COLLATE "C" LIKE substr($5, 2, length($5) - 2) || '%'
     ORDER BY lower(left(name, 200)) COLLATE "C" LIMIT 20)
    UNION ALL
    (SELECT mbid, lower(btrim($1)), substr($18, 2, length($18) - 2), false FROM public.mb_artist
     WHERE $18::text IS NOT NULL AND lower(left(name, 200)) COLLATE "C" LIKE substr($18, 2, length($18) - 2) || '%'
     ORDER BY lower(left(name, 200)) COLLATE "C" LIMIT 20)
    UNION ALL
    (SELECT ag.artist_mbid, lower(btrim($1)), NULL, false FROM public.mb_genre g
     JOIN public.mb_artist_genre ag ON ag.genre_mbid = g.mbid
     WHERE $11::text IS NOT NULL AND (lower(g.name) LIKE $11 OR lower(g.name) LIKE $20)
       AND ($16::text IS NULL OR g.name ~* ('^' || $16 || '$'))
     LIMIT 20)),
crowded AS MATERIALIZED (
    -- Pairs whose artist read stopped at 20 names, so the artist may be past them ("and caberoz the", with
    -- thousands of artists named The): their albums are read by the whole title instead, below, and, where more
    -- than 20 albums share that title too, from 0117's view of such albums by title and artist name.
    SELECT title, artist, whole FROM named
    WHERE (SELECT value FROM tagged) AND artist IS NOT NULL AND title <> ''
    GROUP BY title, artist, whole HAVING count(*) = 20),
live_groups AS MATERIALIZED (
    -- Exclude view rows before UNION deduplicates the live candidates. Keep the
    -- ordinary title prefix unbounded and visible to the anti join planner.
    SELECT g.mbid, g.name, g."type", g.artist_mbid
    FROM public.mb_release_group g CROSS JOIN tagged t
    WHERE NOT t.value AND $3 <> '' AND lower(left(g.name, 200)) COLLATE "C" LIKE $3 || '%'
      AND ($4::text[] IS NULL OR g.mbid = ANY($4::text[]::uuid[]))
      AND NOT EXISTS (SELECT FROM public.mb_search_album v WHERE v.mbid = g.mbid)
    UNION
    SELECT g.mbid, g.name, g."type", g.artist_mbid
    FROM ((SELECT mbid, name, "type", artist_mbid FROM public.mb_release_group CROSS JOIN tagged t
           WHERE t.value AND $1 <> '' AND lower(left(name, 200)) COLLATE "C" LIKE $3 || '%'
             AND ($4::text[] IS NULL OR mbid = ANY($4::text[]::uuid[]))
           ORDER BY lower(left(name, 200)) COLLATE "C" LIMIT 300)
          UNION
          (SELECT mbid, name, "type", artist_mbid FROM public.mb_release_group
           WHERE $6::text IS NOT NULL AND lower(left(name, 200)) COLLATE "C" LIKE substr($6, 2, length($6) - 2) || '%'
           ORDER BY lower(left(name, 200)) COLLATE "C" LIMIT 300)
          UNION
          (SELECT mbid, name, "type", artist_mbid FROM public.mb_release_group
           WHERE $19::text IS NOT NULL AND lower(left(name, 200)) COLLATE "C" LIKE substr($19, 2, length($19) - 2) || '%'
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
          (SELECT x.mbid, x.name, x."type", x.artist_mbid FROM (SELECT DISTINCT mbid, title FROM named) n CROSS JOIN tagged t
           CROSS JOIN LATERAL (SELECT mbid, name, "type", artist_mbid FROM public.mb_release_group
                               WHERE artist_mbid = n.mbid AND lower(left(name, 200)) COLLATE "C" >= n.title
                                 AND lower(left(name, 200)) COLLATE "C" < n.title || chr(1114111)
                               ORDER BY lower(left(name, 200)) COLLATE "C"
                               LIMIT CASE WHEN (SELECT value FROM tagged) THEN 20 END) x
           ORDER BY CASE WHEN t.value THEN n.title = '' END
           LIMIT CASE WHEN (SELECT value FROM tagged) THEN 100 END)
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
    WHERE ($4::text[] IS NULL OR g.mbid = ANY($4::text[]::uuid[]))
      -- Keep the indexed membership probe correlated. With stale statistics a join
      -- can put the whole view on the inside of a nested loop.
      AND NOT EXISTS (SELECT FROM public.mb_search_album v WHERE v.mbid = g.mbid OFFSET 0)),
single AS MATERIALIZED (
    SELECT g.mbid, g.name, g."type", g.artist_mbid, a.name AS artist_name, r.year, r.releases,
           g.name || ' ' || coalesce(a.name, '') AS search_text
    FROM live_groups g
    CROSS JOIN LATERAL (
        SELECT count(*)::integer AS releases,
               CASE WHEN $7::int IS NOT NULL OR $9::bool THEN min(x.year) END AS year
        -- Express the UUID probe as a point range so an obsolete count of
        -- distinct groups cannot turn this per-group read into a table scan.
        FROM public.mb_release x WHERE x.release_group_mbid BETWEEN g.mbid AND g.mbid
    ) r
    LEFT JOIN LATERAL (SELECT name FROM public.mb_artist a WHERE a.mbid = g.artist_mbid LIMIT 1) a ON true
    WHERE r.releases > 0),
album AS NOT MATERIALIZED (
    SELECT mbid, name, type, artist_mbid, artist_name, year, releases, search_text, false AS live
    FROM public.mb_search_album
    UNION ALL
    SELECT mbid, name, type, artist_mbid, artist_name, year, releases, search_text, true FROM single),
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
                 name || ' ' || coalesce(artist_name, '') AS search_text
          FROM album) s
    CROSS JOIN tagged t
    WHERE t.value AND lower(s.name) LIKE $3 || '%'
      AND ($13::text IS NULL OR s.name ~* ('^' || $13))
      AND ($4::text[] IS NULL OR s.mbid = ANY($4::text[]::uuid[]))
      AND ($5::text IS NULL OR ((s.search_text ILIKE $5 OR s.search_text ILIKE $18) AND (s.artist_name ILIKE $5 OR s.artist_name ILIKE $18)))
      AND ($14::text IS NULL OR s.artist_name ~* $14)
      AND ($6::text IS NULL OR ((s.search_text ILIKE $6 OR s.search_text ILIKE $19) AND (s.name ILIKE $6 OR s.name ILIKE $19)))
      AND ($15::text IS NULL OR s.name ~* $15)
      AND ($7::int IS NULL OR s.year BETWEEN $7 AND $8)
      AND (NOT $9::bool OR s.year = extract(year FROM now() AT TIME ZONE 'UTC'))
      AND ($11::text IS NULL OR s.artist_mbid IN (SELECT ag.artist_mbid FROM public.mb_artist_genre ag
                                        JOIN public.mb_genre g ON g.mbid = ag.genre_mbid
                                        WHERE (lower(g.name) LIKE $11 OR lower(g.name) LIKE $20)
                                          AND ($16::text IS NULL OR g.name ~* ('^' || $16 || '$'))))
      AND ($12::text IS NULL OR s.mbid = ANY(ARRAY(SELECT mbid FROM labelled)))
    ORDER BY lower(s.name) LIKE $3 DESC, s.releases DESC, s.mbid ASC
    LIMIT 300),
tagged_cand AS (
    SELECT mbid, name, artist_name, releases, search_text FROM starts
    UNION
    SELECT s.mbid, s.name, s.artist_name, s.releases, s.search_text
    FROM album s
    CROSS JOIN tagged t
    WHERE t.value
      AND ((position(' ' in $1) > 0 AND ($1 ~ '[^ ]{4}' OR (SELECT count(*) FROM starts) < $2)
            AND $1 <% s.search_text)
           OR (s.search_text ILIKE $10 AND ($13::text IS NULL OR s.search_text ~* $13)))
      AND ($4::text[] IS NULL OR s.mbid = ANY($4::text[]::uuid[]))
      AND ($5::text IS NULL OR ((s.search_text ILIKE $5 OR s.search_text ILIKE $18) AND (s.artist_name ILIKE $5 OR s.artist_name ILIKE $18)))
      AND ($14::text IS NULL OR s.artist_name ~* $14)
      AND ($6::text IS NULL OR ((s.search_text ILIKE $6 OR s.search_text ILIKE $19) AND (s.name ILIKE $6 OR s.name ILIKE $19)))
      AND ($15::text IS NULL OR s.name ~* $15)
      AND ($7::int IS NULL OR s.year BETWEEN $7 AND $8)
      AND (NOT $9::bool OR s.year = extract(year FROM now() AT TIME ZONE 'UTC'))
      AND ($11::text IS NULL OR s.artist_mbid IN (SELECT ag.artist_mbid FROM public.mb_artist_genre ag
                                        JOIN public.mb_genre g ON g.mbid = ag.genre_mbid
                                        WHERE (lower(g.name) LIKE $11 OR lower(g.name) LIKE $20)
                                          AND ($16::text IS NULL OR g.name ~* ('^' || $16 || '$'))))
      AND ($12::text IS NULL OR s.mbid = ANY(ARRAY(SELECT mbid FROM labelled)))),
cand AS (
    SELECT mbid, name, artist_name, releases, search_text FROM tagged_cand
    UNION ALL
    -- The ordinary predicates can use the prefix and trigram indexes together.
    -- Each album is scored once even if both predicates match.
    SELECT s.mbid, s.name, s.artist_name, s.releases, s.search_text
    FROM album s
    CROSS JOIN tagged t
    WHERE NOT t.value
      AND ((lower(s.name) LIKE $3 || '%' AND ($13::text IS NULL OR s.name ~* ('^' || $13)))
           OR (position(' ' in $1) > 0 AND $1 <% s.search_text))
      AND ($4::text[] IS NULL OR s.mbid = ANY($4::text[]::uuid[]))
    UNION ALL
    SELECT s.mbid, s.name, s.artist_name, s.releases, s.search_text
    FROM (SELECT DISTINCT ON (mbid) * FROM opened ORDER BY mbid, whole DESC) s
    WHERE NOT ((lower(s.name) LIKE $3 || '%' AND ($13::text IS NULL OR s.name ~* ('^' || $13)))
               OR (position(' ' in $1) > 0 AND $1 <% s.search_text)))
SELECT h.mbid::text AS mbid, h.name AS title, a."type" AS type, a.year,
       a.artist_mbid::text AS artist_mbid, h.artist_name AS artist, h.name AS sort_name, h.score::float8 AS score
FROM (SELECT c.mbid, c.name, c.artist_name,
             -- An unfinished ASCII word of k = 2 or 3 characters shares its first k
             -- padded trigrams with the title. If the last pair never occurs again,
             -- the query's final (space-padded) trigram is absent even in the artist.
             -- Word similarity is exactly k/(k+1). The next letter and the first
             -- word's ending add two distinct non-query trigrams, so both whole
             -- similarities are <= k/(k+3) <= 0.8*k/(k+1). Keep pg_trgm's real
             -- precision before weighting, and include only the prefix bonus.
             CASE WHEN $1 COLLATE "C" ~ '^[A-Za-z0-9]{2,3}$' AND $3 = lower($1) AND lower('I') = 'i'
                       AND lower(left(c.name, length($1))) = $3
                       AND substr(c.name, length($1) + 1, 1) COLLATE "C" ~ '^[A-Za-z0-9]$'
                       AND octet_length(c.search_text) = length(c.search_text)
                       AND strpos(substr(lower(c.search_text COLLATE "C"), length($1)), right($3, 2)) = 0
                  THEN 0.8 * (length($1)::real / (length($1) + 1)::real) + 0.35
                  ELSE
                    -- A complete leading word sequence already has word similarity 1.
                    CASE WHEN $1 COLLATE "C" ~ '^[A-Za-z0-9 ]+$' AND starts_with(lower(c.name), lower($1) || ' ')
                         THEN greatest(similarity(c.name, $1), 0.8::double precision)
                         ELSE greatest(similarity(c.name, $1), similarity(c.search_text, $1),
                                       0.8 * word_similarity($1, c.search_text))
                    END
                    + CASE WHEN lower(c.name) LIKE $3 || '%' AND ($13::text IS NULL OR c.name ~* ('^' || $13)) OR c.mbid IN (SELECT mbid FROM opened) THEN 0.35 ELSE 0 END
                    + CASE WHEN lower(c.name) LIKE $3 AND ($13::text IS NULL OR c.name ~* ('^' || $13 || '$')) OR c.mbid IN (SELECT mbid FROM opened WHERE whole) THEN 0.5 ELSE 0 END
             END
             + 0.3 * ln(1 + c.releases) AS score
      FROM cand c
      ORDER BY score DESC, c.name ASC, c.mbid ASC LIMIT $2) h
-- One lookup per shown album: a join against the whole union is planned as a hash over every row of the view.
CROSS JOIN LATERAL (
    SELECT "type", artist_mbid,
           CASE WHEN x.live AND $7::int IS NULL AND NOT $9::bool
                THEN (SELECT min(r.year) FROM public.mb_release r WHERE r.release_group_mbid = x.mbid)
                ELSE x.year END AS year
    FROM album x WHERE x.mbid = h.mbid LIMIT 1
) a
ORDER BY h.score DESC, h.name ASC, h.mbid ASC
