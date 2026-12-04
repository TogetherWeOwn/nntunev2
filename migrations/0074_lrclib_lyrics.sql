SET search_path = public, pg_catalog;

-- A single track row serializes cache writes and the persistent takedown.
CREATE TABLE public.track_lyrics (
    track_id UUID PRIMARY KEY,
    blocked BOOLEAN NOT NULL DEFAULT false,
    cache JSONB NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(cache) = 'object'),
    CHECK (NOT blocked OR cache = '{}')
);

CREATE TABLE public.lrclib_pacing (
    singleton BOOLEAN PRIMARY KEY DEFAULT true CHECK (singleton),
    available_at TIMESTAMPTZ NOT NULL
);
INSERT INTO public.lrclib_pacing (available_at) VALUES ('epoch');

REVOKE ALL ON public.track_lyrics, public.lrclib_pacing FROM PUBLIC;
DO $lyrics$
BEGIN
    IF current_database() = 'nntunev2_production' THEN
        GRANT SELECT, INSERT, UPDATE ON public.track_lyrics TO nntune_launch_runtime;
        GRANT SELECT, UPDATE ON public.lrclib_pacing TO nntune_launch_runtime;
    END IF;
END
$lyrics$;
