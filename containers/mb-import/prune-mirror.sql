-- Build a read projection from one consistent CC0 mirror snapshot.
-- Run only in the isolated database described in docs/ops/mb-mirror-disk.md.
BEGIN ISOLATION LEVEL REPEATABLE READ;
SET LOCAL search_path = pg_catalog;
SET LOCAL lock_timeout = '5s';

DO $$
BEGIN
    IF current_database() <> 'nntune_mb_prune_rehearsal' THEN
        RAISE EXCEPTION 'expected the isolated mirror pruning database';
    END IF;
END
$$;

CREATE SCHEMA mb_pruned;
REVOKE ALL ON SCHEMA mb_pruned FROM PUBLIC;

CREATE TABLE mb_pruned.mb_artist AS
SELECT mbid, name, sort_name, type, country FROM public.mb_artist;
ALTER TABLE mb_pruned.mb_artist ADD PRIMARY KEY (mbid);
CREATE INDEX ON mb_pruned.mb_artist USING gin (name public.gin_trgm_ops);

CREATE TABLE mb_pruned.mb_release_group AS
SELECT mbid, name, artist_mbid, type FROM public.mb_release_group;
ALTER TABLE mb_pruned.mb_release_group ADD PRIMARY KEY (mbid);

CREATE TABLE mb_pruned.mb_release AS
SELECT mbid, artist_mbid, title, release_type, year, caa_url, release_group_mbid
FROM public.mb_release;
ALTER TABLE mb_pruned.mb_release ADD PRIMARY KEY (mbid);
CREATE INDEX ON mb_pruned.mb_release USING gin (title public.gin_trgm_ops);
CREATE INDEX ON mb_pruned.mb_release (artist_mbid) WHERE artist_mbid IS NOT NULL;
CREATE INDEX ON mb_pruned.mb_release (release_group_mbid) WHERE release_group_mbid IS NOT NULL;

CREATE TABLE mb_pruned.mb_recording AS
SELECT mbid, release_mbid, title, track_no, duration_ms FROM public.mb_recording;
ALTER TABLE mb_pruned.mb_recording ADD PRIMARY KEY (mbid);
CREATE INDEX ON mb_pruned.mb_recording USING gin (title public.gin_trgm_ops);

CREATE TABLE mb_pruned.mb_release_tracks (
    release_mbid uuid PRIMARY KEY,
    recording_mbids uuid[] COMPRESSION lz4 NOT NULL,
    medium_nos smallint[] COMPRESSION lz4 NOT NULL,
    track_nos smallint[] COMPRESSION lz4 NOT NULL,
    CHECK (cardinality(recording_mbids) > 0
        AND cardinality(recording_mbids) = cardinality(medium_nos)
        AND cardinality(recording_mbids) = cardinality(track_nos))
);
INSERT INTO mb_pruned.mb_release_tracks
SELECT release_mbid,
       array_agg(recording_mbid ORDER BY medium_no, track_no),
       array_agg(medium_no ORDER BY medium_no, track_no),
       array_agg(track_no ORDER BY medium_no, track_no)
FROM public.mb_track
GROUP BY release_mbid;

CREATE VIEW mb_pruned.mb_track AS
SELECT p.release_mbid, t.recording_mbid, t.medium_no, t.track_no
FROM mb_pruned.mb_release_tracks p
CROSS JOIN LATERAL unnest(p.recording_mbids, p.medium_nos, p.track_nos)
    AS t(recording_mbid, medium_no, track_no);

CREATE TABLE mb_pruned.mb_url AS
SELECT mbid, url FROM public.mb_url;
ALTER TABLE mb_pruned.mb_url ADD PRIMARY KEY (mbid);

CREATE TABLE mb_pruned.mb_artist_url AS
SELECT artist_mbid, url_mbid, link_name FROM public.mb_artist_url;
ALTER TABLE mb_pruned.mb_artist_url ADD PRIMARY KEY (artist_mbid, url_mbid, link_name);

CREATE TABLE mb_pruned.mb_recording_url AS
SELECT recording_mbid, url_mbid, link_name, is_video FROM public.mb_recording_url;
ALTER TABLE mb_pruned.mb_recording_url ADD PRIMARY KEY (recording_mbid, url_mbid, link_name);

CREATE TABLE mb_pruned.mb_recording_music_video AS
SELECT recording_a_mbid, recording_b_mbid FROM public.mb_recording_music_video;
ALTER TABLE mb_pruned.mb_recording_music_video ADD PRIMARY KEY (recording_a_mbid, recording_b_mbid);
CREATE INDEX ON mb_pruned.mb_recording_music_video (recording_b_mbid);

CREATE TABLE mb_pruned.mb_recording_isrc AS
SELECT recording_mbid, isrc FROM public.mb_recording_isrc;
ALTER TABLE mb_pruned.mb_recording_isrc ADD PRIMARY KEY (recording_mbid, isrc);
CREATE INDEX ON mb_pruned.mb_recording_isrc (isrc);

-- This schema has no writer. Preserve the source snapshot identity so a
-- later readback can detect a comparison against a different checkpoint.
CREATE TABLE mb_pruned.mb_cc0_refresh_state AS
SELECT singleton, sequence, schema_sequence, published_at, snapshot_sha256
FROM public.mb_cc0_refresh_state WHERE singleton;
DO $$
BEGIN
    IF (SELECT count(*) FROM mb_pruned.mb_cc0_refresh_state) <> 1 THEN
        RAISE EXCEPTION 'expected one verified source checkpoint';
    END IF;
END
$$;

COMMIT;

-- The compact rehearsal is assembled in follow-on changes.
\if false
-- Build a read projection from one consistent CC0 mirror snapshot.
BEGIN ISOLATION LEVEL REPEATABLE READ;
SET LOCAL search_path = pg_catalog;
SET LOCAL lock_timeout = '5s';

DO $$
BEGIN
    IF current_database() <> 'nntune_mb_prune_rehearsal'
        AND current_database() !~ '^ts-nntunev2-[a-z0-9]{1,32}-db$' THEN
        RAISE EXCEPTION 'expected an isolated mirror rehearsal database';
    END IF;
END
$$;

CREATE SCHEMA mb_pruned;
REVOKE ALL ON SCHEMA mb_pruned FROM PUBLIC;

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
       (caa_url = mb_pruned.mb_default_art_url(mbid)) IS TRUE AS default_art_url,
       nullif(caa_url, mb_pruned.mb_default_art_url(mbid)) AS art_url_override
FROM public.mb_release;
ALTER TABLE release_seed ADD CHECK (slot BETWEEN 1 AND 32767);
CREATE UNIQUE INDEX ON release_seed (mbid);

CREATE TABLE mb_pruned.mb_release_pages WITH (toast_tuple_target = 512) AS
SELECT bucket, array_agg(mbid ORDER BY slot) AS mbids,
       array_agg(artist_mbid ORDER BY slot) AS artist_mbids,
       array_agg(title ORDER BY slot) AS titles,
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
       r.release_group_mbid
FROM mb_pruned.mb_release_pages p
CROSS JOIN LATERAL unnest(p.mbids, p.artist_mbids, p.titles, p.release_types, p.years,
                          p.release_group_mbids, p.default_art_urls, p.art_url_overrides)
    AS r(mbid, artist_mbid, title, release_type, year, release_group_mbid, default_art_url, art_url_override);

CREATE FUNCTION mb_pruned.mb_release_lookup(wanted uuid[])
RETURNS TABLE (mbid uuid, artist_mbid uuid, title text, release_type text, year smallint,
               caa_url text, release_group_mbid uuid)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    SELECT ids.mbid, p.artist_mbids[s.slot], p.titles[s.slot], p.release_types[s.slot], p.years[s.slot],
           CASE WHEN p.default_art_urls[s.slot] THEN mb_pruned.mb_default_art_url(ids.mbid)
                ELSE p.art_url_overrides[s.slot] END,
           p.release_group_mbids[s.slot]
    FROM (SELECT DISTINCT unnest(wanted) AS mbid) ids
    JOIN mb_pruned.mb_release_pages p ON p.bucket = mb_pruned.mb_bucket(ids.mbid)
    CROSS JOIN LATERAL (SELECT array_position(p.mbids, ids.mbid) AS slot) s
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

-- A literal ASCII alphanumeric run in the pattern contributes only its interior
-- trigrams. Strip the word-boundary trigrams pg_trgm adds to each window.
-- Ignoring wildcard, escape and punctuation boundaries gives a superset,
-- which the caller rechecks with ILIKE. NULL means no usable trigram.
CREATE FUNCTION mb_pruned.mb_substring_candidates(label_kind smallint, pattern text)
RETURNS public.roaringbitmap
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    WITH words AS (
        SELECT matches[1] AS word FROM regexp_matches(pattern COLLATE "C", '[0-9A-Za-z]{3,}', 'g') AS matches
    ), windows AS (
        SELECT DISTINCT substr(word, i, 3) AS part
        FROM words CROSS JOIN LATERAL generate_series(1, char_length(word) - 2) AS i
    ), grams AS (
        SELECT DISTINCT g.gram
        FROM windows CROSS JOIN LATERAL (
            SELECT unnest(public.show_trgm(part)) AS gram
            EXCEPT
            SELECT unnest(public.show_trgm(left(part, 2)) || public.show_trgm(right(part, 2)))
        ) g
    )
    SELECT public.rb_and_agg(coalesce(t.ids, '{}'::public.roaringbitmap))
    FROM grams LEFT JOIN mb_pruned.mb_title_trigrams t ON t.kind = label_kind AND t.gram = grams.gram
$$;

CREATE FUNCTION mb_pruned.mb_artist_like(pattern text)
RETURNS TABLE (mbid uuid, name text)
LANGUAGE sql STABLE PARALLEL SAFE
AS $$
    WITH candidates AS MATERIALIZED (SELECT mb_pruned.mb_substring_candidates(1::smallint, pattern) AS ids)
    SELECT p.mbids[(m.id >> 16) + 1], p.names[(m.id >> 16) + 1]
    FROM candidates CROSS JOIN LATERAL public.rb_iterate(ids) AS m(id)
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
    FROM candidates CROSS JOIN LATERAL public.rb_iterate(ids) AS m(id)
    JOIN mb_pruned.mb_release_pages p ON p.bucket = m.id & 65535
    WHERE p.titles[(m.id >> 16) + 1] ILIKE pattern
    UNION ALL
    SELECT r.mbid
    FROM candidates CROSS JOIN mb_pruned.mb_release_pages p
    CROSS JOIN LATERAL unnest(p.mbids, p.titles) AS r(mbid, title)
    WHERE candidates.ids IS NULL AND r.title ILIKE pattern
$$;

CREATE FUNCTION mb_pruned.mb_title_matches(label_kind integer, wanted text, threshold real)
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
            label_kind, wanted, coalesce(nullif(current_setting('pg_trgm.similarity_threshold', true), '')::real, 0.3::real)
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

\endif
