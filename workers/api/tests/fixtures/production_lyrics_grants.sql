DO $check$
DECLARE
    target regclass;
BEGIN
    FOREACH target IN ARRAY ARRAY[
        'public.track_lyrics_takedowns'::regclass,
        'public.lrclib_takedowns'::regclass,
        'public.track_lyrics'::regclass,
        'public.lrclib_pacing'::regclass
    ] LOOP
        IF has_table_privilege('publication_fixture_bystander', target,
            'SELECT, INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER') THEN
            RAISE EXCEPTION 'Default privileges survived on %', target;
        END IF;
    END LOOP;
    FOREACH target IN ARRAY ARRAY['public.track_lyrics_takedowns'::regclass, 'public.lrclib_takedowns'::regclass] LOOP
        IF NOT has_table_privilege('nntune_launch_runtime', target, 'SELECT')
           OR NOT has_table_privilege('nntune_launch_runtime', target, 'INSERT')
           OR has_table_privilege('nntune_launch_runtime', target, 'UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER') THEN
            RAISE EXCEPTION 'Runtime takedown privileges are incorrect on %', target;
        END IF;
    END LOOP;
END
$check$;

SET ROLE nntune_launch_runtime;
INSERT INTO public.track_lyrics_takedowns (track_id, requesting_org, requested_at_ms)
    VALUES ('f1e03f67-1cbf-436a-8825-b9c3d357a911', 'Synthetic rights holder', 10);
INSERT INTO public.lrclib_takedowns (lrclib_id, track_id) SELECT 42, track_id FROM public.track_lyrics_takedowns;
INSERT INTO public.track_lyrics (track_id, signature, expires_at)
    SELECT track_id, 'fixture', now() FROM public.track_lyrics_takedowns;
UPDATE public.track_lyrics SET lyrics = NULL;
DELETE FROM public.track_lyrics;
UPDATE public.lrclib_pacing SET available_at = now() WHERE singleton;
RESET ROLE;
