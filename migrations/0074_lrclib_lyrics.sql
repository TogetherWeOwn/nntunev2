SET search_path = public, pg_catalog;

CREATE TABLE public.track_lyrics (
    track_id UUID NOT NULL,
    signature TEXT NOT NULL,
    lrclib_id BIGINT CHECK (lrclib_id > 0),
    lyrics JSONB,
    expires_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (track_id, signature)
);
CREATE INDEX track_lyrics_lrclib_id ON public.track_lyrics (lrclib_id);

CREATE TABLE public.track_lyrics_takedowns (
    track_id UUID PRIMARY KEY,
    requesting_org TEXT NOT NULL CHECK (char_length(requesting_org) BETWEEN 1 AND 160),
    requested_at_ms BIGINT NOT NULL CHECK (requested_at_ms >= 0),
    actioned_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);

CREATE TABLE public.lrclib_takedowns (
    lrclib_id BIGINT PRIMARY KEY CHECK (lrclib_id > 0),
    track_id UUID NOT NULL REFERENCES public.track_lyrics_takedowns (track_id)
);

CREATE TABLE public.lrclib_pacing (
    singleton BOOLEAN PRIMARY KEY DEFAULT true CHECK (singleton),
    available_at TIMESTAMPTZ NOT NULL
);
INSERT INTO public.lrclib_pacing (available_at) VALUES ('epoch');

REVOKE ALL ON public.track_lyrics, public.lrclib_pacing,
    public.track_lyrics_takedowns, public.lrclib_takedowns FROM PUBLIC;
DO $lyrics$
BEGIN
    IF current_database() = 'nntunev2_production' THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON public.track_lyrics TO nntune_launch_runtime;
        GRANT SELECT, INSERT ON public.track_lyrics_takedowns, public.lrclib_takedowns TO nntune_launch_runtime;
        GRANT SELECT, UPDATE ON public.lrclib_pacing TO nntune_launch_runtime;
    END IF;
END
$lyrics$;
