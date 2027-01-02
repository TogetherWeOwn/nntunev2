-- Reverses placement_claim_binding.sql except for its two columns, which keep their values so
-- applying the binding again loses no evidence. Writers restricted to the binding columns get
-- their table-wide INSERT and UPDATE back.
DROP TRIGGER IF EXISTS nntune_placement_binding_v1 ON public.nntune_placement_claims_v1;
DROP FUNCTION IF EXISTS public.nntune_placement_binding_v1();
ALTER TABLE public.nntune_placement_claims_v1 DROP CONSTRAINT IF EXISTS nntune_placement_binding_v1;
DO $$ DECLARE grantee regrole; BEGIN
    FOR grantee IN SELECT DISTINCT a.grantee::regrole FROM pg_catalog.pg_attribute t, pg_catalog.aclexplode(t.attacl) a
        WHERE t.attrelid = 'public.nntune_placement_claims_v1'::regclass AND t.attname = 'app_incarnation'
          AND a.privilege_type = 'UPDATE' AND a.grantee <> 0
    LOOP
        EXECUTE format('GRANT INSERT, UPDATE ON public.nntune_placement_claims_v1 TO %s', grantee);
    END LOOP;
END $$;
