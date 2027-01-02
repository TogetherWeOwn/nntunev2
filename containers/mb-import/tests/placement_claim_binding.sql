-- Mirror half of the claim binding, for the coordinator ledger in placement_fixture.sql.
-- The publisher binds a claim once, setting all three columns in one statement with values read
-- inside the application transaction the claim covers:
--   SELECT pg_current_xact_id(), (extract(epoch FROM pg_postmaster_start_time())*1000000)::bigint,
--          current_setting('cluster_name')
-- Rerunnable on a populated ledger. A claim bound before this ran keeps a null start, so the writer
-- never settles it by an abort.
ALTER TABLE public.nntune_placement_claims_v1
    ADD COLUMN IF NOT EXISTS app_started_us bigint,
    ADD COLUMN IF NOT EXISTS app_incarnation text,
    DROP CONSTRAINT IF EXISTS nntune_placement_binding_v1,
    ADD CONSTRAINT nntune_placement_binding_v1 CHECK ((app_started_us IS NULL) = (app_incarnation IS NULL)
        AND (app_started_us IS NULL OR app_xid IS NOT NULL AND app_started_us > 0
             AND app_incarnation ~ '^[0-9a-f]{32}$'));

CREATE OR REPLACE FUNCTION public.nntune_placement_binding_v1() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog AS $$
BEGIN
    IF (NEW.claim, NEW.publisher, NEW.created_at) IS DISTINCT FROM (OLD.claim, OLD.publisher, OLD.created_at)
       OR OLD.retired_at IS NOT NULL AND NEW IS DISTINCT FROM OLD THEN
        RAISE EXCEPTION 'placement claim is immutable';
    END IF;
    IF OLD.app_xid IS NOT NULL AND (NEW.app_xid, NEW.app_started_us, NEW.app_incarnation)
            IS DISTINCT FROM (OLD.app_xid, OLD.app_started_us, OLD.app_incarnation) THEN
        RAISE EXCEPTION 'placement claim binding is immutable';
    END IF;
    IF OLD.app_xid IS NULL AND NEW.app_xid IS NOT NULL AND NEW.app_started_us IS NULL THEN
        RAISE EXCEPTION 'placement claim bound without its application start';
    END IF;
    RETURN NEW;
END $$;
CREATE OR REPLACE TRIGGER nntune_placement_binding_v1 BEFORE UPDATE ON public.nntune_placement_claims_v1
    FOR EACH ROW EXECUTE FUNCTION public.nntune_placement_binding_v1();

-- Every login that may write the ledger can insert only a claim and its publisher, so created_at
-- always comes from the mirror, and can update only the binding and the retirement.
REVOKE INSERT, UPDATE ON public.nntune_placement_claims_v1 FROM PUBLIC;
DO $$ DECLARE grantee regrole; BEGIN
    FOR grantee IN SELECT DISTINCT a.grantee::regrole FROM pg_catalog.pg_class c, pg_catalog.aclexplode(c.relacl) a
        WHERE c.oid = 'public.nntune_placement_claims_v1'::regclass AND a.grantee NOT IN (0, c.relowner)
          AND a.privilege_type IN ('INSERT', 'UPDATE')
    LOOP
        EXECUTE format('REVOKE INSERT, UPDATE ON public.nntune_placement_claims_v1 FROM %s', grantee);
        EXECUTE format('GRANT INSERT (claim, publisher), UPDATE (app_xid, app_started_us, app_incarnation, retired_at)
            ON public.nntune_placement_claims_v1 TO %s', grantee);
    END LOOP;
END $$;
