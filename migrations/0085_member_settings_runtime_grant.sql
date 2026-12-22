SET search_path = public, pg_catalog;

-- Production's launch runtime role is granted table by table, so 0084's
-- member_settings answered every settings read and save with a 503. The role
-- exists only in production, so other databases are unchanged.
DO $grant$
BEGIN
    IF current_database() <> 'nntunev2_production' THEN
        RETURN;
    END IF;
    GRANT SELECT, INSERT, UPDATE ON public.member_settings TO nntune_launch_runtime;
END
$grant$;
