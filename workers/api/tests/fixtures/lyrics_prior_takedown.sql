WITH prior AS (
    INSERT INTO public.track_lyrics_takedowns (track_id, requesting_org, requested_at_ms)
    SELECT 'f1e03f67-1cbf-436a-8825-b9c3d357a913'::uuid, 'Prior request', 1
    WHERE NOT EXISTS (SELECT FROM public.track_lyrics_takedowns)
      AND NOT EXISTS (SELECT FROM public.lrclib_takedowns)
      AND (SELECT count(*) FROM public.track_lyrics WHERE lyrics IS NOT NULL) = 3
    RETURNING track_id
)
INSERT INTO public.lrclib_takedowns (lrclib_id, track_id)
SELECT 43, track_id FROM prior;
