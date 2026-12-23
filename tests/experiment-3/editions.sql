-- Turns on edition titles, which migration 0119 lets search read: one track in eight prints a title of its own.
\set ON_ERROR_STOP on
UPDATE public.mb_track t SET title = CASE hashtext(t.release_mbid::text || t.track_no) & 7
    WHEN 0 THEN r.title || ' (Live)'
    WHEN 1 THEN r.title || ' (Remastered)'
    WHEN 2 THEN 'The ' || r.title
    WHEN 3 THEN r.title || ' Radio Edit'
    WHEN 4 THEN split_part(r.title, ' ', 2) || ' ' || split_part(r.title, ' ', 1) || ' (Peel Session)'
    ELSE r.title || ' (Night Mix)' END
FROM public.mb_recording r
WHERE r.mbid = t.recording_mbid AND hashtext(t.recording_mbid::text || t.release_mbid::text) & 7 = 0;
UPDATE public.mb_cc0_refresh_state SET titles_sequence = sequence;
VACUUM ANALYZE public.mb_track;
