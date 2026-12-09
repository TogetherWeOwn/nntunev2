-- $1 recording MBIDs. The search views' row for each, else the recording's own
-- release: a lyrics match is not limited to tracks that `/v1/search` ranks.
SELECT rec.mbid::text AS mbid, rec.title,
       coalesce(s.artist_mbid, rel.artist_mbid)::text AS artist_mbid, a.name AS artist,
       rel.mbid::text AS release_mbid, rel.title AS release_title, rel.year, rec.duration_ms
FROM public.mb_recording rec
LEFT JOIN public.mb_search_track s ON s.mbid = rec.mbid
LEFT JOIN public.mb_release rel ON rel.mbid = coalesce(s.release_mbid, rec.release_mbid)
LEFT JOIN public.mb_artist a ON a.mbid = coalesce(s.artist_mbid, rel.artist_mbid)
WHERE rec.mbid = ANY($1::text[]::uuid[])
