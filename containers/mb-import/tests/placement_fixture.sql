-- Disposable model of the app coordinator. No application or permission changes.
CREATE TABLE public.nntune_placement_gate_v1 (
    singleton boolean PRIMARY KEY CHECK (singleton), installed boolean NOT NULL,
    offline boolean NOT NULL, in_flight bigint NOT NULL CHECK (in_flight >= 0),
    writer uuid, operation text, CHECK ((writer IS NULL) = (operation IS NULL))
);
INSERT INTO public.nntune_placement_gate_v1 VALUES (true, true, true, 0);
CREATE TABLE public.nntune_placement_claims_v1 (
    claim uuid PRIMARY KEY, publisher text NOT NULL, app_xid xid8,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(), retired_at timestamptz
);
CREATE INDEX nntune_placement_open_v1 ON public.nntune_placement_claims_v1 (claim)
    WHERE retired_at IS NULL;
