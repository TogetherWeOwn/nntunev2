-- $20 to $24 are optional NFD alternatives for $5, $6, $7, $12, $13.
-- $1 free text, $2 limit, $3 `like_pattern(text)`, $4 the recordings to keep or NULL
-- for all, $5 `artist:`, $6 `album:` and $7 `track:` ILIKE patterns, $8 and $9 the
-- `year:` range, $10 `tag:new`, $11 as albums.sql's $10, $12 the `genre:` and $13 the `label:` LIKE patterns
-- (the track artist's genres; albums with a release on the label), $14 to $19 as albums.sql's $13
-- to $17 for the free text, `artist:`, `album:`, `track:`, `genre:` and `label:`.
-- As albums.sql, with the release group's release count as popularity; the year is the canonical
-- release's, the album the group's.
-- A symbol-only title is shown as its alias (`mb_recording_display_title`) and is
-- found by both: the alias is scored the way the title is, and the best of a
-- recording's two scores is kept. An edition's own title (0105's `mb_track.title`) is found the way a
-- title is, through `mb_search_edition` (tests/fixtures/mb_search_edition.sql), and its row is that
-- edition: its release, and the position printing the title (`medium_no`, `track_no`, which only such
-- a row has). The arm between the `editions` markers is left out until the mirror has that view.
-- Any other row shows the title its release prints at the recording's first position there (read
-- through `to_jsonb`, so the column may be absent). Everything between the `titles` markers, that arm
-- included, is left out while the mirror does not vouch for its titles (`catalogue_search::Editions`).
-- Full search takes the 300 most released titles that start with the query, read from the covering
-- prefix index (migration 0078) without visiting the heap, so a short prefix costs the same as a
-- long one. Only when those do not fill the page,
-- several words add what `<%` finds inside "title artist" (an artist's tracks: "taylor swift");
-- that reads the heap and is the slow part. The tag filters are written twice, once before
-- the 300 cut and once over everything.
-- $25 holds the marks a title may open with before the text, empty when a tag narrows the search; a text of
-- marks alone comes as an empty $1 and its escaped marks in $3.
-- $26 selects prefix-only suggestions. Neither whole-title priority, popularity alone
-- nor alphabetical order bounds the suggestion score. Use LIMIT NULL on all three
-- prefix reads and cut the page only after choosing one title per recording.
WITH marks AS MATERIALIZED (
    -- Where the titles start that open with a mark and then the query: `low`, up to the query's first wildcard, is
    -- read from the prefix index, and `pattern` and `exact` check the rest.
    SELECT mark || split_part(replace($3, '%', '_'), '_', 1) AS low, repeat('_', length(mark)) || $3 AS pattern,
           '^' || repeat('.', length(mark)) || $14 AS exact
    FROM unnest($25::text[]) mark WHERE $3 <> ''),
albums AS MATERIALIZED (
    -- `album:` keeps the tracks of the 10 most released matching albums: "love" names thousands, and
    -- each track costs a random read.
    SELECT al.mbid FROM public.mb_search_album al
    WHERE $6::text IS NOT NULL AND (al.search_text ILIKE $6 OR al.search_text ILIKE $21) AND (al.name ILIKE $6 OR al.name ILIKE $21)
      AND ($16::text IS NULL OR al.name ~* $16)
    ORDER BY al.releases DESC, al.mbid LIMIT 10),
labelled AS MATERIALIZED (
    -- `label:` reads at most the label's first 2000 releases (by id): a big label has tens of thousands, and
    -- each one's album is a random read. A smaller label is read whole.
    SELECT DISTINCT r.release_group_mbid AS mbid
    FROM (SELECT rl.release_mbid FROM public.mb_release_label rl
          JOIN public.mb_label l ON l.mbid = rl.label_mbid
          WHERE $13::text IS NOT NULL AND (lower(l.name) LIKE $13 OR lower(l.name) LIKE $24)
            AND ($19::text IS NULL OR l.name ~* ('^' || $19 || '$'))
          ORDER BY rl.release_mbid LIMIT 2000) held
    JOIN public.mb_release r ON r.mbid = held.release_mbid),
-- Display aliases have only a recording key. Share the ordinary prefix scan and
-- test one wildcard pattern per opening length before checking the actual marks.
alias_prefixes AS MATERIALIZED (
    SELECT d.recording_mbid, d.title FROM public.mb_recording_display_title d
    WHERE lower(d.title) LIKE $3 || '%'
       OR lower(d.title) LIKE ANY (ARRAY(SELECT DISTINCT pattern || '%' FROM marks))),
opened AS MATERIALIZED (
    -- Titles behind a mark the query lacks or lost (#SELFIE, “Heroes”), plus display aliases.
    -- Full search keeps up to 300 per mark with whole titles first. Both paths score the
    -- confirmed canonical print as if its opening mark were absent.
    SELECT s.* FROM marks m
    CROSS JOIN LATERAL (
        SELECT st.mbid, coalesce(/* titles:begin */pt.t, /* titles:end */st.title) AS title,
               st.artist_name, st.release_mbid, st.release_group_mbid, st.pop,
               coalesce(/* titles:begin */pt.t, /* titles:end */st.title) || ' ' || coalesce(st.artist_name, '') AS search_text,
               coalesce(/* titles:begin */CASE WHEN pt.t IS NOT NULL AND pt.marked
                   THEN EXISTS (SELECT FROM marks mk
                                WHERE starts_with(lower(pt.t), mk.low)
                                  AND lower(pt.t) LIKE mk.pattern || '%'
                                  AND (mk.exact IS NULL OR pt.t ~* mk.exact)
                                  AND CASE WHEN mk.exact IS NULL
                                           THEN substr(lower(pt.t), length(mk.low) + 1) !~ '[[:alnum:]]'
                                           ELSE pt.t ~* (mk.exact || '[^[:alnum:]]*$') END)
                   WHEN pt.t IS NOT NULL
                   THEN lower(pt.t) LIKE $3 AND ($14::text IS NULL OR pt.t ~* ('^' || $14 || '$')) END, /* titles:end */
                 CASE WHEN m.exact IS NULL THEN substr(lower(st.title), length(m.low) + 1) !~ '[[:alnum:]]'
                      ELSE st.title ~* (m.exact || '[^[:alnum:]]*$') END) AS whole,
               coalesce(/* titles:begin */CASE WHEN pt.t IS NOT NULL AND pt.marked
                   THEN EXISTS (SELECT FROM marks mk
                                WHERE starts_with(lower(pt.t), mk.low)
                                  AND lower(pt.t) LIKE mk.pattern || '%'
                                  AND (mk.exact IS NULL OR pt.t ~* mk.exact)
                                  AND CASE WHEN mk.exact IS NULL
                                           THEN substr(lower(pt.t), length(mk.low) + 1) !~ '^[[:alnum:]]'
                                           ELSE pt.t ~* (mk.exact || '([^[:alnum:]]|$)') END)
                   WHEN pt.t IS NOT NULL
                   THEN lower(pt.t) LIKE $3 || '%' AND ($14::text IS NULL OR pt.t ~* ('^' || $14))
                        AND CASE WHEN $14::text IS NULL
                                 THEN substr(lower(pt.t), length($3) + 1) !~ '^[[:alnum:]]'
                                 ELSE pt.t ~* ('^' || $14 || '([^[:alnum:]]|$)') END END, /* titles:end */
                 CASE WHEN m.exact IS NULL THEN substr(lower(st.title), length(m.low) + 1) !~ '^[[:alnum:]]'
                      ELSE st.title ~* (m.exact || '([^[:alnum:]]|$)') END) AS word_start,
               coalesce(/* titles:begin */pt.t IS NULL OR pt.marked
                   OR (lower(pt.t) LIKE $3 || '%' AND ($14::text IS NULL OR pt.t ~* ('^' || $14))), /* titles:end */true) AS starting,
               coalesce(/* titles:begin */pt.t IS NULL OR pt.marked, /* titles:end */true) AS marked,
               coalesce(/* titles:begin *//* editions:begin */pt.t, /* editions:end *//* titles:end */NULL::text) AS edition
        FROM public.mb_search_track st
        /* titles:begin */ LEFT JOIN LATERAL (
            SELECT x.t,
                   EXISTS (SELECT FROM marks mk
                           WHERE starts_with(lower(x.t), mk.low)
                             AND lower(x.t) LIKE mk.pattern || '%'
                             AND (mk.exact IS NULL OR x.t ~* mk.exact)) AS marked
            FROM (SELECT to_jsonb(p) ->> 'title' AS t FROM public.mb_track p
                  WHERE p.release_mbid = st.release_mbid AND p.recording_mbid = st.mbid
                  ORDER BY p.medium_no, p.track_no LIMIT 1) x) pt ON true /* titles:end */
        WHERE lower(st.title) ~>=~ m.low AND lower(st.title) ~<~ (m.low || chr(1114111))
          AND lower(st.title) LIKE m.pattern || '%' AND (m.exact IS NULL OR st.title ~* m.exact)
          AND ($4::text[] IS NULL OR st.mbid = ANY($4::text[]::uuid[]))
          /* titles:begin */ AND (pt.t IS NULL OR pt.marked
            OR (lower(pt.t) LIKE $3 || '%' AND ($14::text IS NULL OR pt.t ~* ('^' || $14)))
            OR (NOT $26 AND position(' ' in $1) > 0 AND $1 <% pt.t)) /* titles:end */
        ORDER BY whole DESC, st.pop DESC, st.mbid
        LIMIT CASE WHEN NOT $26 THEN 300 END) s
    UNION
    SELECT s.mbid, coalesce(/* titles:begin */pt.t, /* titles:end */d.title), s.artist_name, s.release_mbid, s.release_group_mbid, s.pop,
           coalesce(/* titles:begin */pt.t, /* titles:end */d.title) || ' ' || coalesce(s.artist_name, ''),
           coalesce(/* titles:begin */CASE WHEN pt.t IS NOT NULL AND pt.marked
               THEN EXISTS (SELECT FROM marks mk
                            WHERE starts_with(lower(pt.t), mk.low)
                              AND lower(pt.t) LIKE mk.pattern || '%'
                              AND (mk.exact IS NULL OR pt.t ~* mk.exact)
                              AND CASE WHEN mk.exact IS NULL
                                       THEN substr(lower(pt.t), length(mk.low) + 1) !~ '[[:alnum:]]'
                                       ELSE pt.t ~* (mk.exact || '[^[:alnum:]]*$') END)
               WHEN pt.t IS NOT NULL
               THEN lower(pt.t) LIKE $3 AND ($14::text IS NULL OR pt.t ~* ('^' || $14 || '$')) END, /* titles:end */
             EXISTS (SELECT FROM marks m
                     WHERE starts_with(lower(d.title), m.low)
                       AND lower(d.title) LIKE m.pattern || '%'
                       AND (m.exact IS NULL OR d.title ~* m.exact)
                       AND CASE WHEN m.exact IS NULL
                                THEN substr(lower(d.title), length(m.low) + 1) !~ '[[:alnum:]]'
                                ELSE d.title ~* (m.exact || '[^[:alnum:]]*$') END)),
           coalesce(/* titles:begin */CASE WHEN pt.t IS NOT NULL AND pt.marked
               THEN EXISTS (SELECT FROM marks mk
                            WHERE starts_with(lower(pt.t), mk.low)
                              AND lower(pt.t) LIKE mk.pattern || '%'
                              AND (mk.exact IS NULL OR pt.t ~* mk.exact)
                              AND CASE WHEN mk.exact IS NULL
                                       THEN substr(lower(pt.t), length(mk.low) + 1) !~ '^[[:alnum:]]'
                                       ELSE pt.t ~* (mk.exact || '([^[:alnum:]]|$)') END)
               WHEN pt.t IS NOT NULL
               THEN lower(pt.t) LIKE $3 || '%' AND ($14::text IS NULL OR pt.t ~* ('^' || $14))
                    AND CASE WHEN $14::text IS NULL
                             THEN substr(lower(pt.t), length($3) + 1) !~ '^[[:alnum:]]'
                             ELSE pt.t ~* ('^' || $14 || '([^[:alnum:]]|$)') END END, /* titles:end */
             EXISTS (SELECT FROM marks m
                     WHERE starts_with(lower(d.title), m.low)
                       AND lower(d.title) LIKE m.pattern || '%'
                       AND (m.exact IS NULL OR d.title ~* m.exact)
                       AND CASE WHEN m.exact IS NULL
                                THEN substr(lower(d.title), length(m.low) + 1) !~ '^[[:alnum:]]'
                                ELSE d.title ~* (m.exact || '([^[:alnum:]]|$)') END)),
           coalesce(/* titles:begin */pt.t IS NULL OR pt.marked
               OR (lower(pt.t) LIKE $3 || '%' AND ($14::text IS NULL OR pt.t ~* ('^' || $14))), /* titles:end */true),
           coalesce(/* titles:begin */pt.t IS NULL OR pt.marked, /* titles:end */true),
           coalesce(/* titles:begin *//* editions:begin */pt.t, /* editions:end *//* titles:end */NULL::text)
    FROM alias_prefixes d
    JOIN public.mb_search_track s ON s.mbid = d.recording_mbid
    /* titles:begin */ LEFT JOIN LATERAL (
        SELECT x.t,
               EXISTS (SELECT FROM marks mk
                       WHERE starts_with(lower(x.t), mk.low)
                         AND lower(x.t) LIKE mk.pattern || '%'
                         AND (mk.exact IS NULL OR x.t ~* mk.exact)) AS marked
        FROM (SELECT to_jsonb(p) ->> 'title' AS t FROM public.mb_track p
              WHERE p.release_mbid = s.release_mbid AND p.recording_mbid = s.mbid
              ORDER BY p.medium_no, p.track_no LIMIT 1) x) pt ON true /* titles:end */
    WHERE EXISTS (SELECT FROM marks m
                  WHERE starts_with(lower(d.title), m.low)
                    AND lower(d.title) LIKE m.pattern || '%'
                    AND (m.exact IS NULL OR d.title ~* m.exact))
      AND ($4::text[] IS NULL OR s.mbid = ANY($4::text[]::uuid[]))
      /* titles:begin */ AND (pt.t IS NULL OR pt.marked
        OR (lower(pt.t) LIKE $3 || '%' AND ($14::text IS NULL OR pt.t ~* ('^' || $14)))
        OR (NOT $26 AND position(' ' in $1) > 0 AND $1 <% pt.t)) /* titles:end */),
starts AS MATERIALIZED (
    SELECT s.mbid, coalesce(/* titles:begin */s.printed, /* titles:end */s.title) AS title,
           s.artist_name, s.release_mbid, s.release_group_mbid, s.pop,
           coalesce(/* titles:begin */s.printed, /* titles:end */s.title) || ' ' || coalesce(s.artist_name, '') AS search_text,
           coalesce(/* titles:begin *//* editions:begin */s.printed, /* editions:end *//* titles:end */NULL::text) AS edition
    FROM (SELECT mbid, title, artist_mbid, artist_name, release_mbid, release_group_mbid, pop,
                 search_text AS indexed/* titles:begin */,
                 CASE WHEN $1 = '' AND $3 <> '' THEN (
                     SELECT to_jsonb(p) ->> 'title' FROM public.mb_track p
                     WHERE p.release_mbid = mb_search_track.release_mbid
                       AND p.recording_mbid = mb_search_track.mbid
                     ORDER BY p.medium_no, p.track_no LIMIT 1) END AS printed /* titles:end */
          FROM public.mb_search_track) s
    -- A wide pattern comes from free text. An empty prefix with one would match every title.
    WHERE ($3 <> '' OR (NOT $26 AND $11::text IS NULL))
      AND lower(s.title) LIKE $3 || '%'
      AND ($14::text IS NULL OR s.title ~* ('^' || $14))
      AND ($4::text[] IS NULL OR s.mbid = ANY($4::text[]::uuid[]))
      AND ($5::text IS NULL OR ((s.indexed ILIKE $5 OR s.indexed ILIKE $20) AND (s.artist_name ILIKE $5 OR s.artist_name ILIKE $20)))
      AND ($15::text IS NULL OR s.artist_name ~* $15)
      AND ($6::text IS NULL
           OR (s.release_group_mbid = ANY (ARRAY(SELECT mbid FROM albums))
               -- No index leads from a group to its recordings but mb_track's: reach them that way.
               AND s.mbid = ANY (ARRAY(SELECT t.recording_mbid FROM albums g
                                       JOIN public.mb_release r ON r.release_group_mbid = g.mbid
                                       JOIN public.mb_track t ON t.release_mbid = r.mbid))))
      AND ($7::text IS NULL OR ((s.indexed ILIKE $7 OR s.indexed ILIKE $22) AND (s.title ILIKE $7 OR s.title ILIKE $22)))
      AND ($17::text IS NULL OR s.title ~* $17)
      AND (($8::int IS NULL AND NOT $10::bool)
           OR EXISTS (SELECT 1 FROM public.mb_release r
                      WHERE r.mbid = s.release_mbid
                        AND ($8::int IS NULL OR r.year BETWEEN $8 AND $9)
                        AND (NOT $10::bool OR r.year = extract(year FROM now() AT TIME ZONE 'UTC'))))
      AND ($12::text IS NULL OR s.artist_mbid IN (SELECT ag.artist_mbid FROM public.mb_artist_genre ag
                                        JOIN public.mb_genre g ON g.mbid = ag.genre_mbid
                                        WHERE (lower(g.name) LIKE $12 OR lower(g.name) LIKE $23)
                                          AND ($18::text IS NULL OR g.name ~* ('^' || $18 || '$'))))
      AND ($13::text IS NULL OR s.release_group_mbid IN (SELECT mbid FROM labelled))
      /* titles:begin */ AND ($1 <> '' OR $3 = '' OR s.printed IS NULL OR lower(s.printed) LIKE $3 || '%') /* titles:end */
    ORDER BY CASE WHEN NOT $26 THEN lower(coalesce(/* titles:begin */s.printed, /* titles:end */s.title)) LIKE $3 END DESC,
             CASE WHEN NOT $26 THEN s.pop END DESC, CASE WHEN NOT $26 THEN s.mbid END
    LIMIT CASE WHEN NOT $26 THEN 300 END),
cand AS (
    SELECT mbid, title, artist_name, release_mbid, release_group_mbid, pop, search_text, edition, NULL::int AS opening
    FROM starts
    UNION
    SELECT mbid, title, artist_name, release_mbid, release_group_mbid, pop, search_text, edition, NULL FROM opened
    UNION
    SELECT s.mbid, s.title, s.artist_name, s.release_mbid, s.release_group_mbid, s.pop, s.search_text, NULL, NULL
    FROM public.mb_search_track s
    WHERE (((SELECT count(*) FROM starts) < $2 AND NOT $26 AND position(' ' in $1) > 0 AND $1 <% s.search_text)
           OR (s.search_text ILIKE $11 AND ($14::text IS NULL OR s.search_text ~* $14)))
      AND ($12::text IS NULL OR s.artist_mbid IN (SELECT ag.artist_mbid FROM public.mb_artist_genre ag
                                        JOIN public.mb_genre g ON g.mbid = ag.genre_mbid
                                        WHERE (lower(g.name) LIKE $12 OR lower(g.name) LIKE $23)
                                          AND ($18::text IS NULL OR g.name ~* ('^' || $18 || '$'))))
      AND ($13::text IS NULL OR s.release_group_mbid IN (SELECT mbid FROM labelled))
    UNION
    SELECT a.mbid, coalesce(/* titles:begin */a.printed, /* titles:end */a.title),
           a.artist_name, a.release_mbid, a.release_group_mbid, a.pop,
           coalesce(/* titles:begin */a.printed, /* titles:end */a.title) || ' ' || coalesce(a.artist_name, ''),
           coalesce(/* titles:begin *//* editions:begin */a.printed, /* editions:end *//* titles:end */NULL::text), NULL
    FROM (SELECT s.mbid, d.title, s.artist_mbid, s.artist_name, s.release_mbid, s.release_group_mbid, s.pop/* titles:begin */,
                 CASE WHEN $1 = '' AND $3 <> '' THEN (
                     SELECT to_jsonb(p) ->> 'title' FROM public.mb_track p
                     WHERE p.release_mbid = s.release_mbid AND p.recording_mbid = s.mbid
                     ORDER BY p.medium_no, p.track_no LIMIT 1) END AS printed /* titles:end */
          FROM alias_prefixes d
          JOIN public.mb_search_track s ON s.mbid = d.recording_mbid
          WHERE lower(d.title) LIKE $3 || '%'
            AND ($14::text IS NULL OR d.title ~* ('^' || $14))) a
    WHERE ($12::text IS NULL OR a.artist_mbid IN (SELECT ag.artist_mbid FROM public.mb_artist_genre ag
                                        JOIN public.mb_genre g ON g.mbid = ag.genre_mbid
                                        WHERE (lower(g.name) LIKE $12 OR lower(g.name) LIKE $23)
                                          AND ($18::text IS NULL OR g.name ~* ('^' || $18 || '$'))))
      AND ($13::text IS NULL OR a.release_group_mbid IN (SELECT mbid FROM labelled))
      /* titles:begin */ AND ($1 <> '' OR $3 = '' OR a.printed IS NULL OR lower(a.printed) LIKE $3 || '%') /* titles:end */
    UNION
    SELECT s.mbid, d.title, s.artist_name, s.release_mbid, s.release_group_mbid, s.pop,
           d.title || ' ' || coalesce(s.artist_name, ''), NULL, NULL
    FROM public.mb_recording_display_title d
    JOIN public.mb_search_track s ON s.mbid = d.recording_mbid
    WHERE (((SELECT count(*) FROM starts) < $2 AND NOT $26 AND position(' ' in $1) > 0
            AND $1 <% (d.title || ' ' || coalesce(s.artist_name, '')))
           OR ((d.title || ' ' || coalesce(s.artist_name, '')) ILIKE $11
               AND ($14::text IS NULL OR (d.title || ' ' || coalesce(s.artist_name, '')) ~* $14)))
      AND ($12::text IS NULL OR s.artist_mbid IN (SELECT ag.artist_mbid FROM public.mb_artist_genre ag
                                        JOIN public.mb_genre g ON g.mbid = ag.genre_mbid
                                        WHERE (lower(g.name) LIKE $12 OR lower(g.name) LIKE $23)
                                          AND ($18::text IS NULL OR g.name ~* ('^' || $18 || '$'))))
      AND ($13::text IS NULL OR s.release_group_mbid IN (SELECT mbid FROM labelled))
    /* titles:begin *//* editions:begin */
    UNION
    -- Only a recording search already holds: an edition never makes a small album findable. Its title
    -- starts with the search, or holds its words. Every tag is applied here, and no match is cut by the
    -- order it is read in: that would show other songs each time, or lose the one edition a tag asks for.
    -- A score is `weight` plus a similarity of at most 1. `least` is what the last of a full page of songs
    -- scores at least, so a match that weighs under `least` - 1 cannot reach the page. 0.001 allows for rounding.
    -- "No 1" names tens of thousands of editions. Reading them all is one pass over the title index. Looking up the
    -- editions of the most released songs first took several times as long on a full copy of the mirror (#3489).
    SELECT m.mbid, m.title, m.artist_name, m.release_mbid, m.release_group_mbid, m.pop, m.search_text, m.title, m.opening
    FROM (WITH bar AS MATERIALIZED (
              -- `least` is at most the lowest score in the best page of songs that start with the search. A title start adds
              -- 0.35 (0.85 when the title is the search whole), so an edition of a song with fewer releases than `prefixed`
              -- (`exact` for an exact title) cannot reach the page. Without free text the similarity is 0 and every title
              -- adds 0.35, so nothing but the releases counts.
              SELECT ceil(exp((least - CASE WHEN $1 = '' THEN 0.35 ELSE 1.35 END) / 0.3) - 1.001)::bigint AS prefixed,
                     ceil(exp((least - CASE WHEN $1 = '' THEN 0.85 ELSE 1.85 END) / 0.3) - 1.001)::bigint AS exact
              FROM (SELECT min(least) AS least FROM (
                        SELECT greatest(similarity(title, $1), similarity(search_text, $1),
                                        0.8 * word_similarity($1, search_text)) + 0.35
                               + CASE WHEN lower(title) LIKE $3 AND ($14::text IS NULL OR title ~* ('^' || $14 || '$')) THEN 0.5 ELSE 0 END
                               + 0.3 * ln(1 + pop) AS least
                        FROM starts ORDER BY least DESC LIMIT $2) f HAVING count(*) = $2) b),
          top AS MATERIALIZED (
              -- Tags alone can name most of the titles ("track:the"), while few songs have the releases to reach the
              -- page. Read the editions of those songs, unless there are more than 1000 or the page is not full.
              SELECT s.mbid, s.artist_name, s.artist_mbid, s.pop, s.search_text FROM public.mb_search_track s
              WHERE $1 = '' AND $7::text IS NOT NULL AND s.pop >= (SELECT prefixed FROM bar)
                AND ($4::text[] IS NULL OR s.mbid = ANY($4::text[]::uuid[]))
                AND ($5::text IS NULL OR ((s.search_text ILIKE $5 OR s.search_text ILIKE $20) AND (s.artist_name ILIKE $5 OR s.artist_name ILIKE $20)))
                AND ($15::text IS NULL OR s.artist_name ~* $15)
                AND ($12::text IS NULL OR s.artist_mbid IN (SELECT ag.artist_mbid FROM public.mb_artist_genre ag
                                                  JOIN public.mb_genre g ON g.mbid = ag.genre_mbid
                                                  WHERE (lower(g.name) LIKE $12 OR lower(g.name) LIKE $23)
                                                    AND ($18::text IS NULL OR g.name ~* ('^' || $18 || '$'))))
              LIMIT 1001),
          near AS MATERIALIZED (
              -- What `<%` finds without tags.
              SELECT w.release_mbid, w.title, s.mbid, s.artist_name, s.artist_mbid, s.pop, s.search_text
              FROM public.mb_search_edition w
               -- Start with the title index. The recording view has no index on popularity.
               CROSS JOIN LATERAL (
                   SELECT s.mbid, s.artist_name, s.artist_mbid, s.pop, s.search_text
                   FROM public.mb_search_track s WHERE s.mbid = w.recording_mbid OFFSET 0) s
              WHERE NOT $26 AND $11::text IS NULL AND (SELECT count(*) FROM starts) < $2 AND position(' ' in $1) > 0 AND $1 <% w.title
                -- Every word searched is in the edition's title or artist: an edition is told apart by
                -- its words, so one it shares ("session") never stands in for one it lacks ("peel").
                AND NOT EXISTS (SELECT 1 FROM unnest(string_to_array($3, ' ')) q(word)
                                WHERE lower(w.title || ' ' || coalesce(s.artist_name, '')) NOT LIKE '%' || word || '%')
                AND ($4::text[] IS NULL OR s.mbid = ANY($4::text[]::uuid[]))),
          reach AS MATERIALIZED (
              -- The releases a match in `near` needs for the page, or NULL while they do not fill one.
              SELECT (SELECT ceil(exp((min(least) - 1) / 0.3) - 1.001)::bigint FROM (
                          SELECT max(0.8 * word_similarity($1, f.title || ' ' || coalesce(f.artist_name, '')) + 0.3 * ln(1 + f.pop)) AS least
                          FROM (SELECT * FROM near ORDER BY pop DESC LIMIT 8 * $2) f
                          GROUP BY f.mbid ORDER BY least DESC LIMIT $2) p
                      HAVING count(*) = $2) AS pop),
          matched AS MATERIALIZED (
              SELECT e.mbid, e.title, e.artist_name, e.release_mbid, r.release_group_mbid, e.pop, e.opening,
                     e.title || ' ' || coalesce(e.artist_name, '') AS search_text,
                     CASE WHEN e.opening IS NOT NULL OR lower(e.title) LIKE $3 || '%' AND ($14::text IS NULL OR e.title ~* ('^' || $14)) THEN 0.35 ELSE 0 END
                     + CASE WHEN e.opening = 2 OR lower(e.title) LIKE $3 AND ($14::text IS NULL OR e.title ~* ('^' || $14 || '$')) THEN 0.5 ELSE 0 END
                     + 0.3 * ln(1 + e.pop) AS weight
              FROM (SELECT *, NULL::int AS opening FROM near WHERE pop >= coalesce((SELECT pop FROM reach), 0)
                    UNION ALL
                    SELECT p.release_mbid, p.title, s.mbid, s.artist_name, s.artist_mbid, s.pop, s.search_text, NULL
                    FROM public.mb_search_edition p JOIN public.mb_search_track s ON s.mbid = p.recording_mbid
                    WHERE $11::text IS NULL AND ($1 <> '' OR (SELECT count(*) FROM top) NOT BETWEEN 1 AND 1000)
                      -- With no free text, only a track tag supplies an edition title to look up.
                      AND (($3 <> '' AND lower(p.title) LIKE $3 || '%' AND ($14::text IS NULL OR p.title ~* ('^' || $14)))
                           OR ($3 = '' AND (p.title ILIKE $7 OR p.title ILIKE $22)))
                      AND ($26 OR s.pop >= coalesce((SELECT prefixed FROM bar), 0)
                           OR (s.pop >= coalesce((SELECT exact FROM bar), 0)
                               AND lower(p.title) LIKE $3 AND ($14::text IS NULL OR p.title ~* ('^' || $14 || '$'))))
                    UNION ALL
                    -- One index range per opening. Carry the boundary through both score bounds
                    -- (2 whole title, 1 whole word, 0 prefix) without changing the printed title.
                    SELECT p.release_mbid, p.title, s.mbid, s.artist_name, s.artist_mbid, s.pop, s.search_text, p.opening
                    FROM marks m
                    CROSS JOIN LATERAL (
                        SELECT w.release_mbid, w.recording_mbid, w.title,
                               CASE WHEN m.exact IS NULL THEN
                                   CASE WHEN substr(lower(w.title), length(m.low) + 1) !~ '[[:alnum:]]' THEN 2
                                        WHEN substr(lower(w.title), length(m.low) + 1) !~ '^[[:alnum:]]' THEN 1 ELSE 0 END
                                   WHEN w.title ~* (m.exact || '[^[:alnum:]]*$') THEN 2
                                   WHEN w.title ~* (m.exact || '([^[:alnum:]]|$)') THEN 1 ELSE 0 END AS opening
                        FROM public.mb_search_edition w
                        WHERE lower(w.title) ~>=~ m.low AND lower(w.title) ~<~ (m.low || chr(1114111))
                          AND lower(w.title) LIKE m.pattern || '%' AND (m.exact IS NULL OR w.title ~* m.exact)
                        OFFSET 0) p
                    JOIN public.mb_search_track s ON s.mbid = p.recording_mbid
                    WHERE $26 OR s.pop >= coalesce((SELECT prefixed FROM bar), 0)
                       OR (p.opening = 2 AND s.pop >= coalesce((SELECT exact FROM bar), 0))
                    UNION ALL
                    SELECT w.release_mbid, w.title, s.mbid, s.artist_name, s.artist_mbid, s.pop, s.search_text, NULL FROM top s
                    CROSS JOIN LATERAL (SELECT w.release_mbid, w.title FROM public.mb_search_edition w
                                        WHERE w.recording_mbid = s.mbid AND (w.title ILIKE $7 OR w.title ILIKE $22) OFFSET 0) w
                    WHERE $1 = '' AND (SELECT count(*) FROM top) <= 1000
                    UNION ALL
                    -- With tags, every match: a title that starts with the search is one that holds it.
                    SELECT w.release_mbid, w.title, s.mbid, s.artist_name, s.artist_mbid, s.pop, s.search_text, NULL
                    FROM public.mb_search_edition w JOIN public.mb_search_track s ON s.mbid = w.recording_mbid
                    WHERE ($11::text IS NOT NULL AND (SELECT count(*) FROM starts) < $2 AND position(' ' in $1) > 0 AND $1 <% w.title
                           AND NOT EXISTS (SELECT 1 FROM unnest(string_to_array($3, ' ')) q(word)
                                           WHERE lower(w.title || ' ' || coalesce(s.artist_name, '')) NOT LIKE '%' || word || '%'))
                       OR (w.title ILIKE $11 AND ($14::text IS NULL OR w.title ~* $14))) e
              -- Look up each matching edition's release. A plain join can put releases first
              -- when their statistics are stale and rerun the edition scans for every release.
              CROSS JOIN LATERAL (
                  SELECT r.release_group_mbid, r.year
                  FROM public.mb_release r WHERE r.mbid = e.release_mbid OFFSET 0) r
              WHERE ($4::text[] IS NULL OR e.mbid = ANY($4::text[]::uuid[]))
                -- `search_text` holds the artist's name too, and has the index.
                AND ($5::text IS NULL OR ((e.search_text ILIKE $5 OR e.search_text ILIKE $20) AND (e.artist_name ILIKE $5 OR e.artist_name ILIKE $20)))
                AND ($15::text IS NULL OR e.artist_name ~* $15)
                AND ($6::text IS NULL
                     OR (r.release_group_mbid = ANY (ARRAY(SELECT mbid FROM albums))
                         AND e.mbid = ANY (ARRAY(SELECT t.recording_mbid FROM albums g
                                                 JOIN public.mb_release r ON r.release_group_mbid = g.mbid
                                                 JOIN public.mb_track t ON t.release_mbid = r.mbid))))
                AND ($7::text IS NULL OR (e.title ILIKE $7 OR e.title ILIKE $22))
                AND ($17::text IS NULL OR e.title ~* $17)
                AND ($8::int IS NULL OR r.year BETWEEN $8 AND $9)
                AND (NOT $10::bool OR r.year = extract(year FROM now() AT TIME ZONE 'UTC'))
                AND ($12::text IS NULL OR e.artist_mbid IN (SELECT ag.artist_mbid FROM public.mb_artist_genre ag
                                                  JOIN public.mb_genre g ON g.mbid = ag.genre_mbid
                                                  WHERE (lower(g.name) LIKE $12 OR lower(g.name) LIKE $23)
                                                    AND ($18::text IS NULL OR g.name ~* ('^' || $18 || '$'))))
                AND ($13::text IS NULL OR (EXISTS (SELECT FROM labelled)
                                           AND r.release_group_mbid IN (SELECT mbid FROM labelled))))
          SELECT * FROM matched
          WHERE $26 OR weight >= coalesce((
              SELECT min(least) FROM (
                  SELECT max(0.8 * word_similarity($1, f.search_text) + f.weight) AS least
                  FROM (SELECT * FROM matched ORDER BY weight DESC LIMIT 8 * $2) f
                  GROUP BY f.mbid ORDER BY least DESC LIMIT $2) p
              HAVING count(*) = $2) - 1.001, 0)) m
    /* editions:end *//* titles:end */
    ),
kept AS MATERIALIZED (
    SELECT s.mbid, s.title, s.artist_name, s.release_mbid, s.edition, s.search_text, s.opening,
           CASE WHEN s.opening IS NOT NULL OR (lower(s.title) LIKE $3 || '%' AND ($14::text IS NULL OR s.title ~* ('^' || $14)))
                     OR (s.mbid, s.title) IN (SELECT mbid, title FROM opened WHERE starting) THEN 0.35 ELSE 0 END AS starting,
           CASE WHEN s.opening = 2 OR (lower(s.title) LIKE $3 AND ($14::text IS NULL OR s.title ~* ('^' || $14 || '$')))
                     OR (s.mbid, s.title) IN (SELECT mbid, title FROM opened WHERE whole) THEN 0.5 ELSE 0 END AS whole,
           ($3 <> '' AND lower(s.title) LIKE $3 || '%' AND ($14::text IS NULL OR s.title ~* ('^' || $14))
            AND CASE WHEN $14::text IS NULL THEN substr(lower(s.title), length(regexp_replace($3, '\\(.)', '\1', 'g')) + 1) !~ '^[[:alnum:]]'
                     ELSE s.title ~* ('^' || $14 || '([^[:alnum:]]|$)') END)
           OR coalesce(s.opening >= 1, false) OR (s.mbid, s.title) IN (SELECT mbid, title FROM opened WHERE word_start) AS word_start,
           0.3 * ln(1 + s.pop) AS weight
    FROM cand s
    WHERE ($4::text[] IS NULL OR s.mbid = ANY($4::text[]::uuid[]))
      AND ($5::text IS NULL OR ((s.search_text ILIKE $5 OR s.search_text ILIKE $20) AND (s.artist_name ILIKE $5 OR s.artist_name ILIKE $20)))
      AND ($15::text IS NULL OR s.artist_name ~* $15)
      AND ($6::text IS NULL
           OR (s.release_group_mbid = ANY (ARRAY(SELECT mbid FROM albums))
               AND s.mbid = ANY (ARRAY(SELECT t.recording_mbid FROM albums g
                                       JOIN public.mb_release r ON r.release_group_mbid = g.mbid
                                       JOIN public.mb_track t ON t.release_mbid = r.mbid))))
      AND ($7::text IS NULL OR ((s.search_text ILIKE $7 OR s.search_text ILIKE $22) AND (s.title ILIKE $7 OR s.title ILIKE $22)))
      AND ($17::text IS NULL OR s.title ~* $17)
      AND (($8::int IS NULL AND NOT $10::bool)
           OR EXISTS (SELECT 1 FROM public.mb_release r
                      WHERE r.mbid = s.release_mbid
                        AND ($8::int IS NULL OR r.year BETWEEN $8 AND $9)
                        AND (NOT $10::bool OR r.year = extract(year FROM now() AT TIME ZONE 'UTC'))))),
scored AS (
    -- Apply the score bound across all candidates: a row goes when even a similarity of 1 would score it under a
    -- full page of others. A common word ("man man") brings 20,000 candidates, and most go here.
    SELECT k.mbid, k.title, k.artist_name, k.release_mbid, k.edition, k.opening, k.starting, k.whole, k.word_start,
           k.weight + CASE WHEN $1 = '' AND k.whole > 0 THEN 1 ELSE similarity(k.title, $1) END AS prefix_score,
           greatest(similarity(k.title, $1), similarity(k.search_text, $1),
                    0.8 * word_similarity($1, k.search_text))
           + k.starting + k.whole + k.weight AS score
    FROM kept k
    WHERE $26 OR k.starting + k.whole + k.weight >= coalesce((
        SELECT min(least) FROM (
            SELECT max(0.8 * word_similarity($1, f.search_text) + f.starting + f.whole + f.weight) AS least
            FROM (SELECT * FROM kept ORDER BY starting + whole + weight DESC LIMIT 2 * $2) f
            GROUP BY f.mbid ORDER BY least DESC LIMIT $2) p
        HAVING count(*) = $2) - 1.001, 0))
SELECT h.mbid::text AS mbid, coalesce(/* titles:begin */to_jsonb(printed) ->> 'title', /* titles:end */h.title) AS title,
       t.artist_mbid::text AS artist_mbid, h.artist_name AS artist,
       h.release_mbid::text AS release_mbid, rel.title AS release_title, rel.year, t.duration_ms,
       CASE WHEN h.edition IS NOT NULL THEN printed.medium_no END AS medium_no,
       CASE WHEN h.edition IS NOT NULL THEN printed.track_no END AS track_no,
       rel.release_group_mbid::text AS group_mbid,
       -- The mirror cache is shared. Only after the page is ranked do we need the
       -- other positions printing this exact title. A tag may constrain the release.
       coalesce(/* titles:begin *//* editions:begin */
       CASE WHEN h.edition IS NOT NULL AND $5 IS NULL AND $6 IS NULL AND $7 IS NULL
                      AND $8 IS NULL AND NOT $10 AND $12 IS NULL AND $13 IS NULL THEN (
           SELECT json_agg(json_build_object(
               'release_mbid', p.release_mbid, 'position', ARRAY[p.medium_no, p.track_no],
               'release', r.title, 'year', r.year, 'group_mbid', r.release_group_mbid)
               ORDER BY p.release_mbid, p.medium_no, p.track_no)::text
           FROM public.mb_search_edition p JOIN public.mb_release r ON r.mbid = p.release_mbid
           WHERE p.recording_mbid = h.mbid AND p.title = h.edition
             AND (p.release_mbid, p.medium_no, p.track_no) <>
                 (h.release_mbid, printed.medium_no, printed.track_no))
       END, /* editions:end *//* titles:end */NULL::text) AS other_prints,
       h.title AS sort_name, h.score::float8 AS score
FROM (SELECT b.mbid, b.title, b.artist_name, b.release_mbid, b.edition, CASE WHEN $26 THEN b.prefix_score ELSE b.score END AS score
      FROM (SELECT DISTINCT ON (c.mbid) c.mbid, coalesce(c.edition, d.title, c.title) AS title,
                   c.artist_name, c.release_mbid, c.edition, c.score, c.prefix_score
            FROM scored c
            LEFT JOIN public.mb_recording_display_title d ON d.recording_mbid = c.mbid
            ORDER BY c.mbid,
                     (c.whole > 0) DESC, c.word_start DESC,
                     (CASE WHEN $1 = '' THEN c.starting + c.whole
                           ELSE word_similarity($1, c.title) + c.starting + c.whole END) DESC,
                     (CASE WHEN $1 ~ '^[^[:alnum:]]' THEN c.opening IS NOT NULL OR (c.mbid, c.title) IN (SELECT mbid, title FROM opened WHERE marked)
                           ELSE lower(c.title) LIKE $3 || '%' AND ($14::text IS NULL OR c.title ~* ('^' || $14)) END) DESC,
                     similarity(c.title, $1) DESC, c.score DESC, c.edition NULLS FIRST, c.release_mbid) b
      ORDER BY score DESC, b.title ASC, b.mbid ASC LIMIT $2) h
JOIN public.mb_search_track t ON t.mbid = h.mbid
LEFT JOIN public.mb_release rel ON rel.mbid = h.release_mbid
LEFT JOIN LATERAL (SELECT * FROM public.mb_track p
                   WHERE p.release_mbid = h.release_mbid AND p.recording_mbid = h.mbid
                   ORDER BY coalesce(to_jsonb(p) ->> 'title' = h.edition, false) DESC,
                            p.medium_no, p.track_no LIMIT 1) printed ON true
ORDER BY h.score DESC, h.title ASC, h.mbid ASC
