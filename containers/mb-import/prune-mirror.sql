-- Build a read projection from one consistent CC0 mirror snapshot.
-- The protected mirror command supplies the reconciled live checkpoint.
-- An ordinary invocation can only target the rehearsal database.
-- Install the supported roaringbitmap extension in public before building.
BEGIN ISOLATION LEVEL REPEATABLE READ;
SET LOCAL search_path = pg_catalog;
SET LOCAL lock_timeout = '5s';

\if :{?compact_expected_checkpoint}
SELECT set_config('nntune.compact_expected_checkpoint', :'compact_expected_checkpoint', true) IS NOT NULL AS checkpoint_set \gset
\endif
DO $$
DECLARE
    refusal CONSTANT text := 'expected the rehearsal database or the exact live mirror checkpoint';
BEGIN
    IF current_database() = 'nntune_mb_prune_rehearsal'
        OR current_database() ~ '^ts-nntunev2-[a-z0-9]{1,32}-db$' THEN
        RETURN;
    END IF;
    IF current_database() <> 'postgres' OR to_regclass('public.mb_cc0_refresh_state') IS NULL THEN
        RAISE EXCEPTION '%', refusal;
    END IF;
    IF NOT EXISTS (
        SELECT FROM public.mb_cc0_refresh_state
        WHERE singleton AND concat_ws('|', sequence, schema_sequence, snapshot_sha256)
            = current_setting('nntune.compact_expected_checkpoint', true)
    ) THEN
        RAISE EXCEPTION '%', refusal;
    END IF;
END
$$;

CREATE SCHEMA mb_pruned;
REVOKE ALL ON SCHEMA mb_pruned FROM PUBLIC;

\if :{?compact_build_sha}
-- Pin the title proof from the same snapshot as the packed rows, including an unconfirmed NULL.
CREATE TABLE mb_pruned.mb_build_artifact (
    sha text PRIMARY KEY CHECK (sha ~ '^[a-f0-9]{64}$'),
    checkpoint jsonb NOT NULL
);
INSERT INTO mb_pruned.mb_build_artifact
SELECT :'compact_build_sha', jsonb_build_array(sequence, schema_sequence, snapshot_sha256, titles_sequence, revision)
FROM public.mb_cc0_refresh_state WHERE singleton;
\endif

CREATE FUNCTION mb_pruned.mb_bucket(mbid uuid) RETURNS integer
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
RETURN (get_byte(uuid_send(mbid), 0) << 8) | get_byte(uuid_send(mbid), 1);

CREATE TABLE mb_pruned.mb_artist_pages WITH (toast_tuple_target = 512) AS
SELECT mb_pruned.mb_bucket(mbid) AS bucket,
       array_agg(mbid ORDER BY mbid) AS mbids,
       array_agg(name ORDER BY mbid) AS names,
       array_agg(nullif(sort_name, name) ORDER BY mbid) AS sort_overrides,
       array_agg(type ORDER BY mbid) AS types,
       array_agg(country ORDER BY mbid) AS countries
FROM public.mb_artist GROUP BY 1;
ALTER TABLE mb_pruned.mb_artist_pages ADD PRIMARY KEY (bucket),
    ADD CHECK (cardinality(mbids) <= 32768);
CREATE VIEW mb_pruned.mb_artist AS
SELECT a.mbid, a.name, coalesce(a.sort_override, a.name) AS sort_name, a.type, a.country
FROM mb_pruned.mb_artist_pages p
CROSS JOIN LATERAL unnest(p.mbids, p.names, p.sort_overrides, p.types, p.countries)
    AS a(mbid, name, sort_override, type, country);

CREATE FUNCTION mb_pruned.mb_artist_lookup(wanted uuid[])
RETURNS TABLE (mbid uuid, name text, sort_name text, type text, country character)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT ids.mbid, p.names[s.slot], coalesce(p.sort_overrides[s.slot], p.names[s.slot]),
           p.types[s.slot], p.countries[s.slot]
    FROM (SELECT DISTINCT unnest(wanted) AS mbid) ids
    JOIN mb_pruned.mb_artist_pages p ON p.bucket = mb_pruned.mb_bucket(ids.mbid)
    CROSS JOIN LATERAL (SELECT array_position(p.mbids, ids.mbid) AS slot) s
    WHERE s.slot IS NOT NULL
$$;

CREATE TABLE mb_pruned.mb_release_group_pages AS
SELECT mb_pruned.mb_bucket(mbid) AS bucket,
       array_agg(mbid ORDER BY mbid) AS mbids,
       array_agg(name ORDER BY mbid) AS names,
       array_agg(artist_mbid ORDER BY mbid) AS artist_mbids,
       array_agg(type ORDER BY mbid) AS types
FROM public.mb_release_group GROUP BY 1;
ALTER TABLE mb_pruned.mb_release_group_pages ADD PRIMARY KEY (bucket);

CREATE VIEW mb_pruned.mb_release_group AS
SELECT g.* FROM mb_pruned.mb_release_group_pages p
CROSS JOIN LATERAL unnest(p.mbids, p.names, p.artist_mbids, p.types) AS g(mbid, name, artist_mbid, type);

CREATE FUNCTION mb_pruned.mb_release_group_lookup(wanted uuid)
RETURNS TABLE (mbid uuid, name text, artist_mbid uuid, type text)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT wanted, p.names[s.slot], p.artist_mbids[s.slot], p.types[s.slot]
    FROM mb_pruned.mb_release_group_pages p
    CROSS JOIN LATERAL (SELECT array_position(p.mbids, wanted) AS slot) s
    WHERE p.bucket = mb_pruned.mb_bucket(wanted) AND s.slot IS NOT NULL
$$;

CREATE FUNCTION mb_pruned.mb_default_art_url(mbid uuid) RETURNS text
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
RETURN 'https://coverartarchive.org/release/' || mbid::text || '/front-250';

CREATE TEMP TABLE release_seed ON COMMIT DROP AS
SELECT mb_pruned.mb_bucket(mbid) AS bucket,
       row_number() OVER (PARTITION BY mb_pruned.mb_bucket(mbid) ORDER BY mbid)::integer AS slot,
       mbid, artist_mbid, title, release_type, year, release_group_mbid,
       to_jsonb(r) ->> 'disambiguation' AS disambiguation,
       (caa_url = mb_pruned.mb_default_art_url(mbid)) IS TRUE AS default_art_url,
       nullif(caa_url, mb_pruned.mb_default_art_url(mbid)) AS art_url_override
FROM public.mb_release r;
ALTER TABLE release_seed ADD CHECK (slot BETWEEN 1 AND 32767);
CREATE UNIQUE INDEX ON release_seed (mbid);

CREATE TABLE mb_pruned.mb_release_pages WITH (toast_tuple_target = 512) AS
SELECT bucket, array_agg(mbid ORDER BY slot) AS mbids,
       array_agg(artist_mbid ORDER BY slot) AS artist_mbids,
       array_agg(title ORDER BY slot) AS titles,
       array_agg(disambiguation ORDER BY slot) AS disambiguations,
       array_agg(release_type ORDER BY slot) AS release_types,
       array_agg(year ORDER BY slot) AS years,
       array_agg(release_group_mbid ORDER BY slot) AS release_group_mbids,
       array_agg(default_art_url ORDER BY slot) AS default_art_urls,
       array_agg(art_url_override ORDER BY slot) AS art_url_overrides
FROM release_seed GROUP BY bucket;
ALTER TABLE mb_pruned.mb_release_pages ADD PRIMARY KEY (bucket);

CREATE VIEW mb_pruned.mb_release AS
SELECT r.mbid, r.artist_mbid, r.title, r.release_type, r.year,
       CASE WHEN r.default_art_url THEN mb_pruned.mb_default_art_url(r.mbid) ELSE r.art_url_override END AS caa_url,
       r.release_group_mbid, r.disambiguation
FROM mb_pruned.mb_release_pages p
CROSS JOIN LATERAL unnest(p.mbids, p.artist_mbids, p.titles, p.release_types, p.years,
                          p.release_group_mbids, p.default_art_urls, p.art_url_overrides, p.disambiguations)
    AS r(mbid, artist_mbid, title, release_type, year, release_group_mbid, default_art_url, art_url_override,
         disambiguation);

-- OFFSET 0 stops the planner from searching the page again for every column.
CREATE FUNCTION mb_pruned.mb_release_lookup(wanted uuid[])
RETURNS TABLE (mbid uuid, artist_mbid uuid, title text, release_type text, year smallint,
               caa_url text, release_group_mbid uuid, disambiguation text)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT ids.mbid, p.artist_mbids[s.slot], p.titles[s.slot], p.release_types[s.slot], p.years[s.slot],
           CASE WHEN p.default_art_urls[s.slot] THEN mb_pruned.mb_default_art_url(ids.mbid)
                ELSE p.art_url_overrides[s.slot] END,
           p.release_group_mbids[s.slot], p.disambiguations[s.slot]
    FROM (SELECT DISTINCT unnest(wanted) AS mbid) ids
    JOIN mb_pruned.mb_release_pages p ON p.bucket = mb_pruned.mb_bucket(ids.mbid)
    CROSS JOIN LATERAL (SELECT array_position(p.mbids, ids.mbid) AS slot OFFSET 0) s
    WHERE s.slot IS NOT NULL
$$;

CREATE TABLE mb_pruned.mb_release_links AS
SELECT target_kind, mb_pruned.mb_bucket(target_mbid) AS bucket,
       array_agg(target_mbid ORDER BY target_mbid, mbid) AS target_mbids,
       array_agg((r.bucket << 15) | r.slot ORDER BY target_mbid, mbid) AS release_ids
FROM release_seed r
CROSS JOIN LATERAL (VALUES ('artist', r.artist_mbid), ('group', r.release_group_mbid)) t(target_kind, target_mbid)
WHERE target_mbid IS NOT NULL GROUP BY 1, 2;
ALTER TABLE mb_pruned.mb_release_links ADD PRIMARY KEY (target_kind, bucket);

CREATE FUNCTION mb_pruned.mb_linked_releases(wanted uuid, kind text) RETURNS SETOF uuid
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT p.mbids[l.release_id & 32767]
    FROM mb_pruned.mb_release_links a
    CROSS JOIN LATERAL unnest(a.target_mbids, a.release_ids) AS l(mbid, release_id)
    JOIN mb_pruned.mb_release_pages p ON p.bucket = l.release_id >> 15
    WHERE a.target_kind = kind AND a.bucket = mb_pruned.mb_bucket(wanted) AND l.mbid = wanted
$$;

-- The upper 16 bits of the 31-bit recording ID identify the UUID prefix.
-- The low 15 bits are a one-based slot. References can therefore resolve a
-- UUID without a second per-recording index.
CREATE TEMP TABLE recording_seed ON COMMIT DROP AS
SELECT mb_pruned.mb_bucket(r.mbid) AS bucket,
       row_number() OVER (PARTITION BY mb_pruned.mb_bucket(r.mbid) ORDER BY r.mbid)::integer AS slot,
       r.mbid, (d.bucket << 15) | d.slot AS release_id,
       CASE WHEN d.slot IS NULL THEN r.release_mbid END AS missing_release_mbid,
       r.title, r.track_no, r.duration_ms
FROM public.mb_recording r LEFT JOIN release_seed d ON d.mbid = r.release_mbid;
ALTER TABLE recording_seed ADD CHECK (slot BETWEEN 1 AND 32767);
CREATE UNIQUE INDEX ON recording_seed (mbid);

-- Pack neighbouring labels together so the search index can share trigrams
-- across them. New slots need durable IDs because recording pages refer to them.
CREATE TEMP TABLE title_seed ON COMMIT DROP AS
SELECT title, (row_number() OVER (ORDER BY title COLLATE "C") - 1)::integer AS title_id,
       array_agg((bucket << 15) | slot ORDER BY bucket, slot) AS ids
FROM recording_seed GROUP BY title;

CREATE TABLE mb_pruned.mb_recording_title_pages (
    page integer PRIMARY KEY,
    titles text[] COMPRESSION lz4 NOT NULL,
    recording_ends integer[] COMPRESSION lz4 NOT NULL,
    recording_ids integer[] COMPRESSION lz4 NOT NULL,
    CHECK (cardinality(titles) BETWEEN 1 AND 256
       AND cardinality(titles) = cardinality(recording_ends)
       AND recording_ends[cardinality(recording_ends)] = cardinality(recording_ids))
) WITH (toast_tuple_target = 512);
INSERT INTO mb_pruned.mb_recording_title_pages
WITH placement AS (
    SELECT title_id / 256 AS page, title_id, title, ids
    FROM title_seed
), offsets AS (
    SELECT page, title_id, title,
           (sum(cardinality(ids)) OVER (PARTITION BY page ORDER BY title_id))::integer AS end_at
    FROM placement
), labels AS (
    SELECT page, array_agg(title ORDER BY title_id) AS titles,
           array_agg(end_at ORDER BY title_id) AS recording_ends
    FROM offsets GROUP BY page
), postings AS (
    SELECT page, array_agg(recording_id ORDER BY title_id, recording_id) AS recording_ids
    FROM placement CROSS JOIN LATERAL unnest(ids) AS r(recording_id)
    GROUP BY page
)
SELECT page, titles, recording_ends, recording_ids FROM labels JOIN postings USING (page);

-- The trigrams that every text containing this one also has. Strip the
-- word-boundary trigrams pg_trgm adds to each window.
CREATE FUNCTION mb_pruned.mb_inner_trigrams(folded text) RETURNS text[]
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT array_agg(DISTINCT g.gram)
    FROM (SELECT DISTINCT substr(folded, i, 3) AS part FROM generate_series(1, char_length(folded) - 2) AS i) w
    CROSS JOIN LATERAL (
        SELECT unnest(public.show_trgm(part)) AS gram
        EXCEPT
        SELECT unnest(public.show_trgm(left(part, 2)) || public.show_trgm(right(part, 2)))
    ) g
$$;

CREATE TEMP TABLE title_trigram_parts (
    kind smallint NOT NULL,
    gram text NOT NULL,
    ids public.roaringbitmap NOT NULL
);
CREATE TEMP TABLE title_length_parts (
    kind smallint NOT NULL,
    grams integer NOT NULL,
    ids public.roaringbitmap NOT NULL
);

-- Search recordings by dense dictionary ordinal. Artist and release hits
-- use a slot-major ID, with the bucket in the low bits. Adjacent buckets
-- at each slot share a bitmap container without duplicating their labels.
CREATE TEMP VIEW indexed_labels AS
SELECT 0::smallint AS kind, page / 256 AS chunk, (page * 256 + slot - 1)::integer AS id, label
FROM mb_pruned.mb_recording_title_pages
CROSS JOIN LATERAL unnest(titles) WITH ORDINALITY AS t(label, slot)
UNION ALL
SELECT 1::smallint, bucket / 1024, ((slot - 1)::integer << 16) | bucket, label
FROM mb_pruned.mb_artist_pages CROSS JOIN LATERAL unnest(names) WITH ORDINALITY AS a(label, slot)
UNION ALL
SELECT 2::smallint, bucket / 1024, ((slot - 1)::integer << 16) | bucket, label
FROM mb_pruned.mb_release_pages CROSS JOIN LATERAL unnest(titles) WITH ORDINALITY AS r(label, slot);

SELECT format($index$
    WITH labels AS MATERIALIZED (
        SELECT id, public.show_trgm(label) AS grams
        FROM indexed_labels WHERE kind = %s AND chunk = %s
    ), trigrams AS (
        INSERT INTO title_trigram_parts
        SELECT %s, gram, public.rb_runoptimize(public.rb_build_agg(id))
        FROM labels CROSS JOIN LATERAL unnest(grams) AS g(gram) GROUP BY gram
    )
    INSERT INTO title_length_parts
    SELECT %s, cardinality(grams), public.rb_runoptimize(public.rb_build_agg(id))
    FROM labels GROUP BY 2;
$index$, kind, chunk, kind, kind)
FROM (
    SELECT 0 AS kind, generate_series(0, (SELECT max(page) / 256 FROM mb_pruned.mb_recording_title_pages)) AS chunk
    UNION ALL SELECT 1, generate_series(0, 63)
    UNION ALL SELECT 2, generate_series(0, 63)
) bounds
\gexec

-- ILIKE folds a whole label, but pg_trgm folds each of its words. They can
-- differ, as in a Greek final sigma. Keep the labels where that would hide a
-- match as candidates for every pattern, under an empty trigram.
INSERT INTO title_trigram_parts
SELECT kind, '', public.rb_build_agg(id)
FROM indexed_labels CROSS JOIN LATERAL (SELECT public.show_trgm(label) AS grams, lower(label) AS folded) l
WHERE kind > 0 AND grams <> public.show_trgm(folded) AND NOT grams @> mb_pruned.mb_inner_trigrams(folded)
GROUP BY kind;

CREATE TABLE mb_pruned.mb_title_trigrams (
    kind smallint NOT NULL,
    gram text NOT NULL,
    ids public.roaringbitmap COMPRESSION lz4 NOT NULL,
    PRIMARY KEY (kind, gram)
);
CREATE TABLE mb_pruned.mb_title_lengths (
    kind smallint NOT NULL,
    grams integer NOT NULL,
    ids public.roaringbitmap COMPRESSION lz4 NOT NULL,
    PRIMARY KEY (kind, grams)
);

INSERT INTO mb_pruned.mb_title_trigrams
SELECT kind, gram, public.rb_runoptimize(public.rb_or_agg(ids)) FROM title_trigram_parts GROUP BY kind, gram;
INSERT INTO mb_pruned.mb_title_lengths
SELECT kind, grams, public.rb_runoptimize(public.rb_or_agg(ids)) FROM title_length_parts GROUP BY kind, grams;
DROP TABLE title_trigram_parts, title_length_parts;
DROP VIEW indexed_labels;

-- Wildcards, escapes and punctuation are not word characters, so their windows
-- have no trigrams. The rest give a superset, which the caller rechecks with
-- ILIKE. NULL means no usable trigram.
CREATE FUNCTION mb_pruned.mb_substring_candidates(label_kind smallint, pattern text)
RETURNS public.roaringbitmap
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT public.rb_or(
        public.rb_and_agg(coalesce(t.ids, '{}'::public.roaringbitmap)),
        coalesce((SELECT u.ids FROM mb_pruned.mb_title_trigrams u WHERE u.kind = label_kind AND u.gram = ''), '{}')
    )
    FROM unnest(mb_pruned.mb_inner_trigrams(lower(pattern))) AS g(gram)
    LEFT JOIN mb_pruned.mb_title_trigrams t ON t.kind = label_kind AND t.gram = g.gram
$$;

-- The planner expects more rows from rb_iterate than from unnest, and would
-- then read every page instead of looking up those of the candidates.
CREATE FUNCTION mb_pruned.mb_artist_like(pattern text)
RETURNS TABLE (mbid uuid, name text)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    WITH candidates AS MATERIALIZED (SELECT mb_pruned.mb_substring_candidates(1::smallint, pattern) AS ids)
    SELECT p.mbids[(m.id >> 16) + 1], p.names[(m.id >> 16) + 1]
    FROM candidates CROSS JOIN LATERAL unnest(public.rb_to_array(ids)) AS m(id)
    JOIN mb_pruned.mb_artist_pages p ON p.bucket = m.id & 65535
    WHERE p.names[(m.id >> 16) + 1] ILIKE pattern
    UNION ALL
    SELECT a.mbid, a.name
    FROM candidates CROSS JOIN mb_pruned.mb_artist_pages p
    CROSS JOIN LATERAL unnest(p.mbids, p.names) AS a(mbid, name)
    WHERE candidates.ids IS NULL AND a.name ILIKE pattern
$$;

CREATE FUNCTION mb_pruned.mb_release_like(pattern text)
RETURNS SETOF uuid
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    WITH candidates AS MATERIALIZED (SELECT mb_pruned.mb_substring_candidates(2::smallint, pattern) AS ids)
    SELECT p.mbids[(m.id >> 16) + 1]
    FROM candidates CROSS JOIN LATERAL unnest(public.rb_to_array(ids)) AS m(id)
    JOIN mb_pruned.mb_release_pages p ON p.bucket = m.id & 65535
    WHERE p.titles[(m.id >> 16) + 1] ILIKE pattern
    UNION ALL
    SELECT r.mbid
    FROM candidates CROSS JOIN mb_pruned.mb_release_pages p
    CROSS JOIN LATERAL unnest(p.mbids, p.titles) AS r(mbid, title)
    WHERE candidates.ids IS NULL AND r.title ILIKE pattern
$$;

-- Release titles and artist names in the order a release search shows them, 256
-- releases a page. A broad search stops after a few pages. One with no match
-- reads the text once, instead of a packed page for every candidate.
-- U+0001 separates labels for that fast text scan. Any page where splitting on
-- U+0001 would not recover the exact labels (a singleton empty label, or a
-- label holding U+0001) also keeps its text array.
CREATE TABLE mb_pruned.mb_release_rank_pages (
    page integer PRIMARY KEY,
    release_ids integer[] COMPRESSION lz4 NOT NULL,
    titles text COMPRESSION lz4 NOT NULL,
    artist_names text COMPRESSION lz4 NOT NULL,
    exact_titles text[] COMPRESSION lz4,
    exact_artist_names text[] COMPRESSION lz4,
    CHECK (cardinality(coalesce(exact_titles, string_to_array(titles, E'\x01'))) = cardinality(release_ids)
       AND (exact_titles IS NULL OR (array_position(exact_titles, NULL) IS NULL
            AND array_to_string(exact_titles, E'\x01') = titles))
       AND cardinality(coalesce(exact_artist_names, string_to_array(artist_names, E'\x01'))) = cardinality(release_ids)
       AND (exact_artist_names IS NULL OR (array_position(exact_artist_names, NULL) IS NULL
            AND array_to_string(exact_artist_names, E'\x01') = artist_names)))
);
INSERT INTO mb_pruned.mb_release_rank_pages
SELECT page, ids, titles, artist_names,
       CASE WHEN cardinality(string_to_array(titles, E'\x01')) <> cardinality(ids) THEN title_array END,
       CASE WHEN cardinality(string_to_array(artist_names, E'\x01')) <> cardinality(ids) THEN artist_array END
FROM (
    SELECT page, ids, title_array, artist_array,
           array_to_string(title_array, E'\x01') AS titles,
           array_to_string(artist_array, E'\x01') AS artist_names
    FROM (
        SELECT rank / 256 AS page,
               array_agg((bucket << 15) | slot ORDER BY rank) AS ids,
               array_agg(lower(title) ORDER BY rank) AS title_array,
               -- Without an artist, repeat the title, which adds no match.
               array_agg(lower(coalesce(name, title)) ORDER BY rank) AS artist_array
        FROM (
            SELECT r.bucket, r.slot, r.title, a.name,
                   (row_number() OVER (ORDER BY length(r.title), r.title, r.mbid) - 1)::integer AS rank
            FROM release_seed r LEFT JOIN public.mb_artist a ON a.mbid = r.artist_mbid
        ) ranked GROUP BY 1
    ) grouped
) pages;

-- Every release that matches by title or artist, or NULL when that takes more
-- than `most` candidates or matches.
CREATE FUNCTION mb_pruned.mb_few_matching_releases(pattern text, most integer)
RETURNS uuid[]
LANGUAGE plpgsql STABLE
SET jit = off
AS $$
DECLARE
    hits uuid[];
BEGIN
    IF public.rb_cardinality(mb_pruned.mb_substring_candidates(1::smallint, pattern)) <= most
       AND public.rb_cardinality(mb_pruned.mb_substring_candidates(2::smallint, pattern)) <= most THEN
        hits := ARRAY(
            SELECT mb_pruned.mb_release_like(pattern)
            UNION ALL
            SELECT r.mbid FROM mb_pruned.mb_artist_like(pattern) a
            -- OFFSET 0 keeps one page lookup for each artist, whatever the planner expects.
            CROSS JOIN LATERAL (SELECT * FROM mb_pruned.mb_linked_releases(a.mbid, 'artist') OFFSET 0) AS r(mbid)
            LIMIT most + 1
        );
        IF cardinality(hits) <= most THEN
            RETURN hits;
        END IF;
    END IF;
    RETURN NULL;
END
$$;

-- The first releases whose title or artist matches, by title length, title and
-- ID. Reading the pages in order needs no cap on matches before the sort.
CREATE FUNCTION mb_pruned.mb_release_first(pattern text, wanted bigint)
RETURNS TABLE (mbid uuid, title text, artist_name text, year smallint)
LANGUAGE plpgsql STABLE
SET jit = off
SET enable_seqscan = off -- the index gives the page order, so the loop can stop early
AS $$
DECLARE
    -- Each match costs random page reads, which a cold server answers slowly.
    hits uuid[] := mb_pruned.mb_few_matching_releases(pattern, 256);
    folded text := lower(pattern);
    ids integer[] := '{}';
    ranked record;
BEGIN
    IF hits IS NULL THEN
        FOR ranked IN
            SELECT p.release_ids, p.titles, p.artist_names, p.exact_titles, p.exact_artist_names
            FROM mb_pruned.mb_release_rank_pages p
            WHERE p.titles LIKE '%' || folded || '%' OR p.artist_names LIKE '%' || folded || '%'
            ORDER BY p.page
        LOOP
            ids := ids || ARRAY(
                SELECT r.id
                FROM unnest(
                    ranked.release_ids,
                    coalesce(ranked.exact_titles, string_to_array(ranked.titles, E'\x01')),
                    coalesce(ranked.exact_artist_names, string_to_array(ranked.artist_names, E'\x01'))
                ) WITH ORDINALITY AS r(id, title, artist_name, place)
                WHERE r.title LIKE folded OR r.artist_name LIKE folded
                ORDER BY r.place LIMIT wanted - cardinality(ids)
            );
            EXIT WHEN cardinality(ids) >= wanted;
        END LOOP;
        hits := ARRAY(
            SELECT p.mbids[i.id & 32767] FROM unnest(ids) AS i(id)
            JOIN mb_pruned.mb_release_pages p ON p.bucket = i.id >> 15
        );
    END IF;
    RETURN QUERY
    SELECT r.mbid, r.title, a.name, r.year
    FROM (
        SELECT * FROM mb_pruned.mb_release_lookup(hits) m
        ORDER BY length(m.title), m.title, m.mbid LIMIT wanted
    ) r
    LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[r.artist_mbid]) a ON true
    ORDER BY length(r.title), r.title, r.mbid;
END
$$;

-- pg_trgm compares its real score with a double precision threshold, so a
-- score of 0.7 falls just below 0.7. Rounding the threshold would admit it.
CREATE FUNCTION mb_pruned.mb_title_matches(label_kind integer, wanted text, threshold double precision)
RETURNS TABLE (title_id integer, score real)
LANGUAGE plpgsql STABLE
SET search_path = pg_catalog, public
AS $$
DECLARE
    all_matches public.roaringbitmap := '{}';
    bits public.roaringbitmap[] := '{}';
    trigram_matches public.roaringbitmap;
    carry public.roaringbitmap;
    next_carry public.roaringbitmap;
    shared public.roaringbitmap;
    bit_at integer;
    overlap integer;
    query_trigrams text[] := public.show_trgm(wanted);
    query_size integer := cardinality(query_trigrams);
BEGIN
    -- Bitwise addition counts exactly how many distinct query trigrams each title shares.
    FOR trigram_matches IN
        SELECT t.ids FROM mb_pruned.mb_title_trigrams t WHERE t.kind = label_kind AND t.gram = ANY(query_trigrams)
    LOOP
        all_matches := all_matches | trigram_matches;
        carry := trigram_matches;
        bit_at := 1;
        WHILE NOT rb_is_empty(carry) LOOP
            IF bits[bit_at] IS NULL THEN
                bits[bit_at] := carry;
                EXIT;
            END IF;
            next_carry := bits[bit_at] & carry;
            bits[bit_at] := bits[bit_at] # carry;
            carry := next_carry;
            bit_at := bit_at + 1;
        END LOOP;
    END LOOP;

    -- The pg_trgm similarity is intersection size divided by union size.
    FOR overlap IN 1..least(query_size, (1 << cardinality(bits)) - 1) LOOP
        shared := all_matches;
        FOR bit_at IN 1..cardinality(bits) LOOP
            IF ((overlap >> (bit_at - 1)) & 1) = 1 THEN
                shared := shared & bits[bit_at];
            ELSE
                shared := shared - bits[bit_at];
            END IF;
        END LOOP;
        IF rb_is_empty(shared) THEN
            CONTINUE;
        END IF;
        RETURN QUERY
        SELECT rb_iterate(shared & l.ids), overlap::real / (query_size + l.grams - overlap)::real
        FROM mb_pruned.mb_title_lengths l
        WHERE l.kind = label_kind AND l.grams >= overlap AND overlap::real / (query_size + l.grams - overlap)::real >= threshold;
    END LOOP;
END
$$;

CREATE FUNCTION mb_pruned.mb_ranked_label_matches(
    label_kind integer, wanted text, page_limit integer, page_offset integer
)
RETURNS TABLE (title_id integer, score real)
LANGUAGE sql STABLE
AS $$
    WITH matches AS MATERIALIZED (
        SELECT * FROM mb_pruned.mb_title_matches(
            label_kind, wanted, coalesce(nullif(current_setting('pg_trgm.similarity_threshold', true), '')::double precision, 0.3)
        )
    ), cutoff AS (
        SELECT m.score FROM matches m ORDER BY m.score DESC
        LIMIT 1 OFFSET greatest(0, page_limit::bigint + page_offset - 1)
    )
    SELECT m.* FROM matches m WHERE m.score >= coalesce((SELECT c.score FROM cutoff c), 0)
$$;

CREATE FUNCTION mb_pruned.mb_artist_search(wanted text, page_limit integer, page_offset integer)
RETURNS TABLE (mbid uuid, label text, score real)
LANGUAGE sql STABLE
AS $$
    SELECT p.mbids[(m.title_id >> 16) + 1], p.names[(m.title_id >> 16) + 1], m.score
    FROM mb_pruned.mb_ranked_label_matches(1, wanted, page_limit, page_offset) m
    JOIN mb_pruned.mb_artist_pages p ON p.bucket = m.title_id & 65535
    ORDER BY 3 DESC, 2, 1 LIMIT page_limit OFFSET page_offset
$$;

CREATE FUNCTION mb_pruned.mb_release_search(wanted text, page_limit integer, page_offset integer)
RETURNS TABLE (mbid uuid, label text, score real, artist_mbid uuid, artist_name text)
LANGUAGE sql STABLE
AS $$
    WITH hits AS MATERIALIZED (
        SELECT p.mbids[(m.title_id >> 16) + 1] AS mbid, p.titles[(m.title_id >> 16) + 1] AS title,
               m.score, p.artist_mbids[(m.title_id >> 16) + 1] AS artist
        FROM mb_pruned.mb_ranked_label_matches(2, wanted, page_limit, page_offset) m
        JOIN mb_pruned.mb_release_pages p ON p.bucket = m.title_id & 65535
        ORDER BY 3 DESC, 2, 1 LIMIT page_limit OFFSET page_offset
    )
    SELECT h.mbid, h.title, h.score, h.artist, a.name
    FROM hits h
    LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[h.artist]) a ON true
    ORDER BY 3 DESC, 2, 1
$$;

CREATE TABLE mb_pruned.mb_recording_pages (
    bucket integer PRIMARY KEY,
    mbids uuid[] COMPRESSION lz4 NOT NULL,
    release_ids integer[] COMPRESSION lz4 NOT NULL,
    missing_release_mbids uuid[] COMPRESSION lz4 NOT NULL,
    title_ids integer[] COMPRESSION lz4 NOT NULL,
    track_nos smallint[] COMPRESSION lz4 NOT NULL,
    durations integer[] COMPRESSION lz4 NOT NULL
);
INSERT INTO mb_pruned.mb_recording_pages
SELECT bucket, array_agg(mbid ORDER BY slot), array_agg(release_id ORDER BY slot),
       array_agg(missing_release_mbid ORDER BY slot), array_agg(title_id ORDER BY slot),
       array_agg(track_no ORDER BY slot), array_agg(duration_ms ORDER BY slot)
FROM recording_seed JOIN title_seed USING (title)
GROUP BY bucket;

CREATE VIEW mb_pruned.mb_recording AS
SELECT rec.mbid, coalesce(rel.mbids[rec.release_id & 32767], rec.missing_release_mbid) AS release_mbid,
       name.titles[rec.title_id % 256 + 1] AS title, rec.track_no, rec.duration_ms
FROM mb_pruned.mb_recording_pages p
CROSS JOIN LATERAL unnest(p.mbids, p.release_ids, p.missing_release_mbids, p.title_ids, p.track_nos, p.durations)
    AS rec(mbid, release_id, missing_release_mbid, title_id, track_no, duration_ms)
JOIN mb_pruned.mb_recording_title_pages name ON name.page = rec.title_id / 256
LEFT JOIN mb_pruned.mb_release_pages rel ON rel.bucket = rec.release_id >> 15;

-- OFFSET 0 stops the planner from searching the page again for every column.
CREATE FUNCTION mb_pruned.mb_recording_lookup(wanted uuid[])
RETURNS TABLE (mbid uuid, release_mbid uuid, title text, track_no smallint, duration_ms integer)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT ids.mbid, coalesce(rel.mbids[p.release_ids[s.slot] & 32767], p.missing_release_mbids[s.slot]),
           name.titles[p.title_ids[s.slot] % 256 + 1], p.track_nos[s.slot], p.durations[s.slot]
    FROM (SELECT DISTINCT unnest(wanted) AS mbid) ids
    JOIN mb_pruned.mb_recording_pages p ON p.bucket = mb_pruned.mb_bucket(ids.mbid)
    CROSS JOIN LATERAL (SELECT array_position(p.mbids, ids.mbid) AS slot OFFSET 0) s
    JOIN mb_pruned.mb_recording_title_pages name ON name.page = p.title_ids[s.slot] / 256
    LEFT JOIN mb_pruned.mb_release_pages rel ON rel.bucket = p.release_ids[s.slot] >> 15
$$;

CREATE FUNCTION mb_pruned.mb_recording_search(wanted text, page_limit integer, page_offset integer)
RETURNS TABLE (mbid uuid, label text, score real)
LANGUAGE sql STABLE
AS $$
    WITH candidates AS MATERIALIZED (
        SELECT * FROM mb_pruned.mb_title_matches(
            0, wanted, coalesce(nullif(current_setting('pg_trgm.similarity_threshold', true), '')::double precision, 0.3)
        )
    -- A full page of distinct titles at a score guarantees at least that many recordings.
    ), score_cutoff AS (
        SELECT c.score
        FROM candidates c ORDER BY c.score DESC
        LIMIT 1 OFFSET greatest(0, page_limit::bigint + page_offset - 1)
    ), matches AS (
        SELECT n.page, n.titles[c.title_id % 256 + 1] AS title, c.score,
               coalesce(n.recording_ends[c.title_id % 256], 0) AS first_id,
               n.recording_ends[c.title_id % 256 + 1] AS last_id
        FROM candidates c
        JOIN mb_pruned.mb_recording_title_pages n ON n.page = c.title_id / 256
        WHERE c.score >= coalesce((SELECT s.score FROM score_cutoff s), 0)
    ), ranked AS (
        SELECT m.*, sum(m.last_id - m.first_id) OVER (ORDER BY m.score DESC, m.title) AS end_at
        FROM matches m
    ), selected AS MATERIALIZED (
        SELECT r.*, r.end_at - (r.last_id - r.first_id) AS start_at
        FROM ranked r
        WHERE r.end_at > page_offset
          AND r.end_at - (r.last_id - r.first_id) < page_offset::bigint + page_limit
    )
    SELECT p.mbids[r.recording_id & 32767], s.title, s.score
    FROM selected s
    JOIN mb_pruned.mb_recording_title_pages n ON n.page = s.page
    CROSS JOIN LATERAL unnest(n.recording_ids[
        s.first_id + greatest(page_offset - s.start_at, 0) + 1:
        s.last_id - greatest(s.end_at - page_offset::bigint - page_limit, 0)
    ]) AS r(recording_id)
    JOIN mb_pruned.mb_recording_pages p ON p.bucket = r.recording_id >> 15
    ORDER BY s.score DESC, s.title, p.mbids[r.recording_id & 32767]::text;
$$;

CREATE TABLE mb_pruned.mb_track_pages (
    bucket integer PRIMARY KEY,
    track_ends integer[] COMPRESSION lz4 NOT NULL,
    recording_ids integer[] COMPRESSION lz4 NOT NULL,
    medium_nos smallint[] COMPRESSION lz4 NOT NULL,
    track_nos smallint[] COMPRESSION lz4 NOT NULL,
    -- NULL where the edition prints the recording's own title.
    titles text[] COMPRESSION lz4 NOT NULL,
    CHECK (cardinality(recording_ids) <= 32767
        AND cardinality(track_ends) > 0
        AND track_ends[cardinality(track_ends)] = cardinality(recording_ids)
        AND cardinality(recording_ids) = cardinality(medium_nos)
        AND cardinality(recording_ids) = cardinality(track_nos)
        AND cardinality(recording_ids) = cardinality(titles))
);
INSERT INTO mb_pruned.mb_track_pages
WITH release_counts AS (
    SELECT release_mbid, count(*) AS tracks
    FROM public.mb_track GROUP BY release_mbid
), release_ends AS (
    -- Reuse the release directory. A release with no occurrences repeats
    -- its predecessor's offset and therefore has an empty track span.
    SELECT r.bucket, r.slot,
           (sum(coalesce(c.tracks, 0)) OVER (PARTITION BY r.bucket ORDER BY r.slot))::integer AS end_at
    FROM release_seed r LEFT JOIN release_counts c ON c.release_mbid = r.mbid
), directories AS (
    SELECT bucket, array_agg(end_at ORDER BY slot) AS track_ends
    FROM release_ends GROUP BY bucket
), occurrences AS (
    SELECT mb_pruned.mb_bucket(t.release_mbid) AS bucket,
           array_agg((rec.bucket << 15) | rec.slot ORDER BY t.release_mbid, t.medium_no, t.track_no) AS recording_ids,
           array_agg(t.medium_no ORDER BY t.release_mbid, t.medium_no, t.track_no) AS medium_nos,
           array_agg(t.track_no ORDER BY t.release_mbid, t.medium_no, t.track_no) AS track_nos,
           array_agg(t.title ORDER BY t.release_mbid, t.medium_no, t.track_no) AS titles
    FROM public.mb_track t JOIN recording_seed rec ON rec.mbid = t.recording_mbid GROUP BY 1
)
SELECT bucket, track_ends, recording_ids, medium_nos, track_nos, titles
FROM directories JOIN occurrences USING (bucket);

CREATE VIEW mb_pruned.mb_track AS
SELECT r.mbid AS release_mbid, rec.mbids[t.recording_id & 32767] AS recording_mbid, t.medium_no, t.track_no, t.title
FROM mb_pruned.mb_track_pages p
JOIN mb_pruned.mb_release_pages releases USING (bucket)
CROSS JOIN LATERAL unnest(releases.mbids) WITH ORDINALITY AS r(mbid, slot)
CROSS JOIN LATERAL (
    SELECT coalesce(p.track_ends[r.slot - 1], 0) + 1 AS first_track, p.track_ends[r.slot] AS last_track
) b
CROSS JOIN LATERAL unnest(p.recording_ids[b.first_track:b.last_track],
                          p.medium_nos[b.first_track:b.last_track],
                          p.track_nos[b.first_track:b.last_track],
                          p.titles[b.first_track:b.last_track])
    AS t(recording_id, medium_no, track_no, title)
JOIN mb_pruned.mb_recording_pages rec ON rec.bucket = t.recording_id >> 15;

CREATE FUNCTION mb_pruned.mb_tracks_for_release(wanted uuid)
RETURNS TABLE (recording_mbid uuid, medium_no smallint, track_no smallint, title text)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT rec.mbids[t.recording_id & 32767], t.medium_no, t.track_no, t.title
    FROM mb_pruned.mb_track_pages p
    JOIN mb_pruned.mb_release_pages releases USING (bucket)
    CROSS JOIN LATERAL (SELECT array_position(releases.mbids, wanted) AS slot) s
    CROSS JOIN LATERAL (
        SELECT coalesce(p.track_ends[s.slot - 1], 0) + 1 AS first_track, p.track_ends[s.slot] AS last_track
        WHERE s.slot IS NOT NULL
    ) b
    CROSS JOIN LATERAL unnest(p.recording_ids[b.first_track:b.last_track],
                              p.medium_nos[b.first_track:b.last_track],
                              p.track_nos[b.first_track:b.last_track],
                              p.titles[b.first_track:b.last_track])
        AS t(recording_id, medium_no, track_no, title)
    JOIN mb_pruned.mb_recording_pages rec ON rec.bucket = t.recording_id >> 15
    WHERE p.bucket = mb_pruned.mb_bucket(wanted)
$$;

-- The same occurrences by recording. A track ID is its release page and its
-- place there, and track_ends follows the recording page's UUIDs.
CREATE TABLE mb_pruned.mb_recording_track_pages (
    bucket integer PRIMARY KEY,
    track_ends integer[] COMPRESSION lz4 NOT NULL,
    track_ids integer[] COMPRESSION lz4 NOT NULL,
    CHECK (track_ends[cardinality(track_ends)] = cardinality(track_ids))
);
INSERT INTO mb_pruned.mb_recording_track_pages
WITH occurrences AS (
    SELECT t.recording_id, (p.bucket << 15) | t.place::integer AS track_id
    FROM mb_pruned.mb_track_pages p
    CROSS JOIN LATERAL unnest(p.recording_ids) WITH ORDINALITY AS t(recording_id, place)
), recording_ends AS (
    SELECT r.bucket, r.slot,
           (sum(coalesce(c.tracks, 0)) OVER (PARTITION BY r.bucket ORDER BY r.slot))::integer AS end_at
    FROM recording_seed r
    LEFT JOIN (SELECT recording_id, count(*) AS tracks FROM occurrences GROUP BY 1) c
        ON c.recording_id = (r.bucket << 15) | r.slot
), directories AS (
    SELECT bucket, array_agg(end_at ORDER BY slot) AS track_ends
    FROM recording_ends GROUP BY bucket
), pages AS (
    SELECT recording_id >> 15 AS bucket, array_agg(track_id ORDER BY recording_id, track_id) AS track_ids
    FROM occurrences GROUP BY 1
)
SELECT bucket, track_ends, track_ids FROM directories JOIN pages USING (bucket);

CREATE FUNCTION mb_pruned.mb_tracks_for_recording(wanted uuid)
RETURNS TABLE (release_mbid uuid, medium_no smallint, track_no smallint, title text)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    -- The first directory entry at or past a place is that track's release.
    SELECT releases.mbids[width_bucket(t.place - 1, p.track_ends) + 1],
           p.medium_nos[t.place], p.track_nos[t.place], p.titles[t.place]
    FROM mb_pruned.mb_recording_track_pages r
    JOIN mb_pruned.mb_recording_pages rec USING (bucket)
    CROSS JOIN LATERAL (SELECT array_position(rec.mbids, wanted) AS slot) s
    CROSS JOIN LATERAL unnest(r.track_ids[coalesce(r.track_ends[s.slot - 1], 0) + 1:r.track_ends[s.slot]]) AS i(track_id)
    CROSS JOIN LATERAL (SELECT i.track_id >> 15 AS bucket, i.track_id & 32767 AS place) t
    JOIN mb_pruned.mb_track_pages p ON p.bucket = t.bucket
    JOIN mb_pruned.mb_release_pages releases ON releases.bucket = t.bucket
    WHERE r.bucket = mb_pruned.mb_bucket(wanted)
$$;

-- Who each of those releases credits, from the page the track ID already names,
-- so that a recording on thousands of releases needs no lookup for each.
CREATE FUNCTION mb_pruned.mb_credits_for_recording(wanted uuid)
RETURNS TABLE (release_mbid uuid, medium_no smallint, track_no smallint,
               artist_mbid uuid, year smallint, release_group_mbid uuid)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT releases.mbids[b.slot], p.medium_nos[t.place], p.track_nos[t.place],
           releases.artist_mbids[b.slot], releases.years[b.slot], releases.release_group_mbids[b.slot]
    FROM mb_pruned.mb_recording_track_pages r
    JOIN mb_pruned.mb_recording_pages rec USING (bucket)
    CROSS JOIN LATERAL (SELECT array_position(rec.mbids, wanted) AS slot) s
    CROSS JOIN LATERAL unnest(r.track_ids[coalesce(r.track_ends[s.slot - 1], 0) + 1:r.track_ends[s.slot]]) AS i(track_id)
    CROSS JOIN LATERAL (SELECT i.track_id >> 15 AS bucket, i.track_id & 32767 AS place) t
    JOIN mb_pruned.mb_track_pages p ON p.bucket = t.bucket
    JOIN mb_pruned.mb_release_pages releases ON releases.bucket = t.bucket
    CROSS JOIN LATERAL (SELECT width_bucket(t.place - 1, p.track_ends) + 1 AS slot OFFSET 0) b
    WHERE r.bucket = mb_pruned.mb_bucket(wanted)
    OFFSET 0
$$;

CREATE TABLE mb_pruned.mb_url_pages AS
SELECT mb_pruned.mb_bucket(mbid) AS bucket,
       array_agg(mbid ORDER BY mbid) AS mbids,
       array_agg(url ORDER BY mbid) AS urls
FROM public.mb_url
JOIN (
    SELECT url_mbid FROM public.mb_artist_url
    UNION
    SELECT url_mbid FROM public.mb_recording_url WHERE is_video
) used ON used.url_mbid = mbid
GROUP BY 1;
ALTER TABLE mb_pruned.mb_url_pages ADD PRIMARY KEY (bucket);

CREATE VIEW mb_pruned.mb_url AS
SELECT u.* FROM mb_pruned.mb_url_pages p
CROSS JOIN LATERAL unnest(p.mbids, p.urls) AS u(mbid, url);

CREATE FUNCTION mb_pruned.mb_url_lookup(wanted uuid) RETURNS text
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT p.urls[array_position(p.mbids, wanted)] FROM mb_pruned.mb_url_pages p
    WHERE p.bucket = mb_pruned.mb_bucket(wanted)
$$;

CREATE TABLE mb_pruned.mb_artist_url_pages AS
SELECT mb_pruned.mb_bucket(artist_mbid) AS bucket,
       array_agg(artist_mbid ORDER BY artist_mbid, url_mbid, link_name) AS artist_mbids,
       array_agg(url_mbid ORDER BY artist_mbid, url_mbid, link_name) AS url_mbids,
       array_agg(link_name ORDER BY artist_mbid, url_mbid, link_name) AS link_names
FROM public.mb_artist_url GROUP BY 1;
ALTER TABLE mb_pruned.mb_artist_url_pages ADD PRIMARY KEY (bucket);

CREATE VIEW mb_pruned.mb_artist_url AS
SELECT a.* FROM mb_pruned.mb_artist_url_pages p
CROSS JOIN LATERAL unnest(p.artist_mbids, p.url_mbids, p.link_names) AS a(artist_mbid, url_mbid, link_name);

CREATE FUNCTION mb_pruned.mb_artist_urls(wanted uuid)
RETURNS TABLE (url_mbid uuid, link_name text)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT a.url_mbid, a.link_name FROM mb_pruned.mb_artist_url_pages p
    CROSS JOIN LATERAL unnest(p.artist_mbids, p.url_mbids, p.link_names) AS a(artist_mbid, url_mbid, link_name)
    WHERE p.bucket = mb_pruned.mb_bucket(wanted) AND a.artist_mbid = wanted
$$;

CREATE TABLE mb_pruned.mb_recording_url_pages AS
SELECT mb_pruned.mb_bucket(recording_mbid) AS bucket,
       array_agg(recording_mbid ORDER BY recording_mbid, url_mbid, link_name) AS recording_mbids,
       array_agg(url_mbid ORDER BY recording_mbid, url_mbid, link_name) AS url_mbids,
       array_agg(link_name ORDER BY recording_mbid, url_mbid, link_name) AS link_names
FROM public.mb_recording_url WHERE is_video GROUP BY 1;
ALTER TABLE mb_pruned.mb_recording_url_pages ADD PRIMARY KEY (bucket);

CREATE VIEW mb_pruned.mb_recording_url AS
SELECT r.*, true AS is_video FROM mb_pruned.mb_recording_url_pages p
CROSS JOIN LATERAL unnest(p.recording_mbids, p.url_mbids, p.link_names)
    AS r(recording_mbid, url_mbid, link_name);

CREATE FUNCTION mb_pruned.mb_recording_urls(wanted uuid)
RETURNS TABLE (url_mbid uuid, link_name text, is_video boolean)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT r.url_mbid, r.link_name, true FROM mb_pruned.mb_recording_url_pages p
    CROSS JOIN LATERAL unnest(p.recording_mbids, p.url_mbids, p.link_names)
        AS r(recording_mbid, url_mbid, link_name)
    WHERE p.bucket = mb_pruned.mb_bucket(wanted) AND r.recording_mbid = wanted
$$;

CREATE TABLE mb_pruned.mb_recording_music_video AS
SELECT recording_a_mbid, recording_b_mbid FROM public.mb_recording_music_video;
ALTER TABLE mb_pruned.mb_recording_music_video ADD PRIMARY KEY (recording_a_mbid, recording_b_mbid);
CREATE INDEX ON mb_pruned.mb_recording_music_video (recording_b_mbid);

CREATE FUNCTION mb_pruned.mb_music_video_relatives(wanted uuid)
RETURNS SETOF uuid LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT CASE WHEN e.recording_a_mbid = wanted THEN e.recording_b_mbid ELSE e.recording_a_mbid END
    FROM mb_pruned.mb_recording_music_video e
    WHERE e.recording_a_mbid = wanted OR e.recording_b_mbid = wanted
$$;

-- A source ISRC has five uppercase base-36 characters followed by seven
-- decimal digits. Preserve each digit while avoiding a text header and
-- alignment padding on every posting.
CREATE FUNCTION mb_pruned.mb_pack_isrc(code text) RETURNS bigint
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
RETURN (
    (strpos('0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ', substr(code, 1, 1)) - 1)::bigint * 1679616
    + (strpos('0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ', substr(code, 2, 1)) - 1) * 46656
    + (strpos('0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ', substr(code, 3, 1)) - 1) * 1296
    + (strpos('0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ', substr(code, 4, 1)) - 1) * 36
    + (strpos('0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ', substr(code, 5, 1)) - 1)
) * 10000000 + substr(code, 6)::integer;

CREATE FUNCTION mb_pruned.mb_unpack_isrc(code bigint) RETURNS text
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
RETURN substr('0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ', (code / 16796160000000 % 36)::integer + 1, 1)
    || substr('0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ', (code / 466560000000 % 36)::integer + 1, 1)
    || substr('0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ', (code / 12960000000 % 36)::integer + 1, 1)
    || substr('0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ', (code / 360000000 % 36)::integer + 1, 1)
    || substr('0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ', (code / 10000000 % 36)::integer + 1, 1)
    || lpad((code % 10000000)::text, 7, '0');

CREATE TABLE mb_pruned.mb_isrc_recording_pages AS
SELECT rec.bucket, array_agg(rec.slot::smallint ORDER BY rec.slot, i.isrc) AS recording_slots,
       array_agg(mb_pruned.mb_pack_isrc(i.isrc) ORDER BY rec.slot, i.isrc) AS codes
FROM public.mb_recording_isrc i JOIN recording_seed rec ON rec.mbid = i.recording_mbid
GROUP BY rec.bucket;
ALTER TABLE mb_pruned.mb_isrc_recording_pages ADD PRIMARY KEY (bucket);

CREATE TABLE mb_pruned.mb_isrc_code_pages AS
SELECT left(i.isrc, 8) AS prefix,
       array_agg(right(i.isrc, 4)::smallint ORDER BY i.isrc, i.recording_mbid) AS suffixes,
       array_agg((rec.bucket << 15) | rec.slot ORDER BY i.isrc, i.recording_mbid) AS recording_ids
FROM public.mb_recording_isrc i JOIN recording_seed rec ON rec.mbid = i.recording_mbid
GROUP BY 1;
ALTER TABLE mb_pruned.mb_isrc_code_pages ADD PRIMARY KEY (prefix);

CREATE VIEW mb_pruned.mb_recording_isrc AS
SELECT rec.mbids[i.slot] AS recording_mbid, mb_pruned.mb_unpack_isrc(i.code) AS isrc
FROM mb_pruned.mb_isrc_recording_pages p
JOIN mb_pruned.mb_recording_pages rec USING (bucket)
CROSS JOIN LATERAL unnest(p.recording_slots, p.codes) AS i(slot, code);

CREATE FUNCTION mb_pruned.mb_recording_isrcs(wanted uuid) RETURNS SETOF text
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT mb_pruned.mb_unpack_isrc(i.code) FROM mb_pruned.mb_isrc_recording_pages p
    JOIN mb_pruned.mb_recording_pages rec USING (bucket)
    CROSS JOIN LATERAL unnest(p.recording_slots, p.codes) AS i(slot, code)
    WHERE p.bucket = mb_pruned.mb_bucket(wanted) AND i.slot = array_position(rec.mbids, wanted)
$$;

CREATE FUNCTION mb_pruned.mb_isrc_recordings(wanted text[])
RETURNS TABLE (recording_mbid uuid, isrc text)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT rec.mbids[i.recording_id & 32767], keys.code
    FROM (SELECT DISTINCT unnest(wanted) AS code) keys
    JOIN mb_pruned.mb_isrc_code_pages p ON p.prefix = left(keys.code, 8)
    CROSS JOIN LATERAL unnest(p.suffixes, p.recording_ids) AS i(suffix, recording_id)
    JOIN mb_pruned.mb_recording_pages rec ON rec.bucket = i.recording_id >> 15
    WHERE i.suffix = CASE WHEN keys.code ~ '^[A-Z]{2}[A-Z0-9]{3}[0-9]{7}$'
                          THEN right(keys.code, 4)::smallint END
$$;

-- This schema has no writer. Preserve the source snapshot identity so a
-- later readback can detect a comparison against a different checkpoint.
-- Keep title confirmation metadata when the source has it.
CREATE TABLE mb_pruned.mb_cc0_refresh_state AS
SELECT * FROM public.mb_cc0_refresh_state WHERE singleton;
DO $$
BEGIN
    IF (SELECT count(*) FROM mb_pruned.mb_cc0_refresh_state) <> 1 THEN
        RAISE EXCEPTION 'expected one verified source checkpoint';
    END IF;
END
$$;

SELECT format('ANALYZE %I.%I', n.nspname, c.relname)
FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname = 'mb_pruned' AND c.relkind = 'r'
\gexec

COMMIT;
