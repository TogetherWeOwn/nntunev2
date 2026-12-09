-- The /v1/search album row of each release group holding a release in $1, read
-- as mb_search_album does but without its release-count cut-off.
SELECT r.mbid::text AS release_mbid, g.mbid::text AS mbid, g.name AS title,
       g."type" AS type, (SELECT min(x.year) FROM public.mb_release x
                          WHERE x.release_group_mbid = g.mbid) AS year,
       g.artist_mbid::text AS artist_mbid, a.name AS artist
FROM public.mb_release r
JOIN public.mb_release_group g ON g.mbid = r.release_group_mbid
LEFT JOIN public.mb_artist a ON a.mbid = g.artist_mbid
WHERE r.mbid = ANY($1::text[]::uuid[])
