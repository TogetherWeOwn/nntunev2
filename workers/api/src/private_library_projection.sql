SELECT t.id::text, t.mbid::text, t.release_id::text,
       CASE WHEN octet_length(t.title) > $9 THEN NULL ELSE t.title END AS title,
       t.duration_ms, t.track_no, t.medium_no
