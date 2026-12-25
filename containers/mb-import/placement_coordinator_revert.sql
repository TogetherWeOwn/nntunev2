-- Takes back every right placement_coordinator_grants.sql gave the API's coordinator login:
--   psql -X -v login=... -f placement_coordinator_revert.sql
-- Unset the binding first. Only the API settles its own claims and reference hold, so this refuses
-- while either is open. It changes no gate or ledger row and leaves the login in place.
\set ON_ERROR_STOP on
BEGIN;
DO $$
BEGIN
    PERFORM FROM public.nntune_placement_gate_v1 WHERE singleton FOR UPDATE;
    IF EXISTS (SELECT FROM public.nntune_placement_gate_v1
               WHERE in_flight <> 0 OR operation LIKE 'reference:%')
       OR EXISTS (SELECT FROM public.nntune_placement_claims_v1 WHERE retired_at IS NULL) THEN
        RAISE EXCEPTION 'placement coordinator kept: a publication or reference write is not settled';
    END IF;
END $$;
REVOKE ALL ON public.nntune_placement_gate_v1, public.nntune_placement_claims_v1, public.mb_release,
    public.mb_track, public.mb_recording, public.mb_artist, public.mb_recording_isrc FROM :"login";
REVOKE ALL ON SCHEMA public FROM :"login";
REVOKE ALL ON DATABASE :"DBNAME" FROM :"login";
COMMIT;
