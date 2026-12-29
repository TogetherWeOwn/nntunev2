use serde::{Deserialize, Serialize};
use tokio_postgres::{types::Type, Error, Row};

use crate::{
    catalogue::release_art_path,
    catalogue_credit::{Credit, Credited, CreditedArtist},
    handlers::StoreError,
    postgres::PgQuery,
};

pub const SUGGEST_LIMIT: usize = 8;
pub const ARTISTS_SHOWN: usize = 3;
const ALBUMS_SHOWN: usize = 3;
/// `playable=1` reads this many times as many rows of each kind, so a playable row ranked past
/// the usual few is still found; the answer is then cut back to the usual few.
const PLAYABLE_WIDEN: usize = 3;
pub const PLAYABLE_ARTISTS: usize = ARTISTS_SHOWN * PLAYABLE_WIDEN;

// The prefix index also finds single-release albums omitted by the search view, `mb_search_edition` (once the
// mirror confirms edition titles) one edition per otherwise missing recording, preferring its own release, and
// `o` the titles that open with a mark in $8, as `marks` in catalogue_search/albums.sql. Each mark is read in a
// subquery with its own limit: joined directly, the planner sorts every song first.
const PREFIX_SQL: &str = "\
WITH o AS MATERIALIZED (SELECT mark || split_part(replace($2, '%', '_'), '_', 1) AS low, \
   repeat('_', length(mark)) || $2 AS pattern, '^' || repeat('.', length(mark)) || $4 AS exact \
 FROM unnest($8::text[]) mark) \
(SELECT 0 AS k, mbid::text AS mbid, name AS title, NULL::text AS artist, NULL::text AS note, \
   NULL::text AS release_mbid, NULL::text AS group_mbid, NULL::text AS artist_mbid, NULL::smallint AS medium_no, NULL::smallint AS track_no \
 FROM (SELECT mbid, name, releases FROM mb_search_artist \
       WHERE lower(name) LIKE $2 AND ($4::text IS NULL OR name ~* ('^' || $4)) \
  UNION ALL SELECT a.* FROM o CROSS JOIN LATERAL (SELECT mbid, name, releases FROM mb_search_artist \
    WHERE lower(name) ~>=~ o.low AND lower(name) ~<~ (o.low || chr(1114111)) \
      AND lower(name) LIKE o.pattern AND (o.exact IS NULL OR name ~* o.exact) \
    ORDER BY similarity(name, $1) + 0.3 * ln(1 + releases) DESC, name, mbid LIMIT $5) a) s \
 ORDER BY (CASE WHEN cardinality($8) = 0 AND lower(name) = $1 THEN 1.0 ELSE similarity(name, $1) END) + 0.3 * ln(1 + releases) DESC, name, mbid LIMIT $5) \
UNION ALL (SELECT 1, mbid::text, name, artist_name, type, NULL, NULL, NULL, NULL, NULL \
 FROM (SELECT mbid, name, artist_name, type, releases FROM mb_search_album \
       WHERE lower(name) LIKE $2 AND ($4::text IS NULL OR name ~* ('^' || $4)) \
  UNION ALL SELECT a.* FROM o CROSS JOIN LATERAL (SELECT mbid, name, artist_name, type, releases FROM mb_search_album \
    WHERE $3 >= 4 AND lower(name) ~>=~ o.low AND lower(name) ~<~ (o.low || chr(1114111)) \
      AND lower(name) LIKE o.pattern AND (o.exact IS NULL OR name ~* o.exact) \
    ORDER BY similarity(name, $1) + 0.3 * ln(1 + releases) DESC, name, mbid LIMIT $6) a \
  UNION ALL SELECT g.mbid, g.name, a.name, g.type, r.releases \
  FROM (SELECT * FROM (SELECT mbid, name, \"type\", artist_mbid FROM mb_release_group \
        WHERE $3 >= 4 AND lower(left(name, 200)) COLLATE \"C\" LIKE $2 \
        ORDER BY lower(left(name, 200)) COLLATE \"C\" LIMIT 300) p \
        WHERE lower(name) LIKE $2 AND ($4::text IS NULL OR name ~* ('^' || $4)) \
        UNION (SELECT x.* FROM o \
        CROSS JOIN LATERAL (SELECT mbid, name, \"type\", artist_mbid FROM mb_release_group \
          WHERE $3 >= 4 AND $4::text IS NULL \
            AND lower(left(name, 200)) COLLATE \"C\" >= o.low \
            AND lower(left(name, 200)) COLLATE \"C\" < o.low || chr(1114111) \
          ORDER BY lower(left(name, 200)) COLLATE \"C\" LIMIT 100) x \
        WHERE lower(x.name) LIKE o.pattern) \
        UNION (WITH RECURSIVE walk AS ( \
          SELECT o.low, hit.k COLLATE \"default\" AS k, \
            substr(hit.k COLLATE \"default\", length(o.low) + 1) !~ '[[:alnum:]]' AS whole \
          FROM o \
          CROSS JOIN LATERAL (SELECT lower(left(name, 200)) COLLATE \"C\" AS k FROM mb_release_group \
            WHERE $3 >= 4 AND $4::text IS NULL AND $2 <> '%' \
              AND lower(left(name, 200)) COLLATE \"C\" >= o.low \
              AND lower(left(name, 200)) COLLATE \"C\" < o.low || chr(1114111) \
            ORDER BY lower(left(name, 200)) COLLATE \"C\" LIMIT 1) hit \
          UNION ALL \
          SELECT w.low, hit.k COLLATE \"default\", \
            substr(hit.k COLLATE \"default\", length(w.low) + 1) !~ '[[:alnum:]]' \
          FROM walk w \
          CROSS JOIN LATERAL (SELECT CASE WHEN w.whole THEN NULL::text[] \
            ELSE regexp_match(substr(w.k, length(w.low) + 1), '^([^[:alnum:]]*)([[:alnum:]])') END AS rm) r \
          CROSS JOIN LATERAL (SELECT CASE \
            WHEN w.whole OR r.rm IS NULL OR ascii(r.rm[2]) >= 1114111 THEN w.k || chr(1) \
            ELSE w.low || r.rm[1] || CASE \
              WHEN ascii(r.rm[2]) BETWEEN 48 AND 57 THEN ':' \
              WHEN ascii(r.rm[2]) BETWEEN 65 AND 90 THEN '[' \
              WHEN ascii(r.rm[2]) BETWEEN 97 AND 122 THEN '{' \
              WHEN ascii(r.rm[2]) BETWEEN 223 AND 246 THEN chr(247) \
              WHEN ascii(r.rm[2]) BETWEEN 248 AND 687 THEN chr(688) \
              WHEN ascii(r.rm[2]) BETWEEN 945 AND 969 THEN chr(970) \
              WHEN ascii(r.rm[2]) BETWEEN 1072 AND 1103 THEN chr(1104) \
              WHEN ascii(r.rm[2]) BETWEEN 1488 AND 1514 THEN chr(1515) \
              WHEN ascii(r.rm[2]) BETWEEN 1569 AND 1594 THEN chr(1595) \
              WHEN ascii(r.rm[2]) BETWEEN 1601 AND 1610 THEN chr(1611) \
              WHEN ascii(r.rm[2]) BETWEEN 2309 AND 2361 THEN chr(2362) \
              WHEN ascii(r.rm[2]) BETWEEN 3585 AND 3630 THEN chr(3631) \
              WHEN ascii(r.rm[2]) BETWEEN 12353 AND 12438 THEN chr(12439) \
              WHEN ascii(r.rm[2]) BETWEEN 12449 AND 12538 THEN chr(12539) \
              WHEN ascii(r.rm[2]) BETWEEN 19968 AND 40959 THEN chr(40960) \
              WHEN ascii(r.rm[2]) BETWEEN 44032 AND 55203 THEN chr(55204) \
              WHEN ascii(r.rm[2]) = 55295 THEN chr(57344) \
              ELSE chr(ascii(r.rm[2]) + 1) \
            END END AS probe) nxt \
          CROSS JOIN LATERAL (SELECT lower(left(name, 200)) COLLATE \"C\" AS k FROM mb_release_group \
            WHERE lower(left(name, 200)) COLLATE \"C\" >= nxt.probe \
              AND lower(left(name, 200)) COLLATE \"C\" < w.low || chr(1114111) \
            ORDER BY lower(left(name, 200)) COLLATE \"C\" LIMIT 1) hit) \
          SELECT g.mbid, g.name, g.\"type\", g.artist_mbid FROM walk w \
          CROSS JOIN LATERAL (SELECT rg.mbid, rg.name, rg.\"type\", rg.artist_mbid FROM mb_release_group rg \
            WHERE lower(left(rg.name, 200)) COLLATE \"C\" = w.k \
              AND substr(lower(rg.name), length(w.low) + 1) !~ '[[:alnum:]]' \
              AND EXISTS (SELECT FROM mb_release r WHERE r.release_group_mbid = rg.mbid) \
              AND NOT EXISTS (SELECT FROM mb_search_album v WHERE v.mbid = rg.mbid) \
            LIMIT 20) g \
          WHERE w.whole LIMIT 100) \
        UNION (SELECT x.* FROM o \
        CROSS JOIN LATERAL (SELECT mbid, name, \"type\", artist_mbid FROM mb_release_group \
          WHERE $3 >= 4 AND $4::text IS NOT NULL \
            AND lower(left(name, 200)) COLLATE \"C\" >= o.low \
            AND lower(left(name, 200)) COLLATE \"C\" < o.low || chr(1114111) \
            AND lower(name) LIKE o.pattern AND name ~* o.exact \
          ORDER BY name ~* (o.exact || '[^[:alnum:]]*$') DESC, \
                   lower(left(name, 200)) COLLATE \"C\" LIMIT 100) x)) g \
  CROSS JOIN LATERAL (SELECT count(*)::integer AS releases FROM mb_release x WHERE x.release_group_mbid = g.mbid) r \
  LEFT JOIN mb_artist a ON a.mbid = g.artist_mbid \
  WHERE r.releases > 0 AND NOT EXISTS (SELECT FROM mb_search_album v WHERE v.mbid = g.mbid)) s \
 WHERE $3 >= 4 ORDER BY (CASE WHEN cardinality($8) = 0 AND lower(name) = $1 THEN 1.0 ELSE similarity(name, $1) END) + 0.3 * ln(1 + releases) DESC, name, mbid LIMIT $6) \
UNION ALL (SELECT 2, t.mbid::text, coalesce(/* titles:begin */to_jsonb(printed) ->> 'title', /* titles:end */t.title), \
   t.artist_name, NULL, \
   t.release_mbid::text, t.release_group_mbid::text, t.artist_mbid::text, \
   CASE WHEN t.edition IS NOT NULL THEN printed.medium_no END, \
   CASE WHEN t.edition IS NOT NULL THEN printed.track_no END FROM ( \
 SELECT DISTINCT ON (u.mbid) u.* FROM ( \
 (SELECT s.mbid, coalesce(/* titles:begin */s.printed, /* titles:end */d.title, s.title) AS title, \
    s.artist_name, s.release_mbid, s.release_group_mbid, s.artist_mbid, \
    (CASE WHEN cardinality($8) = 0 AND lower(coalesce(/* titles:begin */s.printed, /* titles:end */s.title)) = $1 THEN 1.0 \
          ELSE similarity(coalesce(/* titles:begin */s.printed, /* titles:end */s.title), $1) END) \
      + 0.3 * ln(1 + s.pop) AS score, coalesce(/* titles:begin *//* editions:begin */s.printed, /* editions:end *//* titles:end */NULL::text) AS edition, true AS direct, \
    CASE WHEN cardinality($8) = 0 OR $4::text IS NULL \
      THEN lower(coalesce(/* titles:begin */s.printed, /* titles:end */s.title)) = $1 \
      ELSE coalesce(/* titles:begin */s.printed, /* titles:end */s.title) ~* ('^' || $4 || '$') END AS whole, \
    CASE WHEN $4::text IS NULL THEN substr(lower(coalesce(/* titles:begin */s.printed, /* titles:end */s.title)), length($1) + 1) !~ '^[[:alnum:]]' \
      ELSE coalesce(/* titles:begin */s.printed, /* titles:end */s.title) ~* ('^' || $4 || '([^[:alnum:]]|$)') END AS word_start \
  FROM (SELECT st.mbid, st.title, st.artist_name, st.release_mbid, st.release_group_mbid, st.artist_mbid, st.pop/* titles:begin */, \
          CASE WHEN cardinality($8) = 0 THEN (SELECT to_jsonb(p) ->> 'title' FROM mb_track p \
            WHERE p.release_mbid = st.release_mbid AND p.recording_mbid = st.mbid \
            ORDER BY p.medium_no, p.track_no LIMIT 1) END AS printed /* titles:end */ \
        FROM mb_search_track st \
        WHERE $3 >= 5 AND lower(st.title) LIKE $2 AND ($4::text IS NULL OR st.title ~* ('^' || $4))) s \
  LEFT JOIN mb_recording_display_title d ON d.recording_mbid = s.mbid \
  WHERE true /* titles:begin */ AND (cardinality($8) > 0 OR s.printed IS NULL OR lower(s.printed) LIKE $2) /* titles:end */ \
  ORDER BY score DESC, title, s.mbid LIMIT $7) \
 UNION ALL \
 (SELECT s.mbid, coalesce(/* titles:begin */s.pt, /* titles:end */d.title, s.title) AS title, \
    s.artist_name, s.release_mbid, s.release_group_mbid, s.artist_mbid, s.score, coalesce(/* titles:begin *//* editions:begin */s.pt, /* editions:end *//* titles:end */NULL::text), s.direct, s.whole, s.word_start \
  FROM o CROSS JOIN LATERAL (SELECT st.mbid, /* titles:begin */pt.t AS pt, /* titles:end */st.title, \
      st.artist_name, st.release_mbid, st.release_group_mbid, st.artist_mbid, \
      similarity(coalesce(/* titles:begin */pt.t, /* titles:end */st.title), $1) + 0.3 * ln(1 + st.pop) AS score, \
      coalesce(/* titles:begin */pt.t IS NOT NULL AND NOT pt.marked, /* titles:end */false) AS direct, \
      coalesce(/* titles:begin */CASE WHEN pt.t IS NOT NULL AND pt.marked \
          THEN EXISTS (SELECT FROM o o2 WHERE starts_with(lower(pt.t), o2.low) \
            AND lower(pt.t) LIKE o2.pattern AND (o2.exact IS NULL OR pt.t ~* o2.exact) \
            AND CASE WHEN o2.exact IS NULL THEN substr(lower(pt.t), length(o2.low) + 1) !~ '[[:alnum:]]' \
              ELSE pt.t ~* (o2.exact || '[^[:alnum:]]*$') END) \
          WHEN pt.t IS NOT NULL \
          THEN CASE WHEN $4::text IS NULL THEN lower(pt.t) = $1 ELSE pt.t ~* ('^' || $4 || '$') END END, /* titles:end */ \
        CASE WHEN o.exact IS NULL THEN substr(lower(st.title), length(o.low) + 1) !~ '[[:alnum:]]' \
          ELSE st.title ~* (o.exact || '[^[:alnum:]]*$') END) AS whole, \
      coalesce(/* titles:begin */CASE WHEN pt.t IS NOT NULL AND pt.marked \
          THEN EXISTS (SELECT FROM o o2 WHERE starts_with(lower(pt.t), o2.low) \
            AND lower(pt.t) LIKE o2.pattern AND (o2.exact IS NULL OR pt.t ~* o2.exact) \
            AND CASE WHEN o2.exact IS NULL THEN substr(lower(pt.t), length(o2.low) + 1) !~ '^[[:alnum:]]' \
              ELSE pt.t ~* (o2.exact || '([^[:alnum:]]|$)') END) \
          WHEN pt.t IS NOT NULL \
          THEN CASE WHEN $4::text IS NULL THEN substr(lower(pt.t), length($1) + 1) !~ '^[[:alnum:]]' \
            ELSE pt.t ~* ('^' || $4 || '([^[:alnum:]]|$)') END END, /* titles:end */ \
        CASE WHEN o.exact IS NULL THEN substr(lower(st.title), length(o.low) + 1) !~ '^[[:alnum:]]' \
          ELSE st.title ~* (o.exact || '([^[:alnum:]]|$)') END) AS word_start \
    FROM mb_search_track st \
    /* titles:begin */ LEFT JOIN LATERAL (SELECT x.t, \
        EXISTS (SELECT FROM o o2 WHERE starts_with(lower(x.t), o2.low) \
          AND lower(x.t) LIKE o2.pattern AND (o2.exact IS NULL OR x.t ~* o2.exact)) AS marked \
      FROM (SELECT to_jsonb(p) ->> 'title' AS t FROM mb_track p \
        WHERE p.release_mbid = st.release_mbid AND p.recording_mbid = st.mbid \
        ORDER BY p.medium_no, p.track_no LIMIT 1) x) pt ON true /* titles:end */ \
    WHERE $3 >= 5 AND lower(st.title) ~>=~ o.low AND lower(st.title) ~<~ (o.low || chr(1114111)) \
      AND lower(st.title) LIKE o.pattern AND (o.exact IS NULL OR st.title ~* o.exact) \
      /* titles:begin */ AND (pt.t IS NULL OR pt.marked \
        OR (lower(pt.t) LIKE $2 AND ($4::text IS NULL OR pt.t ~* ('^' || $4)))) /* titles:end */ \
    ORDER BY score DESC, coalesce(/* titles:begin */pt.t, /* titles:end */st.title), st.mbid LIMIT $7) s \
  LEFT JOIN mb_recording_display_title d ON d.recording_mbid = s.mbid \
  ORDER BY s.score DESC, title, s.mbid LIMIT $7) \
 UNION ALL \
 (SELECT s.mbid, coalesce(/* titles:begin */pt.t, /* titles:end */d.title) AS title, \
    s.artist_name, s.release_mbid, s.release_group_mbid, s.artist_mbid, \
    (CASE WHEN cardinality($8) = 0 AND lower(coalesce(/* titles:begin */pt.t, /* titles:end */d.title)) = $1 THEN 1.0 \
          ELSE similarity(coalesce(/* titles:begin */pt.t, /* titles:end */d.title), $1) END) \
      + 0.3 * ln(1 + s.pop) AS score, coalesce(/* titles:begin *//* editions:begin */pt.t, /* editions:end *//* titles:end */NULL::text), \
    coalesce(/* titles:begin */CASE WHEN pt.t IS NOT NULL THEN NOT pt.marked END, /* titles:end */ \
      lower(d.title) LIKE $2 AND ($4::text IS NULL OR d.title ~* ('^' || $4))), \
    coalesce(/* titles:begin */CASE WHEN pt.t IS NOT NULL AND pt.marked \
        THEN EXISTS (SELECT FROM o o2 WHERE starts_with(lower(pt.t), o2.low) \
          AND lower(pt.t) LIKE o2.pattern AND (o2.exact IS NULL OR pt.t ~* o2.exact) \
          AND CASE WHEN o2.exact IS NULL THEN substr(lower(pt.t), length(o2.low) + 1) !~ '[[:alnum:]]' \
            ELSE pt.t ~* (o2.exact || '[^[:alnum:]]*$') END) \
        WHEN pt.t IS NOT NULL \
        THEN CASE WHEN $4::text IS NULL THEN lower(pt.t) = $1 ELSE pt.t ~* ('^' || $4 || '$') END END, /* titles:end */ \
      CASE WHEN cardinality($8) = 0 OR (lower(d.title) LIKE $2 AND ($4::text IS NULL OR d.title ~* ('^' || $4))) \
        THEN CASE WHEN cardinality($8) = 0 OR $4::text IS NULL THEN lower(d.title) = $1 \
          ELSE d.title ~* ('^' || $4 || '$') END \
        ELSE EXISTS (SELECT FROM o WHERE starts_with(lower(d.title), o.low) \
          AND lower(d.title) LIKE o.pattern AND (o.exact IS NULL OR d.title ~* o.exact) \
          AND CASE WHEN o.exact IS NULL THEN substr(lower(d.title), length(o.low) + 1) !~ '[[:alnum:]]' \
            ELSE d.title ~* (o.exact || '[^[:alnum:]]*$') END) END) AS whole, \
    coalesce(/* titles:begin */CASE WHEN pt.t IS NOT NULL AND pt.marked \
        THEN EXISTS (SELECT FROM o o2 WHERE starts_with(lower(pt.t), o2.low) \
          AND lower(pt.t) LIKE o2.pattern AND (o2.exact IS NULL OR pt.t ~* o2.exact) \
          AND CASE WHEN o2.exact IS NULL THEN substr(lower(pt.t), length(o2.low) + 1) !~ '^[[:alnum:]]' \
            ELSE pt.t ~* (o2.exact || '([^[:alnum:]]|$)') END) \
        WHEN pt.t IS NOT NULL \
        THEN CASE WHEN $4::text IS NULL THEN substr(lower(pt.t), length($1) + 1) !~ '^[[:alnum:]]' \
          ELSE pt.t ~* ('^' || $4 || '([^[:alnum:]]|$)') END END, /* titles:end */ \
      CASE WHEN cardinality($8) = 0 OR (lower(d.title) LIKE $2 AND ($4::text IS NULL OR d.title ~* ('^' || $4))) \
        THEN CASE WHEN $4::text IS NULL THEN substr(lower(d.title), length($1) + 1) !~ '^[[:alnum:]]' \
          ELSE d.title ~* ('^' || $4 || '([^[:alnum:]]|$)') END \
        ELSE EXISTS (SELECT FROM o WHERE starts_with(lower(d.title), o.low) \
          AND lower(d.title) LIKE o.pattern AND (o.exact IS NULL OR d.title ~* o.exact) \
          AND CASE WHEN o.exact IS NULL THEN substr(lower(d.title), length(o.low) + 1) !~ '^[[:alnum:]]' \
            ELSE d.title ~* (o.exact || '([^[:alnum:]]|$)') END) END) AS word_start \
  FROM mb_recording_display_title d JOIN mb_search_track s ON s.mbid = d.recording_mbid \
  /* titles:begin */ LEFT JOIN LATERAL (SELECT x.t, \
      EXISTS (SELECT FROM o o2 WHERE starts_with(lower(x.t), o2.low) \
        AND lower(x.t) LIKE o2.pattern AND (o2.exact IS NULL OR x.t ~* o2.exact)) AS marked \
    FROM (SELECT to_jsonb(p) ->> 'title' AS t FROM mb_track p \
      WHERE (cardinality($8) = 0 OR NOT (lower(d.title) LIKE $2 AND ($4::text IS NULL OR d.title ~* ('^' || $4)))) \
        AND p.release_mbid = s.release_mbid AND p.recording_mbid = s.mbid \
      ORDER BY p.medium_no, p.track_no LIMIT 1) x) pt ON true /* titles:end */ \
  WHERE $3 >= 5 \
    AND ((lower(d.title) LIKE $2 AND ($4::text IS NULL OR d.title ~* ('^' || $4)) \
        /* titles:begin */ AND (cardinality($8) > 0 OR pt.t IS NULL OR lower(pt.t) LIKE $2) /* titles:end */) \
      OR (EXISTS (SELECT FROM o WHERE starts_with(lower(d.title), o.low) \
        AND lower(d.title) LIKE o.pattern AND (o.exact IS NULL OR d.title ~* o.exact)) \
        /* titles:begin */ AND (pt.t IS NULL OR pt.marked \
          OR (lower(pt.t) LIKE $2 AND ($4::text IS NULL OR pt.t ~* ('^' || $4)))) /* titles:end */)) \
    AND NOT (lower(s.title) LIKE $2 AND ($4::text IS NULL OR s.title ~* ('^' || $4))) \
    AND NOT EXISTS (SELECT FROM o WHERE starts_with(lower(s.title), o.low) \
      AND lower(s.title) LIKE o.pattern AND (o.exact IS NULL OR s.title ~* o.exact)) \
  ORDER BY score DESC, title, s.mbid LIMIT $7) \
 /* titles:begin *//* editions:begin */ UNION ALL \
 (SELECT DISTINCT ON (e.mbid) e.mbid, e.title, e.artist_name, e.release_mbid, \
    r.release_group_mbid, e.artist_mbid, (CASE WHEN cardinality($8) = 0 AND lower(e.title) = $1 THEN 1.0 ELSE similarity(e.title, $1) END) + 0.3 * ln(1 + e.pop) AS score, e.title AS edition, \
    true, \
    CASE WHEN cardinality($8) = 0 OR $4::text IS NULL THEN lower(e.title) = $1 \
      ELSE e.title ~* ('^' || $4 || '$') END AS whole, \
    CASE WHEN $4::text IS NULL THEN substr(lower(e.title), length($1) + 1) !~ '^[[:alnum:]]' \
      ELSE e.title ~* ('^' || $4 || '([^[:alnum:]]|$)') END AS word_start \
  FROM (SELECT p.release_mbid, p.title, s.mbid, s.artist_name, s.artist_mbid, s.pop, s.release_mbid AS canonical \
        FROM mb_search_edition p JOIN mb_search_track s ON s.mbid = p.recording_mbid \
        LEFT JOIN mb_recording_display_title d ON d.recording_mbid = s.mbid \
        WHERE $3 >= 5 AND lower(p.title) LIKE $2 AND ($4::text IS NULL OR p.title ~* ('^' || $4)) \
          AND (cardinality($8) = 0 OR (NOT coalesce(lower(s.title) LIKE $2 AND ($4::text IS NULL OR s.title ~* ('^' || $4)), false) \
            AND NOT coalesce(lower(d.title) LIKE $2 AND ($4::text IS NULL OR d.title ~* ('^' || $4)), false))) \
        ORDER BY lower(p.title) LIMIT 300) e \
  JOIN mb_release r ON r.mbid = e.release_mbid \
  ORDER BY e.mbid, \
    (CASE WHEN cardinality($8) = 0 OR $4::text IS NULL THEN lower(e.title) = $1 \
      ELSE e.title ~* ('^' || $4 || '$') END) DESC, \
    (CASE WHEN $4::text IS NULL THEN substr(lower(e.title), length($1) + 1) !~ '^[[:alnum:]]' \
      ELSE e.title ~* ('^' || $4 || '([^[:alnum:]]|$)') END) DESC, \
    word_similarity($1, e.title) DESC, \
    (lower(e.title) = $1) DESC, similarity(e.title, $1) DESC, e.release_mbid = e.canonical DESC, e.release_mbid, e.title) /* editions:end *//* titles:end */) u \
 ORDER BY u.mbid, u.whole DESC, u.word_start DESC, \
   word_similarity($1, u.title) DESC, \
   (CASE WHEN $9 THEN NOT u.direct ELSE u.direct END) DESC, \
   (lower(u.title) = $1) DESC, u.score DESC, u.edition NULLS FIRST, u.title, u.release_mbid) t \
 LEFT JOIN LATERAL (SELECT * FROM mb_track p WHERE p.release_mbid = t.release_mbid \
   AND p.recording_mbid = t.mbid ORDER BY coalesce(to_jsonb(p) ->> 'title' = t.edition, false) DESC, \
   p.medium_no, p.track_no LIMIT 1) printed ON true \
 ORDER BY t.score DESC, t.title, t.mbid LIMIT $7)";

const FILL_SQL: &str = "\
SELECT 1 AS k, mbid::text AS mbid, name AS title, artist_name AS artist, type AS note \
 FROM mb_search_album WHERE $1 <% search_text \
 ORDER BY greatest(similarity(search_text, $1), 0.8 * word_similarity($1, search_text)) \
   + 0.3 * ln(1 + releases) DESC, name, mbid LIMIT $2";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuggestQuery {
    pub q: String,
    /// The marks typed before `q`; empty when marks are all of `q`.
    pub marks: String,
    pub playable: bool,
}

pub fn parse_suggest_query(raw: &str) -> Option<SuggestQuery> {
    let (mut q, mut playable) = (None, false);
    for (name, value) in url::form_urlencoded::parse(raw.as_bytes()) {
        match &*name {
            "q" if q.is_none() => q = Some(value.split_whitespace().collect::<Vec<_>>().join(" ")),
            "playable" if !playable && value == "1" => playable = true,
            _ => return None,
        }
    }
    let q = q.filter(|q| (2..=50).contains(&q.chars().count()) && !q.contains(char::is_control))?;
    let typed = match crate::catalogue_search::only_marks(&q) {
        true => "",
        false => q.trim_start_matches(|c: char| !c.is_alphanumeric()),
    };
    let (marks, q) = match typed {
        "" => (String::new(), q.to_lowercase()),
        _ => (
            q[..q.len() - typed.len()].to_owned(),
            crate::catalogue_search::searched(typed),
        ),
    };
    Some(SuggestQuery { q, marks, playable })
}

impl SuggestQuery {
    fn like_pattern(&self) -> String {
        use crate::catalogue_search::{like_pattern, literal_pattern, only_marks};
        let pattern = if only_marks(&self.q) {
            literal_pattern(&self.q)
        } else {
            like_pattern(&self.q)
        };
        format!("{pattern}%")
    }

    /// Artists, albums and tracks to read: the usual few, or wider for `playable=1`.
    fn rows(&self) -> [i64; 3] {
        let widen = if self.playable { PLAYABLE_WIDEN } else { 1 };
        let rows = [ARTISTS_SHOWN, ALBUMS_SHOWN, SUGGEST_LIMIT].map(|rows| rows * widen);
        rows.map(|rows| i64::try_from(rows).unwrap_or(i64::MAX))
    }

    fn literal_prefix_len(&self) -> i32 {
        // Marks alone are read as typed, and few titles start with two of them.
        if crate::catalogue_search::only_marks(&self.q) {
            return i32::MAX;
        }
        let literal = self
            .q
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == ' ');
        literal.count() as i32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Artist,
    Album,
    Track,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suggestion {
    pub kind: Kind,
    pub mbid: String,
    pub title: String,
    pub subtitle: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub art_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub album_mbid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub release_mbid: Option<String>,
    /// Disc and track on `release_mbid` of a row found by that edition's own title.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub position: Option<(i16, i16)>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub available: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub explicit: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub artists: Vec<CreditedArtist>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub artist_credit: Option<String>,
}

impl Suggestion {
    pub fn is_playable(&self, playable: &crate::catalogue::Playable) -> bool {
        // A row found by an edition's title plays that edition's copy at that position or nothing.
        if let (Some(release), Some(at)) = (self.release_mbid.as_deref(), self.position) {
            return playable.exact(&self.mbid, release, Some(at)).is_some();
        }
        playable.contains(&self.mbid)
    }
}

impl Credited for Suggestion {
    fn recording(&self) -> Option<&str> {
        (self.kind == Kind::Track).then_some(&self.mbid)
    }

    fn set_credit(&mut self, credit: Credit) {
        if let Some(shown) = &credit.artist_credit {
            self.subtitle = format!("Song · {shown}");
        }
        (self.artists, self.artist_credit) = (credit.artists, credit.artist_credit);
    }
}

fn suggestion(row: &Row) -> Result<Suggestion, Error> {
    let artist: Option<String> = row.try_get("artist")?;
    let mbid: String = row.try_get("mbid")?;
    let with_artist = |label: &str| match artist.as_deref() {
        Some(artist) if !artist.is_empty() => format!("{label} · {artist}"),
        _ => label.to_owned(),
    };
    Ok(match row.try_get::<_, i32>("k")? {
        0 => Suggestion {
            kind: Kind::Artist,
            title: row.try_get("title")?,
            subtitle: "Artist".into(),
            art_url: None,
            album_mbid: None,
            release_mbid: None,
            position: None,
            available: None,
            artists: Vec::new(),
            artist_credit: None,
            explicit: None,
            mbid,
        },
        1 => {
            let note: Option<String> = row.try_get("note")?;
            Suggestion {
                kind: Kind::Album,
                title: row.try_get("title")?,
                subtitle: with_artist(note.as_deref().filter(|n| !n.is_empty()).unwrap_or("Album")),
                art_url: Some(format!("/v1/release-groups/{mbid}/art")),
                album_mbid: None,
                release_mbid: None,
                position: None,
                available: None,
                artists: Vec::new(),
                artist_credit: None,
                explicit: None,
                mbid,
            }
        }
        _ => {
            let release: Option<String> = row.try_get("release_mbid")?;
            let artist_mbid: Option<String> = row.try_get("artist_mbid")?;
            let at = |name| row.try_get::<_, Option<i16>>(name).ok().flatten();
            let Credit {
                artists,
                artist_credit,
            } = Credit::single(artist_mbid.as_deref(), artist.as_deref());
            Suggestion {
                kind: Kind::Track,
                title: row.try_get("title")?,
                subtitle: with_artist("Song"),
                art_url: release.as_deref().and_then(release_art_path),
                album_mbid: row.try_get("group_mbid")?,
                release_mbid: release,
                position: at("medium_no").zip(at("track_no")),
                available: Some(false),
                artists,
                artist_credit,
                explicit: None,
                mbid,
            }
        }
    })
}

fn count(items: &[Suggestion], kind: Kind) -> usize {
    items.iter().filter(|s| s.kind == kind).count()
}

pub(crate) async fn suggest_mirror(
    db: &impl PgQuery,
    query: &SuggestQuery,
) -> Result<Vec<Suggestion>, StoreError> {
    let (q, literal) = (&query.q, query.literal_prefix_len());
    if literal < 2 {
        return Ok(Vec::new());
    }
    let pattern = query.like_pattern();
    let [artists, albums, tracks] = query.rows();
    let exact = crate::catalogue_search::exact_pattern(q);
    let marks = crate::catalogue_search::only_marks(q);
    let typed_mark = !marks && !query.marks.is_empty();
    let openings = match marks {
        true => Vec::new(),
        false => crate::catalogue_search::openings(&query.marks),
    };
    static PREFIX: [std::sync::OnceLock<String>; 2] = [const { std::sync::OnceLock::new() }; 2];
    let editions = crate::catalogue_search::Editions::read(db).await?;
    let statement = editions.statement(&PREFIX, PREFIX_SQL);
    let rows = db
        .query_typed(
            statement,
            &[
                (q, Type::TEXT),
                (&pattern, Type::TEXT),
                (&literal, Type::INT4),
                (&exact, Type::TEXT),
                (&artists, Type::INT8),
                (&albums, Type::INT8),
                (&tracks, Type::INT8),
                (&openings, Type::TEXT_ARRAY),
                (&typed_mark, Type::BOOL),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    let mut found: Vec<Suggestion> = rows
        .iter()
        .map(suggestion)
        .collect::<Result<_, _>>()
        .map_err(|_| StoreError)?;
    if !marks
        && q.contains(' ')
        && q.chars().count() >= 4
        && count(&found, Kind::Album) + count(&found, Kind::Track) == 0
    {
        let rows = db
            .query_typed(FILL_SQL, &[(q, Type::TEXT), (&albums, Type::INT8)])
            .await
            .map_err(|_| StoreError)?;
        for row in &rows {
            found.push(suggestion(row).map_err(|_| StoreError)?);
        }
    }
    Ok(found)
}

/// Cut a wide `playable=1` read back to the usual few of each kind, best ranked first.
pub fn trim(found: &mut Vec<Suggestion>) {
    let mut seen = [0; 3];
    found.retain(|s| {
        let (n, most) = match s.kind {
            Kind::Artist => (&mut seen[0], ARTISTS_SHOWN),
            Kind::Album => (&mut seen[1], ALBUMS_SHOWN),
            Kind::Track => (&mut seen[2], SUGGEST_LIMIT),
        };
        *n += 1;
        *n <= most
    });
}

pub fn compose(found: Vec<Suggestion>, available: &crate::catalogue::Playable) -> Vec<Suggestion> {
    let part = |kind| found.iter().filter(move |s| s.kind == kind).cloned();
    let (playable, rest): (Vec<_>, Vec<_>) = part(Kind::Track)
        .map(|s| Suggestion {
            available: Some(s.is_playable(available)),
            ..s
        })
        .partition(|s| s.available == Some(true));
    part(Kind::Artist)
        .chain(part(Kind::Album))
        .chain(playable)
        .chain(rest)
        .take(SUGGEST_LIMIT)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playable_reads_wider_and_is_cut_back_to_the_usual_few() {
        let rows = |playable| {
            SuggestQuery {
                q: "ab".into(),
                marks: String::new(),
                playable,
            }
            .rows()
        };
        assert_eq!((rows(false), rows(true)), ([3, 3, 8], [9, 9, 24]));
        let row = |kind, n: usize| Suggestion {
            kind,
            mbid: n.to_string(),
            title: String::new(),
            subtitle: String::new(),
            art_url: None,
            album_mbid: None,
            release_mbid: None,
            position: None,
            available: None,
            artists: Vec::new(),
            artist_credit: None,
            explicit: None,
        };
        let mut found: Vec<_> = (0..9)
            .map(|n| row(Kind::Artist, n))
            .chain((0..9).map(|n| row(Kind::Album, n)))
            .chain((0..24).map(|n| row(Kind::Track, n)))
            .collect();
        trim(&mut found);
        assert_eq!(
            (
                count(&found, Kind::Artist),
                count(&found, Kind::Album),
                count(&found, Kind::Track)
            ),
            (3, 3, 8)
        );
        assert_eq!(found[2].mbid, "2");
    }

    #[test]
    fn edition_suggestion_checks_release_and_position_and_round_trips_cache() {
        use crate::catalogue::{Audio, Playable};
        let make = |release: Option<&str>, pos: Option<(i16, i16)>| Suggestion {
            kind: Kind::Track,
            mbid: "rec-1".into(),
            title: "#Zzsignal (Acoustic)".into(),
            subtitle: "Song".into(),
            art_url: release.map(|r| format!("/v1/releases/{r}/art")),
            album_mbid: Some("grp-1".into()),
            release_mbid: release.map(str::to_owned),
            position: pos,
            available: Some(false),
            artists: Vec::new(),
            artist_credit: None,
            explicit: None,
        };
        let with_copy = |rel: &str, pos: (i16, i16), tid: &str| {
            let mut p = Playable::default();
            p.add(
                "rec-1".into(),
                Audio {
                    release: Some(rel.into()),
                    track_id: Some(tid.into()),
                    position: Some(pos),
                },
            );
            p
        };
        let ed = make(Some("r1"), Some((1, 1)));
        let json = serde_json::to_string(&ed).unwrap();
        let cached: Suggestion = serde_json::from_str(&json).unwrap();
        assert_eq!(cached.release_mbid.as_deref(), Some("r1"));
        assert_eq!(cached.position, Some((1, 1)));

        let wrong_rel = with_copy("r2", (1, 1), "other");
        let wrong_pos = with_copy("r1", (2, 1), "wrong-pos");
        let exact = with_copy("r1", (1, 1), "canon");
        assert!(!cached.is_playable(&wrong_rel));
        assert!(!cached.is_playable(&wrong_pos));
        assert!(cached.is_playable(&exact));
        assert_eq!(
            compose(vec![cached.clone()], &wrong_rel)[0].available,
            Some(false)
        );
        assert_eq!(
            compose(vec![cached.clone()], &wrong_pos)[0].available,
            Some(false)
        );
        assert_eq!(compose(vec![cached], &exact)[0].available, Some(true));

        let plain = make(Some("r1"), None);
        assert!(plain.is_playable(&wrong_rel));
        assert_eq!(compose(vec![plain], &wrong_rel)[0].available, Some(true));
    }

    #[test]
    fn query_is_two_to_fifty_characters_and_lowered() {
        fn q(raw: &str) -> Option<String> {
            parse_suggest_query(raw).map(|p| p.q)
        }
        assert_eq!(q("q=%20Tayl%20%20Swift"), Some("tayl swift".into()));
        assert_eq!(q("q=t"), None);
        assert_eq!(q(&format!("q={}", "a".repeat(51))), None);
        assert_eq!(
            q(&format!("q={}", "a".repeat(50))).map(|q| q.len()),
            Some(50)
        );
        let pattern = |q: &str| parse_suggest_query(q).unwrap().like_pattern();
        assert_eq!(pattern("q=Anti-H"), "anti_h%");
        assert_eq!(pattern("q=short%20n%27%20sw"), "short n_ sw%");
        assert_eq!(q("q=%27%27%27%27t"), Some("t".into()));
        assert_eq!(q("q=....The"), Some("the".into()));
        assert_eq!(pattern("q=%27til"), "til%");
        let literal = |q: &str| parse_suggest_query(q).unwrap().literal_prefix_len();
        assert_eq!(literal("q=a...."), 1);
        assert_eq!(literal("q=the%20b%27s"), 5);
        assert_eq!(literal("q=Anti-H"), 4);
        // Marks alone are kept, and read as typed.
        assert_eq!(pattern("q=!!!"), "!!!%");
        assert_eq!(pattern("q=%25_"), "\\%\\_%");
        let openings = |q: &str| {
            let query = parse_suggest_query(q).unwrap();
            crate::catalogue_search::openings(&query.marks)
        };
        assert_eq!(openings("q=%23selfie"), ["#", "＃"]);
        assert!(openings("q=selfie").contains(&"“".to_owned()));
        let dotted = parse_suggest_query("q=%23%C4%B0zmir").unwrap();
        assert_eq!((dotted.marks.as_str(), dotted.q.as_str()), ("#", "İzmir"));
        assert_eq!(dotted.like_pattern(), "i%zmir%");
        for bad in ["q=ab&limit=3", "q=ab&q=cd", "q=a%00b", ""] {
            assert_eq!(q(bad), None, "{bad}");
        }
    }
}
