-- The /v1/search track row for each recording in $1, read as mb_search_track
-- does but without its release-count cut-offs.
SELECT rec.mbid::text AS mbid, rec.title, rel.artist_mbid::text AS artist_mbid,
       a.name AS artist, rec.release_mbid::text AS release_mbid,
       rel.title AS release_title, rel.year, rec.duration_ms
FROM public.mb_recording rec
LEFT JOIN public.mb_release rel ON rel.mbid = rec.release_mbid
LEFT JOIN public.mb_artist a ON a.mbid = rel.artist_mbid
WHERE rec.mbid = ANY($1::text[]::uuid[])
