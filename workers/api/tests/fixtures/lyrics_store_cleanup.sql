DELETE FROM public.track_lyrics WHERE track_id IN (
    'f1e03f67-1cbf-436a-8825-b9c3d357a911', 'f1e03f67-1cbf-436a-8825-b9c3d357a912'
);
DELETE FROM public.track_lyrics_index WHERE track_id IN (
    'f1e03f67-1cbf-436a-8825-b9c3d357a911', 'f1e03f67-1cbf-436a-8825-b9c3d357a912'
);
DELETE FROM public.lrclib_takedowns WHERE lrclib_id IN (42, 43);
DELETE FROM public.track_lyrics_takedowns WHERE track_id IN (
    'f1e03f67-1cbf-436a-8825-b9c3d357a911', 'f1e03f67-1cbf-436a-8825-b9c3d357a913'
);
DELETE FROM public.users WHERE id = 'lyrics-fixture-admin';
DELETE FROM public.app_settings WHERE key = 'lyrics_enabled';
UPDATE public.lrclib_pacing SET available_at = 'epoch' WHERE singleton;
